//! Battlefield commander-skill release and sub-effect resolution.
//!
//! Released battle skills wait until their compiled impact tick, stepping after
//! buff cycles and before mines each tick so buffs written by landing skills
//! take effect on the following tick. Harmful sub-effects affect units of both
//! sides and domains within radius (subject to battlefield shield interception
//! unless `crosses_shields` is set); beneficial sub-effects affect only the
//! releasing side's units.

use super::*;
use crate::layout::{
    Scatter, SkillBuff, SkillEffect, SkillRelease, SubEffect, TerrainEffect, TerrainSpec,
};

/// Pending commander-skill releases awaiting resolution.
pub(in crate::fight) struct CommanderSkillSystem {
    /// Each side's released battle skills, in side order.
    pub(in crate::fight) releases: Vec<SkillRelease>,
}

impl CommanderSkillSystem {
    /// A layout's releases, each side's in the order it releases them.
    pub(in crate::fight) fn new(layout: &CompiledLayout) -> Self {
        let mut releases = layout.battle_skills.clone();
        releases.sort_by_key(|release| release.team);
        Self { releases }
    }
}

/// What tags a battle skill's buff, so that its end takes it away.
const SKILL_SOURCE: &str = "BuffSystem.CommanderSkill";

/// Parameters for one circular sub-effect impact, extracted from `SkillEffect::Strike`
/// or `SkillEffect::Terrain`.
struct Circle<'a> {
    range_q32: i64,
    damage: i64,
    crosses_shields: bool,
    direct_hit: bool,
    shield_damage: Option<i64>,
    harmful: bool,
    buff: Option<&'a SkillBuff>,
}

pub(in crate::fight) use mechcore_document::skill_effects::line_point;
use mechcore_document::skill_effects::{ScatterKind, place_sub_effect_position};

impl Simulation {
    /// Computes sub-effect impact coordinates at battle start, side by side in
    /// release order, before units draw their initial attack intervals.
    ///
    /// Random-circle scatter draws each sub-effect's `x` then `z` in tenths
    /// from the side's RNG stream (`x` within radius `r`, `z` within
    /// `sqrt(r^2 - x^2)`). Line scatter spaces `n` sub-effects `length / (n - 1)`
    /// apart along the release segment, clamped to the segment length.
    pub(in crate::fight) fn place_sub_effects(&mut self) -> Result<()> {
        for index in 0..self.commander.releases.len() {
            let team = self.commander.releases[index].team;
            let (SkillEffect::Strike {
                scatter,
                sub_effects,
                ..
            }
            | SkillEffect::Terrain {
                scatter,
                sub_effects,
                ..
            }) = &self.commander.releases[index].effect
            else {
                continue;
            };
            let (scatter, mut sub_effects) = (*scatter, sub_effects.clone());
            let scatter_kind = match scatter {
                Scatter::Point => ScatterKind::Point,
                Scatter::RandomCircle { radius_q32 } => ScatterKind::RandomCircle { radius_q32 },
                Scatter::Line { to_q32 } => ScatterKind::Line { to_world: to_q32 },
            };
            let count = i64::try_from(sub_effects.len()).unwrap_or(i64::MAX);
            for (step, sub_effect) in (0_i64..).zip(sub_effects.iter_mut()) {
                sub_effect.sub_index = u32::try_from(step).expect("bounded sub-effect count");
                let (x_q32, z_q32) = (sub_effect.x_q32, sub_effect.z_q32);
                (sub_effect.x_q32, sub_effect.z_q32) =
                    place_sub_effect_position((x_q32, z_q32), scatter_kind, count, step, || {
                        self.side_random(team).map_err(|e| e.to_string())
                    })
                    .map_err(Error::new)?;
            }
            if let SkillEffect::Strike {
                sub_effects: placed,
                ..
            }
            | SkillEffect::Terrain {
                sub_effects: placed,
                ..
            } = &mut self.commander.releases[index].effect
            {
                *placed = sub_effects;
            }
        }
        Ok(())
    }

