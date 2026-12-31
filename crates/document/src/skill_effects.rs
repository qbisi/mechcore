//! Document-level `expanded` `sub_effects` adapters built on top of
//! [`mechcore_modpack::tactics`] scheduling, scatter, and oil-grid templates.

use serde::{Deserialize, Serialize};

use crate::compiled_catalog::try_with_active_rules;
use crate::layout::Position;
use crate::r#match::{PanelSkill, SkillTarget};
use crate::random::GrRandom;
use mechcore_modpack::fixed::q32_to_f64_rounded;

pub use mechcore_modpack::tactics::{
    ExpandableSkillSpec, GRID_TEMPLATE_ROWS, GridTemplate, PowerSchedule, ScatterKind,
    ScheduledSubEffect, SkillDelivery, SkillEffectsTable as EffectsTable, SummonSkillInfo,
    circle_grid_template, grid_data, line_point, oil_circle_template_mask,
    place_sub_effect_position, random_circle_offset, rotate_oil_grid_rows, skill_lands_on,
    skill_schedule_landings, skill_schedule_power, skill_ticks,
};

const FLOAT_TOLERANCE: f64 = 1e-3;

fn expandable_skill_spec(skill_id: i32) -> Result<Option<ExpandableSkillSpec>, String> {
    try_with_active_rules(|rules| Ok(rules.skill_effects.expandable_skill_spec(skill_id)))
}

/// Returns whether a released commander skill expands into `sub_effects`
/// (the PRNG-dependent random-circle strike skills).
///
/// # Errors
///
/// Returns an error if no active pack rules are scoped.
pub fn is_expandable_release_skill(skill_id: i32) -> Result<bool, String> {
    Ok(expandable_skill_spec(skill_id)?.is_some())
}

/// Returns static summon schedule and spawn geometry for an airdrop support skill.
///
/// # Errors
///
/// Returns an error if no active pack rules are scoped or landing ticks fail validation.
pub fn summon_skill_info(skill_id: i32) -> Result<Option<SummonSkillInfo>, String> {
    try_with_active_rules(|rules| rules.summon_skill_info(skill_id))
}

/// Local-frame 2D coordinate for an expanded battle-skill sub-effect.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExpandedPosition {
    pub x: f64,
    pub y: f64,
}

/// Expanded read-only sub-effect entry emitted in `expanded` documents for
/// PRNG-dependent random-circle battle skills.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExpandedSubEffect {
    pub tick: u64,
    pub position: ExpandedPosition,
    pub radius: f64,
}

fn to_world_q32(pos: Position, team: u32) -> (i64, i64) {
    let (lx, lz) = (i64::from(pos.x), i64::from(pos.y));
    if team == 0 {
        (lx << 32, lz << 32)
    } else {
        (-lx << 32, -lz << 32)
    }
}

fn world_to_local_expanded((east_q32, north_q32): (i64, i64), team: u32) -> ExpandedPosition {
    let (local_east, local_north) = if team == 0 {
        (east_q32, north_q32)
    } else {
        (east_q32.saturating_neg(), north_q32.saturating_neg())
    };
    ExpandedPosition {
        x: q32_to_f64_rounded(local_east),
        y: q32_to_f64_rounded(local_north),
    }
}

/// Expands all expandable combat `battle_skills[].release` entries on one side
/// into `sub_effects` in owning-side local coordinates, consuming `GrRandom::team_stream(round, team)`
/// strictly in ascending `release.order`.
///
/// # Errors
///
/// Returns an error if `round < 1` when combat releases exist, if target positions
/// are invalid for the skill, or if native scheduling fails.
pub fn expand_side_releases(
    round: i32,
    team: u32,
    skills: &[PanelSkill],
) -> Result<Vec<Option<Vec<ExpandedSubEffect>>>, String> {
    let mut ordered: Vec<(i32, usize, i32, &[Position])> = Vec::new();
    for (slot_idx, skill) in skills.iter().enumerate() {
        let Some(release) = &skill.release else {
            continue;
        };
        let Some(order) = release.order else {
            continue;
        };
        if let SkillTarget::Area(positions) = &release.target {
            ordered.push((order, slot_idx, skill.id, positions.as_slice()));
        }
    }
    ordered.sort_by_key(|(order, slot_idx, _, _)| (*order, *slot_idx));
    let releases: Vec<(usize, i32, &[Position])> = ordered
        .into_iter()
        .map(|(_, slot_idx, id, positions)| (slot_idx, id, positions))
        .collect();
    expand_ordered_releases(round, team, skills.len(), &releases)
}

