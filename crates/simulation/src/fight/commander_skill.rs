//! `CommanderSkillSystem`: a released battle skill lands and writes its buff.
//!
//! A released skill is `CommanderSkillReleaseState` under `CSRC_Common`: it
//! waits, its one sub-effect falls, and on the tick the sub-effect lands
//! `CommanderSkillSubEffectController.PerformNegativeEffect` reaches every
//! unit whose edge is within the skill's range of where it landed, of either
//! domain and of either side, the releasing side's own included, and writes
//! the skill's buff on each. `CommanderSkillSystem`
//! updates after `BuffSystem` and before `MineSystem`, so what it writes runs
//! from the next tick. The layout compiled the tick it lands on;
//! `docs/rules/battle_skill.md` states the rule.

use super::*;
use crate::{
    data::{Entry, Index},
    layout::{
        Scatter, SkillBuff, SkillEffect, SkillRelease, SubEffect, TerrainEffect, TerrainSpec,
    },
};

/// `CommanderSkillSystem`: the releases still to land.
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

pub(crate) fn forecasts(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
) -> Result<Vec<crate::BattleSkillForecast>> {
    let simulation = Simulation::new_unprepared_with_catalog(layout, catalog, seed)?;
    let mut result = Vec::new();
    for release in simulation.commander.releases {
        let SkillEffect::Strike {
            range_q32,
            scatter: Scatter::RandomCircle { .. },
            sub_effects,
            ..
        } = release.effect
        else {
            continue;
        };
        result.push(crate::BattleSkillForecast {
            team: release.team,
            layout_ordinal: layout.skills
                [usize::try_from(release.skill_id - 1).expect("skill index")]
            .layout_ordinal,
            kind: release.name,
            radius: range_q32,
            points: sub_effects
                .into_iter()
                .map(|point| {
                    (
                        point.lands_on,
                        QVec3 {
                            x: point.x_q32,
                            y: point.fall.floor_q32,
                            z: point.z_q32,
                        },
                    )
                })
                .collect(),
        });
    }
    Ok(result)
}

