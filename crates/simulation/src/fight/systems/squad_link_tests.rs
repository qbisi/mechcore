use mechcore_frame::EventPayload;
use mechcore_modpack::pack_rules::{Effect, SquadLinkEffect, SquadLinkMode};

use crate::{
    fight::{
        DamageHit, EffectTarget, FightActorRef, HitKind, Provider, Reach, Simulation,
        math::space_to_q32,
    },
    layout,
    rules::UnitDomain,
    test_support::{LayoutDraft, PackDraft, unit_by_index},
};

fn move_unit(sim: &mut Simulation, unit_id: u64, x_space: i64, z_space: i64) {
    let actor = sim.actors.get_mut(&unit_id).unwrap();
    (actor.x, actor.z) = (x_space, z_space);
    (actor.x_q32, actor.z_q32) = (space_to_q32(x_space), space_to_q32(z_space));
}

fn direct_hit(sim: &Simulation, attacker: u64, target: u64, amount: i64) -> DamageHit {
    let (source, victim) = (&sim.actors[&attacker], &sim.actors[&target]);
    DamageHit {
        cause: None,
        source: Some(source.object_ref()),
        source_team: source.placement.team,
        team: source.placement.team,
        effect: EffectTarget::Opponent,
        amount,
        provider: Provider::Skill { melee: false },
        crosses_shields: false,
        shield_damage: None,
        projectile: None,
        skill_slot: Some(0),
        aimed: Some(FightActorRef::Unit(target)),
        center_q32: (victim.x_q32, victim.z_q32),
        center_y_q32: None,
        strikes_buildings: true,
        splash_radius: 0,
        reach: Reach::Domain(UnitDomain::Ground),
        skill_damage: None,
        kind: HitKind::Primary,
        shield: None,
    }
}

fn share_link_catalog() -> crate::SimulationCatalog {
    let mut draft = PackDraft::sandbox();
    draft.tech(
        "brawler",
        "link_pool",
        vec![Effect::SquadLink(SquadLinkEffect {
            link_distance: 25.0,
            max_group_size: None,
            mode: SquadLinkMode::ShareDamage,
        })],
    );
    draft.compile()
}

#[test]
fn share_damage_divides_without_floor_splits_merges_and_handles_death_and_emp() {
    let catalog = share_link_catalog();
    let mut sim = LayoutDraft::new()
        .blue_tech("brawler", &["link_pool"])
        .blue("brawler", -25, -105)
        .blue("brawler", 5, -105)
        .blue("brawler", 35, -105)
        .red("sniper", 0, -100)
        .sim(&catalog);
    let [u0, u1, u2] = [
        unit_by_index(&sim, 0, 0),
        unit_by_index(&sim, 0, 1),
        unit_by_index(&sim, 0, 2),
    ];
    let enemy = unit_by_index(&sim, 1, 0);

    let members = sim.squad_links.shared_damage_members(u0).expect("linked");
    assert_eq!(members.len(), 3);

    // 2 / 3 == 0 deals zero (no floor-at-1); 300 divides evenly 100 each in member order.
    let before = [
        sim.actors[&u0].life,
        sim.actors[&u1].life,
        sim.actors[&u2].life,
    ];
    let mut events = Vec::new();
    sim.perform_damage(direct_hit(&sim, enemy, u0, 2), &mut events)
        .unwrap();
    assert_eq!(
        [
            sim.actors[&u0].life,
            sim.actors[&u1].life,
            sim.actors[&u2].life
        ],
        before
    );
    assert_eq!(events.len(), 0);

    sim.perform_damage(direct_hit(&sim, enemy, u1, 300), &mut events)
        .unwrap();
    assert_eq!(
        [
            before[0] - sim.actors[&u0].life,
            before[1] - sim.actors[&u1].life,
            before[2] - sim.actors[&u2].life,
        ],
        [100, 100, 100]
    );
    let targets: Vec<u64> = events
        .iter()
        .filter_map(|e| match e.payload {
            EventPayload::Damage { amount: 100, .. } => e.target.map(|t| t.id),
            _ => None,
        })
        .collect();
    assert_eq!(targets, members);

    // Split on move, unlink on EMP, re-link on EMP end, dissolve on death.
    move_unit(&mut sim, u2, 200_000, -100_000);
    sim.update_squad_links().unwrap();
    assert_eq!(
        (
            sim.squad_links.shared_damage_members(u0).map(|m| m.len()),
            sim.squad_links.shared_damage_members(u2)
        ),
        (Some(2), None)
    );
    sim.damage_rules.set_tech_disabled(u0, true);
    sim.on_squad_link_tech_disabled(u0).unwrap();
    assert_eq!(
        (
            sim.squad_links.shared_damage_members(u0),
            sim.squad_links.shared_damage_members(u1)
        ),
        (None, None)
    );
    sim.damage_rules.set_tech_disabled(u0, false);
    sim.update_squad_links().unwrap();
    assert_eq!(
        sim.squad_links.shared_damage_members(u0).map(|m| m.len()),
        Some(2)
    );
    sim.actors.get_mut(&u0).unwrap().life = 0;
    sim.on_squad_link_unit_dead(u0).unwrap();
    assert_eq!(sim.squad_links.shared_damage_members(u1), None);
}