/// Expands all expandable `tactics` release entries on one `layout` / `fight` side
/// into `sub_effects` in owning-side local coordinates, consuming `GrRandom::team_stream(round, team)`
/// in declaration release order.
///
/// # Errors
///
/// Returns an error if `round < 1` when combat releases exist, if a battle-skill name is unknown,
/// if release positions are invalid for the skill, or if native scheduling fails.
pub fn expand_layout_releases(
    round: i32,
    team: u32,
    entries: &[crate::layout::BattleSkillEntry],
) -> Result<Vec<Option<Vec<ExpandedSubEffect>>>, String> {
    let mut releases: Vec<(usize, i32, &[Position])> = Vec::new();
    for (slot_idx, entry) in entries.iter().enumerate() {
        let crate::layout::BattleSkillEntry::Release(release) = entry else {
            continue;
        };
        let skill_id = crate::catalog::resolve_battle_skill_type(&release.type_name)
            .ok_or_else(|| format!("battle skill type {:?} is unknown", release.type_name))?
            .commander_skill_id;
        releases.push((slot_idx, skill_id, release.positions.as_slice()));
    }
    expand_ordered_releases(round, team, entries.len(), &releases)
}

fn expand_ordered_releases(
    round: i32,
    team: u32,
    total_len: usize,
    ordered: &[(usize, i32, &[Position])],
) -> Result<Vec<Option<Vec<ExpandedSubEffect>>>, String> {
    let mut out = vec![None; total_len];
    if ordered.is_empty() {
        return Ok(out);
    }
    let round_u32 = u32::try_from(round)
        .ok()
        .filter(|&r| r >= 1)
        .ok_or_else(|| format!("expanded battle skill releases require round >= 1, got {round}"))?;
    let mut team_random = GrRandom::team_stream(round_u32, team);

    for &(slot_idx, skill_id, positions) in ordered {
        let Some(spec) = expandable_skill_spec(skill_id)? else {
            continue;
        };
        if positions.len() != 1 {
            return Err(format!(
                "battle skill {skill_id} expects 1 release position, got {}",
                positions.len()
            ));
        }
        let origin_world = to_world_q32(positions[0], team);
        let scatter = ScatterKind::RandomCircle {
            radius_q32: spec.scatter_radius_q32,
        };
        let landings = skill_schedule_landings(
            spec.start_time,
            spec.move_time,
            spec.move_speed,
            spec.interval_time,
            spec.count,
        )?;
        let radius = q32_to_f64_rounded(spec.radius_q32);
        let count_i64 = i64::try_from(landings.len()).unwrap_or(i64::MAX);
        let mut expanded = Vec::with_capacity(landings.len());
        for (step, (tick, _)) in landings.into_iter().enumerate() {
            let (wx, wz) = place_sub_effect_position(
                origin_world,
                scatter,
                count_i64,
                i64::try_from(step).unwrap_or(i64::MAX),
                || Ok(&mut team_random),
            )?;
            expanded.push(ExpandedSubEffect {
                tick,
                position: world_to_local_expanded((wx, wz), team),
                radius,
            });
        }
        out[slot_idx] = Some(expanded);
    }
    Ok(out)
}

fn check_close(actual: f64, expected: f64, label: &str) -> Result<(), String> {
    if !actual.is_finite() || (actual - expected).abs() > FLOAT_TOLERANCE {
        return Err(format!(
            "{label} mismatch: expected {expected}, got {actual}"
        ));
    }
    Ok(())
}