/// What a `CommanderSkillSubEffectController` does where one of its
/// sub-effects lands, read off its release's `SkillEffect::Strike`.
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
    /// `CSRC_Common.OnFightStart`: each release's
    /// `CommanderSkillManager.CalculateAttackPositions`, side by side in
    /// release order, before every unit draws its first intervals.
    ///
    /// A random circle draws each sub-effect's x and then its z from its
    /// side's stream in tenths: the x within the circle's radius `r`, the z
    /// within `sqrt(r² - x²)`, so the point stays inside. A line puts its
    /// `n` sub-effects `length / (n - 1)` apart from the release towards its
    /// second position, each the way there clamped to its distance.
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

    /// `CommanderSkillSystem`'s update: every release whose sub-effect lands
    /// on this tick, in the order the sides released them.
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
            // `RangeItemEffectController.PerformEffect`: each sub-effect
            // that lands leaves its terrain there.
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
            // Neither a support skill's sub-effect, which does not move, nor
            // a Shield Airdrop's, which crosses shields whatever its row says
            // (`CS_EnergyShield.CanCrossAdvancedEnergyShield`), is tested
            // against a shield.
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
                        // GetSubEffectPosition is at the top of the sphere.
                        // The shield itself stands on the ground.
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
                // `SupportUnitEffectController.PerformEffect`: a creator for
                // the side's `TeamSupportUnitManager`, which updates later in
                // this very tick.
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

    /// `CSRS_Perform`'s update of a skill's agents, in the order they were
    /// activated: one that lands on this tick performs where it lands, and
    /// one that cannot cross shields stops at the first it comes inside as it
    /// falls, before it would land, and performs there (`InterruptEffect`).
    /// One that does not move, as Photon Emission's, is never tested.
    /// `RangeItemEffectController` overrides the normal landing with `AddItem`,
    /// but inherits `InterruptEffect`'s immediate `PerformHitEffect`.
    /// Answers the ones still to land.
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
                    // RangeItemEffectController overrides PerformEffect only.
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

    /// `CommanderSkillSubEffectController.PerformHitEffect` where a
    /// sub-effect landed or stopped. A skill that is not harmful writes its
    /// buff on its own side's units its circle reaches
    /// (`PerformPositiveEffect`, which asks the calculator of the releasing
    /// side's group alone).
    ///
    /// A harmful one (`PerformNegativeEffect`) first takes the units its
    /// circle reaches, of either side, less each that one of its own side's
    /// shields holds (`FightCalculator.IsActorInEnergyShield`). It then
    /// strikes the circle, when its damage is above nothing or it is a damage
    /// modifier (`IsDamageEffect`), and writes its buff on the units it took
    /// that are still alive, as `BuffSystem.AddBuff` skips the dead.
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

    /// `PerformNegativeEffect`'s hit: `CommanderSkillDamageProvider`'s damage
    /// over the skill's circle where it landed or stopped, on every unit and
    /// construction of either side it reaches, with no owner. A shield takes
    /// what the skill's damage modifier adds to it.
    fn strike_circle(
        &mut self,
        release: &SkillRelease,
        circle: &Circle<'_>,
        (x_q32, y_q32, z_q32): (i64, i64, i64),
        events: &mut Vec<Event>,
    ) -> Result<()> {
        // `PrepareRangeTargets` asks `CalculateRangeActors` with
        // `includeBuilding` off, which still takes every actor of each side's
        // target tree: towers and constructions as well as units. The hit is
        // a special attack, which passes over the towers.
        let hit = DamageHit {
            // PerformNegativeEffect disables range shield processing when
            // the commander skill can cross advanced shields.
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

    /// `RangeTargetCalculator.CalculateRangeActors` as the sub-effect asks it,
    /// and what `PerformNegativeEffect` keeps of it: the units of either
    /// side, ground or air, whose edge is within the range of where the skill
    /// landed. The calculator is given no team, and `IsBuffTarget` keeps
    /// units alone.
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

    /// `BuffSystem.AddBuff` of the skill's row on every unit it reached,
    /// from `source`, the actor that adds it, if one does.
    pub(in crate::fight) fn write_skill_buff(
        &mut self,
        team: u32,
        source: Option<ObjectRef>,
        buff: &SkillBuff,
        reached: &[u64],
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let row = super::tower::BuffRow {
            clears_when_technologies_disabled: false,
            technology: false,
            buff_id: buff.id,
            max_life_rate: 0,
            stacking: None,
            summons: None,
            divide: buff.divide,
            additive: buff.additive,
            ticks: buff.ticks,
            step_ticks: buff.step_ticks,
            source: SKILL_SOURCE,
            entries: [
                (Index::MoveSpeed, buff.move_speed_rate),
                (Index::AmplifyDamage, buff.amplify_damage_rate),
                (Index::AttackRange, buff.attack_range_rate),
                (Index::ExtraAttackRange, buff.extra_attack_range_rate),
            ]
            .into_iter()
            .filter(|&(_, rate)| rate != 0)
            .map(|(index, rate)| Entry {
                index,
                source: SKILL_SOURCE,
                correction: super::tower::rate(rate),
            })
            // `attackRangeChangeValue`: whole metres on the main skill's
            // range, which `AttackRangeProperty.GetAttackRange` adds to the
            // skill's own value before its rates.
            .chain((buff.attack_range_value != 0).then(|| Entry {
                index: Index::AttackRange,
                source: SKILL_SOURCE,
                correction: crate::data::Correction::Value(
                    buff.attack_range_value * crate::rules::SPACE_UNITS_PER_METER_SCALE,
                ),
            }))
            .collect(),
            disables_technology: buff.disable_technology,
            debuff: buff.debuff,
            probability: super::tower::CERTAIN,
            invincible: buff.invincible,
            disables_recover: false,
            life_change_rate: buff.life_change_rate,
            current_life_rate: buff.current_life_rate,
        };
        for &id in reached {
            // `BuffSystem.AddBuff` passes over the dead: a strike's damage
            // may have killed what its circle reached.
            if !self.actors[&id].alive() || !self.buff_reaches(id, &row)? {
                continue;
            }
            self.write_buff(id, source, team, &row, events)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use mechcore_document::r#match::MatchFormat;
    use mechcore_document::rotate_oil_grid_rows;
    use mechcore_document::skill_effects::{ExpandedSubEffect, oil_circle_template_mask};
    use mechcore_document::standalone::{StandaloneBody, StandaloneState};
    use serde_json::json;

    use super::*;

    #[test]
    fn oil_template_mask_matches_grid_block_recorded_rows_bit_for_bit() {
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
        let layout = mechcore_document::project::project_standalone(
            &opened,
            &round_body.state,
            parsed.round,
            parsed.effective_build(),
            parsed.map_id,
            Some(parsed.seed),
        )
        .unwrap();
        let yaml = mechcore_document::canonical_yaml(layout).unwrap();
        let catalog = crate::SimulationCatalog::embedded().unwrap();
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