#[test]
fn scale_damage_applies_at_s0_caps_group_size_and_updates_on_death_and_arrival() {
    let mut draft = PackDraft::sandbox();
    draft.tech(
        "sniper",
        "grid_amp",
        vec![Effect::SquadLink(SquadLinkEffect {
            link_distance: 35.0,
            max_group_size: Some(2),
            mode: SquadLinkMode::ScaleDamage {
                damage_rate_per_link: 0.8,
            },
        })],
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .round(2)
        .blue_tech("sniper", &["grid_amp"])
        .blue("sniper", -20, -100)
        .blue("sniper", 0, -100)
        .blue("sniper", 20, -100)
        .blue_opts("sniper", -330, 260, "travelling: true")
        .red("brawler", 5, -105)
        .sim(&catalog);

    let [s0, s1, s2, flank] = [
        unit_by_index(&sim, 0, 0),
        unit_by_index(&sim, 0, 1),
        unit_by_index(&sim, 0, 2),
        unit_by_index(&sim, 0, 3),
    ];
    let dmg = |s: &Simulation, id: u64| s.actors[&id].stats.normal_damage(&s.actors[&id].rules);
    assert_eq!(
        (
            dmg(&sim, s0),
            dmg(&sim, s1),
            dmg(&sim, s2),
            dmg(&sim, flank)
        ),
        (3599, 3599, 3599, 2000)
    );

    sim.actors.get_mut(&s0).unwrap().life = 0;
    sim.on_squad_link_unit_dead(s0).unwrap();
    assert_eq!(dmg(&sim, s2), 3599);
    sim.actors.get_mut(&s1).unwrap().life = 0;
    sim.on_squad_link_unit_dead(s1).unwrap();
    assert_eq!(dmg(&sim, s2), 2000);

    move_unit(&mut sim, flank, 35_000, -100_000);
    sim.end_super_deployment();
    assert_eq!((dmg(&sim, s2), dmg(&sim, flank)), (3599, 3599));

    sim.change_team(flank, (1, &[]), 10, &mut Vec::new())
        .unwrap();
    assert_eq!((dmg(&sim, s2), dmg(&sim, flank)), (2000, 2000));
}

#[test]
fn multiple_squad_links_coexist_and_duplicate_share_damage_fails_closed() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "brawler",
            "dual_link",
            vec![
                Effect::SquadLink(SquadLinkEffect {
                    link_distance: 25.0,
                    max_group_size: None,
                    mode: SquadLinkMode::ShareDamage,
                }),
                Effect::SquadLink(SquadLinkEffect {
                    link_distance: 35.0,
                    max_group_size: Some(2),
                    mode: SquadLinkMode::ScaleDamage {
                        damage_rate_per_link: 0.5,
                    },
                }),
            ],
        )
        .tech(
            "brawler",
            "dup_share",
            vec![
                Effect::SquadLink(SquadLinkEffect {
                    link_distance: 25.0,
                    max_group_size: None,
                    mode: SquadLinkMode::ShareDamage,
                }),
                Effect::SquadLink(SquadLinkEffect {
                    link_distance: 35.0,
                    max_group_size: None,
                    mode: SquadLinkMode::ShareDamage,
                }),
            ],
        );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("brawler", &["dual_link"])
        .blue("brawler", 5, -105)
        .blue("brawler", 35, -105)
        .red("sniper", 0, -100)
        .sim(&catalog);
    let (u0, u1, enemy) = (
        unit_by_index(&sim, 0, 0),
        unit_by_index(&sim, 0, 1),
        unit_by_index(&sim, 1, 0),
    );
    assert_eq!(
        sim.squad_links.shared_damage_members(u0).map(|m| m.len()),
        Some(2)
    );
    assert_eq!(
        sim.actors[&u0].stats.normal_damage(&sim.actors[&u0].rules),
        4500
    );

    let before = [sim.actors[&u0].life, sim.actors[&u1].life];
    sim.perform_damage(direct_hit(&sim, enemy, u0, 200), &mut Vec::new())
        .unwrap();
    assert_eq!(
        [
            before[0] - sim.actors[&u0].life,
            before[1] - sim.actors[&u1].life
        ],
        [100, 100]
    );

    let dup_yaml = LayoutDraft::new()
        .blue_tech("brawler", &["dup_share"])
        .blue("brawler", 5, -105)
        .red("sniper", 0, -100)
        .to_yaml();
    let parsed =
        mechcore_document::parse_layout_yaml_with(&catalog.rules, dup_yaml.as_bytes()).unwrap();
    assert!(
        layout::prepare(parsed, &catalog)
            .unwrap_err()
            .to_string()
            .contains("multiple share_damage squad_link")
    );
}

#[test]
fn same_tick_death_preserves_share_damage_divisor_until_death_cleanup() {
    let catalog = share_link_catalog();
    let mut sim = LayoutDraft::new()
        .blue_tech("brawler", &["link_pool"])
        .blue("brawler", 5, -105)
        .blue("brawler", 35, -105)
        .red("sniper", 0, -100)
        .sim(&catalog);
    let (u0, u1, enemy) = (
        unit_by_index(&sim, 0, 0),
        unit_by_index(&sim, 0, 1),
        unit_by_index(&sim, 1, 0),
    );
    sim.actors.get_mut(&u0).unwrap().life = 51;
    sim.actors.get_mut(&u1).unwrap().life = 3632;

    sim.perform_damage(direct_hit(&sim, enemy, u0, 608), &mut Vec::new())
        .unwrap();
    assert_eq!((sim.actors[&u0].life, sim.actors[&u1].life), (0, 3328));

    sim.perform_damage(direct_hit(&sim, enemy, u1, 608), &mut Vec::new())
        .unwrap();
    assert_eq!(sim.actors[&u1].life, 3024);

    sim.on_squad_link_unit_dead(u0).unwrap();
    sim.perform_damage(direct_hit(&sim, enemy, u1, 608), &mut Vec::new())
        .unwrap();
    assert_eq!(sim.actors[&u1].life, 2416);
}