/// Validates a parsed `sub_effects` array against the engine's deterministic expansion.
///
/// # Errors
///
/// Returns an error on count mismatch, tick mismatch, non-finite floats,
/// or numeric drift exceeding `1e-3`.
pub fn validate_sub_effects(
    expected: &[ExpandedSubEffect],
    actual: &[ExpandedSubEffect],
    context: &str,
) -> Result<(), String> {
    if actual.len() != expected.len() {
        return Err(format!(
            "{context} sub_effects count mismatch: expected {}, got {}",
            expected.len(),
            actual.len()
        ));
    }
    for (idx, (exp, act)) in expected.iter().zip(actual).enumerate() {
        if act.tick != exp.tick {
            return Err(format!(
                "{context} sub_effects[{idx}] tick mismatch: expected {}, got {}",
                exp.tick, act.tick
            ));
        }
        check_close(
            act.position.x,
            exp.position.x,
            &format!("{context} sub_effects[{idx}].position.x"),
        )?;
        check_close(
            act.position.y,
            exp.position.y,
            &format!("{context} sub_effects[{idx}].position.y"),
        )?;
        check_close(
            act.radius,
            exp.radius,
            &format!("{context} sub_effects[{idx}].radius"),
        )?;
    }
    Ok(())
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;
    use crate::CompiledCatalog;
    use crate::r#match::Release;

    fn panel_area(index: i32, id: i32, order: Option<i32>, positions: Vec<Position>) -> PanelSkill {
        PanelSkill {
            index,
            id,
            cooldown: 0,
            standing: Vec::new(),
            release: Some(Release {
                order,
                target: SkillTarget::Area(positions),
            }),
        }
    }

    #[test]
    fn expands_only_random_circle_skills_and_skips_all_others() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        for (id, expected_len, expected_radius) in [
            (300_003, 15_usize, 30.0), // orbital_bombardment
            (300_005, 30_usize, 30.0), // lightning_storm
        ] {
            assert!(is_expandable_release_skill(id).unwrap());
            let skills = vec![panel_area(0, id, Some(0), vec![Position { x: 20, y: 100 }])];
            let expanded = expand_side_releases(3, 0, &skills).unwrap();
            let subs = expanded[0].as_ref().expect("skill should expand");
            assert_eq!(subs.len(), expected_len, "skill {id}");
            for sub in subs {
                assert!((sub.radius - expected_radius).abs() < 1e-6);
                assert!(sub.tick >= 1);
            }
        }

        for (id, positions) in [
            (200_001, vec![Position { x: 20, y: 100 }]),
            (200_002, vec![Position { x: 20, y: 100 }]),
            (200_003, vec![Position { x: 20, y: 100 }]),
            (300_001, vec![Position { x: 20, y: 100 }]),
            (300_004, vec![Position { x: 20, y: 100 }]),
            (
                300_006,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ),
            (300_007, vec![Position { x: 20, y: 100 }]),
            (300_016, vec![Position { x: 20, y: 100 }]),
            (
                100_002,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ),
            (
                400_002,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ),
            (
                500_002,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ),
            (
                600_002,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ),
            (1_200_001, vec![Position { x: 0, y: 80 }]),
            (1_200_002, vec![Position { x: 0, y: 80 }]),
            (1_200_003, vec![Position { x: 0, y: 80 }]),
            (1_200_004, vec![Position { x: 0, y: 80 }]),
            (1_200_005, vec![Position { x: 0, y: 80 }]),
            (800_001, vec![Position { x: 0, y: -80 }]),
            (
                1_500_001,
                vec![
                    Position { x: 0, y: -150 },
                    Position { x: 0, y: -100 },
                    Position { x: 0, y: -50 },
                ],
            ),
            (
                1_500_002,
                vec![
                    Position { x: 0, y: -150 },
                    Position { x: 0, y: -100 },
                    Position { x: 0, y: -50 },
                ],
            ),
        ] {
            assert!(!is_expandable_release_skill(id).unwrap(), "skill {id}");
            let skills = vec![panel_area(0, id, Some(0), positions)];
            assert_eq!(
                expand_side_releases(3, 0, &skills).unwrap(),
                vec![None],
                "skill {id}"
            );
        }
    }

    #[test]
    fn random_stream_follows_release_order_not_panel_index() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let p0 = vec![Position { x: 10, y: 90 }];
        let p1 = vec![Position { x: -30, y: 120 }];
        let by_order = vec![
            panel_area(0, 300_003, Some(0), p0.clone()),
            panel_area(1, 300_005, Some(1), p1.clone()),
        ];
        let swapped_slots = vec![
            panel_area(2, 300_005, Some(1), p1),
            panel_area(5, 300_003, Some(0), p0),
        ];
        let with_non_random_first = vec![
            panel_area(0, 800_001, Some(0), vec![Position { x: 0, y: -100 }]),
            panel_area(
                1,
                300_006,
                Some(1),
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ),
            panel_area(2, 300_005, Some(3), vec![Position { x: -30, y: 120 }]),
            panel_area(5, 300_003, Some(2), vec![Position { x: 10, y: 90 }]),
        ];

        let exp_a = expand_side_releases(4, 1, &by_order).unwrap();
        let exp_b = expand_side_releases(4, 1, &swapped_slots).unwrap();
        let exp_c = expand_side_releases(4, 1, &with_non_random_first).unwrap();

        assert_eq!(exp_a[0], exp_b[1]);
        assert_eq!(exp_a[1], exp_b[0]);
        assert_eq!(exp_a[0], exp_c[3]);
        assert_eq!(exp_a[1], exp_c[2]);
        assert!(exp_c[0].is_none());
        assert!(exp_c[1].is_none());
    }

    #[test]
    fn validate_sub_effects_enforces_exact_contracts() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let skills = vec![panel_area(
            0,
            300_003,
            Some(0),
            vec![Position { x: 10, y: 90 }],
        )];
        let expanded = expand_side_releases(4, 1, &skills).unwrap()[0]
            .clone()
            .unwrap();
        assert_eq!(expanded.len(), 15);
        validate_sub_effects(&expanded, &expanded, "ok").unwrap();

        let mut slightly_shifted = expanded.clone();
        slightly_shifted[0].position.x += 5e-4;
        validate_sub_effects(&expanded, &slightly_shifted, "tol").unwrap();

        let mut bad_tick = expanded.clone();
        bad_tick[0].tick = 1;
        assert!(validate_sub_effects(&expanded, &bad_tick, "tick").is_err());

        let mut bad_pos = expanded.clone();
        bad_pos[0].position.x += 2e-3;
        assert!(validate_sub_effects(&expanded, &bad_pos, "pos").is_err());

        let mut bad_radius = expanded.clone();
        bad_radius[0].radius += 0.1;
        assert!(validate_sub_effects(&expanded, &bad_radius, "radius").is_err());

        let mut nan_pos = expanded.clone();
        nan_pos[0].position.y = f64::NAN;
        assert!(validate_sub_effects(&expanded, &nan_pos, "nan").is_err());

        let extra_cov = serde_json::json!({
            "tick": expanded[0].tick,
            "position": {"x": expanded[0].position.x, "y": expanded[0].position.y},
            "radius": expanded[0].radius,
            "coverage": 1.0,
        });
        assert!(serde_json::from_value::<ExpandedSubEffect>(extra_cov).is_err());
    }
}