    /// Steps all pending commander-skill releases for the current tick in
    /// team and release order.
    #[allow(
        clippy::too_many_lines,
        reason = "dispatches the native commander-skill controller overrides"
    )]
    pub(in crate::fight) fn step_battle_skills(
        &mut self,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let tick = step + 1;
        let mut index = 0;
        while index < self.commander.releases.len() {
            let release = self.commander.releases[index].clone();
            if let SkillEffect::Strike {
                range_q32,
                damage,
                crosses_shields,
                direct_hit,
                shield_damage,
                harmful,
                buff,
                sub_effects,
                ..
            } = &release.effect
            {
                let circle = Circle {
                    range_q32: *range_q32,
                    damage: *damage,
                    crosses_shields: *crosses_shields,
                    direct_hit: *direct_hit,
                    shield_damage: *shield_damage,
                    harmful: *harmful,
                    buff: buff.as_ref(),
                };
                let falling = self.step_sub_effects(
                    &release,
                    &circle,
                    None,
                    sub_effects,
                    (tick, target_search_order),
                    events,
                )?;
                if falling.is_empty() {
                    self.commander.releases.remove(index);
                    continue;
                }
                if let SkillEffect::Strike { sub_effects, .. } =
                    &mut self.commander.releases[index].effect
                {
                    *sub_effects = falling;
                }
                index += 1;
                continue;
            }
            // Terrain sub-effects spawn their terrain patch on unobstructed landing.
            if let SkillEffect::Terrain {
                spec,
                crosses_shields,
                sub_effects,
                ..
            } = &release.effect
            {
                let circle = Circle {
                    range_q32: spec.radius_q32,
                    damage: 0,
                    crosses_shields: *crosses_shields,
                    direct_hit: false,
                    shield_damage: None,
                    harmful: true,
                    buff: match &spec.effect {
                        TerrainEffect::Buff { buff, .. } => Some(buff),
                        _ => None,
                    },
                };
                let falling = self.step_sub_effects(
                    &release,
                    &circle,
                    Some(*spec),
                    sub_effects,
                    (tick, target_search_order),
                    events,
                )?;
                if falling.is_empty() {
                    self.commander.releases.remove(index);
                    continue;
                }
                if let SkillEffect::Terrain { sub_effects, .. } =
                    &mut self.commander.releases[index].effect
                {
                    *sub_effects = falling;
                }
                index += 1;
                continue;
            }
            index += 1;
            if release.lands_on != tick {
                continue;
            }
            // Stationary support summons and shield drops are not tested for
            // falling-shield interception.
            match &release.effect {
                // A strike's sub-effects land above, and a path is given out
                // as the fight starts and never lands.
                SkillEffect::Strike { .. }
                | SkillEffect::Terrain { .. }
                | SkillEffect::Path { .. } => {}
                SkillEffect::Shield { radius_q32, energy } => {
                    self.resolve_skill(
                        &release,
                        0,
                        // Resolution position sits at the top of the dome; the
                        // spawned shield itself rests on the ground.
                        (
                            space_to_q32(release.x),
                            *radius_q32,
                            space_to_q32(release.z),
                        ),
                        *radius_q32,
                        None,
                        events,
                    );
                    self.drop_shield(
                        release.team,
                        release.skill_id,
                        release.x,
                        release.z,
                        *radius_q32,
                        *energy,
                    );
                }
                // Enqueue a support-unit creator to be stepped later in this same tick.
                SkillEffect::Summon(summon) => {
                    self.resolve_skill(
                        &release,
                        0,
                        (space_to_q32(release.x), 0, space_to_q32(release.z)),
                        summon.range_q32,
                        None,
                        events,
                    );
                    self.support
                        .creators
                        .push(super::support_unit::Creator::new(
                            release.team,
                            release.skill_id,
                            release.x,
                            release.z,
                            (**summon).clone(),
                        ));
                }
            }
        }
        Ok(())
    }

    fn resolve_skill(
        &mut self,
        release: &SkillRelease,
        sub_index: u32,
        (x, y, z): (i64, i64, i64),
        radius: i64,
        shield: Option<u64>,
        events: &mut Vec<Event>,
    ) {
        let skill =
            &mut self.manifest.skills[usize::try_from(release.skill_id - 1).expect("skill index")];
        skill
            .trigger_tick
            .get_or_insert(u32::try_from(self.step_now + 1).expect("fight tick fits u32"));
        events.push(event(
            Some(ObjectRef::new(ObjectKind::BattleSkill, release.skill_id)),
            None,
            Some(release.team),
            None,
            EventPayload::BattleSkillResolved {
                sub_index,
                radius,
                position: QVec3 { x, y, z },
                interrupted_by: shield.map(|id| ObjectRef::new(ObjectKind::Shield, id)),
            },
        ));
    }

    /// Advances falling sub-effects in activation order, returning those still
    /// airborne. A falling sub-effect that cannot cross shields triggers early
    /// upon entering a battlefield shield dome; stationary sub-effects are not
    /// tested against shields. Terrain skills spawn terrain on normal landing
    /// but execute `perform_hit_effect` immediately when interrupted by a shield.
    fn step_sub_effects(
        &mut self,
        release: &SkillRelease,
        circle: &Circle<'_>,
        terrain: Option<TerrainSpec>,
        sub_effects: &[SubEffect],
        (tick, target_search_order): (u64, &BTreeMap<u32, Vec<FightActorRef>>),
        events: &mut Vec<Event>,
    ) -> Result<Vec<SubEffect>> {
        let mut falling = Vec::new();
        for sub_effect in sub_effects {
            let (x_q32, z_q32, fall) = (sub_effect.x_q32, sub_effect.z_q32, sub_effect.fall);
            if !circle.crosses_shields
                && tick <= sub_effect.lands_on
                && let Some(height) = fall.height_on(tick)
            {
                let last = fall.height_on(tick - 1).unwrap_or(fall.start_q32);
                if let Some((shield, point)) =
                    self.falling_into_shield((x_q32, height, z_q32), (x_q32, last, z_q32))
                {
                    self.resolve_skill(
                        release,
                        sub_effect.sub_index,
                        point,
                        circle.range_q32,
                        Some(shield),
                        events,
                    );
                    self.perform_hit_effect(release, circle, point, target_search_order, events)?;
                    continue;
                }
            }
            if sub_effect.lands_on == tick {
                let point = (x_q32, 0, z_q32);
                self.resolve_skill(
                    release,
                    sub_effect.sub_index,
                    point,
                    circle.range_q32,
                    None,
                    events,
                );
                if let Some(spec) = terrain {
                    // Terrain sub-effects place terrain only on normal landing.
                    self.add_terrain(
                        (release.team, &release.name),
                        release.team,
                        spec,
                        point,
                        mechcore_mcfr::TerrainOrigin::BattleSkill {
                            skill_id: release.skill_id,
                            sub_index: sub_effect.sub_index,
                        },
                    )?;
                } else {
                    self.perform_hit_effect(release, circle, point, target_search_order, events)?;
                }
                continue;
            }
            falling.push(*sub_effect);
        }
        Ok(falling)
    }

    /// Resolves a sub-effect impact at `point`. Non-harmful skills apply their
    /// buff to friendly units within radius. Harmful skills collect units of
    /// either side within radius that are not protected by a friendly shield,
    /// deal circle damage (when positive or with bonus shield damage), and
    /// then apply any buff to the surviving collected units.
    fn perform_hit_effect(
        &mut self,
        release: &SkillRelease,
        circle: &Circle<'_>,
        point: (i64, i64, i64),
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let center = (point.0, point.2);
        if !circle.harmful {
            if let Some(buff) = circle.buff {
                let mut reached = self.skill_reach(center, circle.range_q32, target_search_order);
                reached.retain(|id| self.actors[id].placement.team == release.team);
                self.write_release_buff(release, buff, &reached, events)?;
            }
            return Ok(());
        }
        let reached = match circle.buff {
            Some(_) => self
                .skill_reach(center, circle.range_q32, target_search_order)
                .into_iter()
                .filter(|&id| self.shield_around(FightActorRef::Unit(id)).is_none())
                .collect(),
            None => Vec::new(),
        };
        if circle.damage > 0 || circle.shield_damage.is_some() {
            self.strike_circle(release, circle, point, events)?;
        }
        if let Some(buff) = circle.buff {
            self.write_release_buff(release, buff, &reached, events)?;
        }
        Ok(())
    }

    /// Deals unowned circular commander-skill damage at `(x_q32, y_q32, z_q32)`
    /// across units and constructions of both sides, adding any bonus shield damage.
    fn strike_circle(
        &mut self,
        release: &SkillRelease,
        circle: &Circle<'_>,
        (x_q32, y_q32, z_q32): (i64, i64, i64),
        events: &mut Vec<Event>,
    ) -> Result<()> {
        // Range query covers units and constructions of both sides; commander
        // skill hits skip towers.
        let hit = DamageHit {
            // Skip range shield interception when the skill crosses shields.
            intercept_shields: !circle.crosses_shields,
            crosses_shields: circle.crosses_shields,
            provider: Provider::CommanderSkill,
            cause: Some(ObjectRef::new(ObjectKind::BattleSkill, release.skill_id)),
            direct_hit: circle.direct_hit,
            shield_damage: circle
                .shield_damage
                .filter(|&added| added > 0)
                .map(|added| circle.damage + added),
            ..DamageHit::unowned(
                release.team,
                circle.damage,
                (x_q32, z_q32),
                y_q32,
                q32_to_space_rounded(circle.range_q32),
            )
        };
        let struck = self.perform_damage(hit, events)?;
        self.record_ends(struck.ends, events);
        Ok(())
    }

    /// Returns all units of either side and domain whose edge lies within
    /// `range_q32` of `center_q32` (excluding buildings).
    fn skill_reach(
        &self,
        center_q32: (i64, i64),
        range_q32: i64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Vec<u64> {
        self.units_in_range(
            center_q32,
            range_q32,
            (
                crate::rules::AttackTargets {
                    ground: true,
                    air: true,
                },
                true,
            ),
            target_search_order,
        )
    }

    /// A released battle skill's buff on every unit it reached, which no
    /// actor adds.
    fn write_release_buff(
        &mut self,
        release: &SkillRelease,
        buff: &SkillBuff,
        reached: &[u64],
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.write_skill_buff(
            release.team,
            Some(ObjectRef::new(ObjectKind::BattleSkill, release.skill_id)),
            buff,
            reached,
            events,
        )
    }

    /// Applies a battle-skill buff row to every living eligible unit in `reached`.
    pub(in crate::fight) fn write_skill_buff(
        &mut self,
        team: u32,
        source: Option<ObjectRef>,
        buff: &SkillBuff,
        reached: &[u64],
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let row = super::tower::BuffRow::from_spec(
            buff.spec,
            buff.ticks,
            buff.step_ticks,
            SKILL_SOURCE,
            super::tower::BuffRow::spec_entries(&buff.spec, SKILL_SOURCE),
        );
        for &id in reached {
            // Skip dead units: damage from the same strike may have killed them.
            if !self.actors[&id].alive() || !self.buff_reaches(id, &row)? {
                continue;
            }
            self.write_buff(id, source, team, &row, events)?;
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use mechcore_document::r#match::MatchFormat;
    use mechcore_document::rotate_oil_grid_rows;
    use mechcore_document::skill_effects::{ExpandedSubEffect, oil_circle_template_mask};
    use mechcore_document::standalone::{StandaloneBody, StandaloneState};
    use serde_json::json;

    use super::*;

    #[test]
    fn oil_template_mask_matches_grid_block_recorded_rows_bit_for_bit() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let radius_q32 = 30 << 32;
        let recorded = super::super::grid::GridBlock::of_circle((-60 << 32, -40 << 32, radius_q32))
            .unwrap()
            .recorded();
        let mask = oil_circle_template_mask(radius_q32).unwrap();
        assert_eq!(recorded.rows, mask);
        let total: u32 = mask.iter().map(|col| col.count_ones()).sum();
        assert_eq!(total, 112);
        assert_eq!(rotate_oil_grid_rows(&mask), mask);
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "test compares Q32.32 to f64 metres"
    )]
    fn q32_f64(raw: i64) -> f64 {
        raw as f64 / mechcore_document::fixed::Q32_ONE as f64
    }

    fn cross_crate_skill_state_fixture() -> serde_json::Value {
        json!({
            "kind": "state",
            "round": 4,
            "seed": 19,
            "blue": {
                "reactor_core": 4500,
                "supply": 300,
                "next_index": {"unit": 1, "contraption": 0},
                "units": [
                    {"name": "marksman", "index": 0, "value": 100, "position": {"x": 0, "y": -100}}
                ],
                "battle_skills": [
                    {
                        "index": 2,
                        "name": "lightning_storm",
                        "cooldown": 0,
                        "release": {"order": 1, "target": {"area": [{"x": 15, "y": 140}]}}
                    },
                    {
                        "index": 3,
                        "name": "ion_blast",
                        "cooldown": 0,
                        "release": {"order": 2, "target": {"area": [{"x": -60, "y": 80}, {"x": 80, "y": 100}]}}
                    },
                    {
                        "index": 4,
                        "name": "photon_emission",
                        "cooldown": 0,
                        "release": {"order": 3, "target": {"area": [{"x": 0, "y": -90}]}}
                    },
                    {
                        "index": 5,
                        "name": "orbital_bombardment",
                        "cooldown": 0,
                        "release": {"order": 0, "target": {"area": [{"x": -25, "y": 125}]}}
                    }
                ]
            },
            "red": {
                "reactor_core": 4500,
                "supply": 300,
                "next_index": {"unit": 1, "contraption": 0},
                "units": [
                    {"name": "marksman", "index": 0, "value": 100, "position": {"x": 0, "y": -100}}
                ],
                "battle_skills": [
                    {
                        "index": 0,
                        "name": "lightning_storm",
                        "cooldown": 0,
                        "release": {"order": 0, "target": {"area": [{"x": 35, "y": 115}]}}
                    },
                    {
                        "index": 1,
                        "name": "incendiary_bomb",
                        "cooldown": 0,
                        "release": {"order": 1, "target": {"area": [{"x": -40, "y": 90}, {"x": 50, "y": 110}]}}
                    },
                    {
                        "index": 2,
                        "name": "missile_strike",
                        "cooldown": 0,
                        "release": {"order": 2, "target": {"area": [{"x": -10, "y": 105}]}}
                    },
                    {
                        "index": 3,
                        "name": "sticky_oil_bomb",
                        "cooldown": 1,
                        "standing": [{"control_points": [{"x": -24, "y": 11}, {"x": 80, "y": 1}]}]
                    }
                ]
            }
        })
    }

    fn assert_sim_random_circle_matches(sim: &Simulation, expanded: &serde_json::Value) {
        let mut expected_ordered: Vec<(u32, i32, &str, Vec<ExpandedSubEffect>)> = Vec::new();
        for (team, side_name) in [(0_u32, "blue"), (1_u32, "red")] {
            for slot in expanded[side_name]["battle_skills"].as_array().unwrap() {
                if let Some(rel) = slot.get("release")
                    && let Some(sub_val) = rel.get("sub_effects")
                {
                    let order = i32::try_from(rel["order"].as_i64().unwrap()).unwrap();
                    let name = slot["name"].as_str().unwrap();
                    let subs: Vec<ExpandedSubEffect> =
                        serde_json::from_value(sub_val.clone()).unwrap();
                    expected_ordered.push((team, order, name, subs));
                }
            }
        }
        expected_ordered.sort_by_key(|(team, order, _, _)| (*team, *order));
        assert_eq!(expected_ordered.len(), 3);

        let sim_random_circle: Vec<_> = sim
            .commander
            .releases
            .iter()
            .filter(|r| matches!(r.name.as_str(), "orbital_bombardment" | "lightning_storm"))
            .collect();
        assert_eq!(sim_random_circle.len(), expected_ordered.len());
        for (sim_rel, (team, _, _, doc_subs)) in sim_random_circle.into_iter().zip(expected_ordered)
        {
            let (sim_radius, sim_subs) = match &sim_rel.effect {
                SkillEffect::Strike {
                    range_q32,
                    sub_effects,
                    ..
                } => (*range_q32, sub_effects),
                other => panic!("unexpected random-circle release in sim: {other:?}"),
            };
            assert_eq!(sim_subs.len(), doc_subs.len());
            let sim_radius_f = q32_f64(sim_radius);
            let sign = if team == 1 { -1.0 } else { 1.0 };
            for (s, d) in sim_subs.iter().zip(&doc_subs) {
                assert_eq!(s.lands_on, d.tick);
                assert!((sim_radius_f - d.radius).abs() < 1e-4);
                let sx_local = q32_f64(s.x_q32) * sign;
                let sy_local = q32_f64(s.z_q32) * sign;
                assert!(
                    (sx_local - d.position.x).abs() < 1e-4
                        && (sy_local - d.position.y).abs() < 1e-4,
                    "world mismatch for team {team}: sim=({sx_local}, {sy_local}) vs doc=({}, {})",
                    d.position.x,
                    d.position.y
                );
            }
        }
    }

    #[test]
    fn expanded_sub_effects_match_simulation_runtime_sub_effects_exactly() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let doc = cross_crate_skill_state_fixture();
        let parsed = StandaloneState::from_json_value(&doc).unwrap();
        let expanded = parsed.to_json_value(MatchFormat::Expanded, false).unwrap();
        let StandaloneBody::Round(ref round_body) = parsed.body else {
            panic!("expected round state");
        };
        let mut opened = round_body.state.clone();
        for side in [&mut opened.blue, &mut opened.red] {
            for slot in &mut side.battle_skills {
                slot.release = None;
            }
        }
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let layout = mechcore_document::project::project_standalone(
            &opened,
            &round_body.state,
            parsed.round,
            parsed.effective_build_in(&catalog.document),
            parsed.map_id,
            Some(parsed.seed),
        )
        .unwrap();
        let yaml = mechcore_document::canonical_yaml(layout).unwrap();
        let (seed, compiled) = crate::layout::compile_with_seed(yaml.as_bytes(), catalog).unwrap();
        let sim =
            Simulation::new_unprepared_with_catalog(&compiled, catalog, seed.unwrap()).unwrap();

        // Non-random-circle releases and standing oil must stay unexpanded.
        for (side, slot) in [("blue", 1), ("blue", 2), ("red", 1), ("red", 2)] {
            assert!(
                expanded[side]["battle_skills"][slot]["release"]
                    .get("sub_effects")
                    .is_none()
            );
        }
        assert!(
            expanded["red"]["battle_skills"][3]["standing"][0]
                .get("sub_effects")
                .is_none()
        );

        assert_sim_random_circle_matches(&sim, &expanded);
    }
}
