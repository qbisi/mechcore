//! The map's committed skill deployments, read from the embedded
//! layout. Their presentation is independent of the damage or terrain.

use mechcore_document::compiled_catalog::SkillPresentationGeometry;
use mechcore_document::{BattleSkillEntry, CompiledCatalog, Layout};
use serde::Serialize;

use super::{centimetres, scaled};

/// The shape of a committed release preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentGeometry {
    Line,
    Circle,
    Path,
}

impl From<SkillPresentationGeometry> for DeploymentGeometry {
    fn from(value: SkillPresentationGeometry) -> Self {
        match value {
            SkillPresentationGeometry::Line => Self::Line,
            SkillPresentationGeometry::Circle => Self::Circle,
            SkillPresentationGeometry::Path => Self::Path,
        }
    }
}

/// One release, in world centimetres and milliseconds. Standing oil is not
/// a new deployment. Multiple releases remain distinct even if their terrain
/// later becomes one visible surface.
#[derive(Debug, Serialize)]
pub struct Deployment {
    /// Native MCFR `identities.skills[].skill_id` (`None` only in layout-only preview tests).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<u64>,
    pub team: u32,
    pub ordinal: usize,
    pub key: String,
    pub geometry: DeploymentGeometry,
    pub x0: i64,
    pub z0: i64,
    pub x1: i64,
    pub z1: i64,
    pub radius: i64,
    pub start_ms: i64,
    pub interval_ms: i64,
    pub count: u32,
    /// Ordered control points for a persistent waypoint path.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<[i64; 2]>,
    /// Native MCFR tick of this skill's first resolved sub-effect (`identities.skills[].trigger_tick`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_tick: Option<u32>,
}

pub(crate) fn deployments_with(
    catalog: &CompiledCatalog,
    layout: Option<&Layout>,
) -> Vec<Deployment> {
    let Some(layout) = layout else {
        return Vec::new();
    };
    let Ok(((_, blue), (_, red))) = layout.blue_red_slots() else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for (team, side) in [(0, blue), (1, red)] {
        let turn = if team == 0 { 100 } else { -100 };
        for (ordinal, entry) in side.tactics.iter().enumerate() {
            let BattleSkillEntry::Release(release) = entry else {
                continue;
            };
            let Some(spec) = catalog.skill_presentations.get(&release.type_name) else {
                continue;
            };
            let geometry = DeploymentGeometry::from(spec.geometry);
            let (from, to) = match (geometry, release.positions.as_slice()) {
                (DeploymentGeometry::Line, [from, to])
                | (DeploymentGeometry::Path, [from, _, to]) => (from, to),
                (DeploymentGeometry::Circle, [point]) => (point, point),
                _ => continue,
            };
            result.push(Deployment {
                skill_id: None,
                team,
                ordinal,
                key: release.type_name.clone(),
                geometry,
                x0: i64::from(from.x) * turn,
                z0: i64::from(from.y) * turn,
                x1: i64::from(to.x) * turn,
                z1: i64::from(to.y) * turn,
                radius: centimetres(spec.radius_q32),
                start_ms: scaled(spec.start_time_q32, 1000),
                interval_ms: scaled(spec.interval_time_q32, 1000),
                count: spec.count,
                path: if geometry == DeploymentGeometry::Path {
                    release
                        .positions
                        .iter()
                        .map(|p| [i64::from(p.x) * turn, i64::from(p.y) * turn])
                        .collect()
                } else {
                    Vec::new()
                },
                trigger_tick: None,
            });
        }
    }
    result
}

#[cfg(test)]
#[cfg(feature = "mechabellum-tests")]
mod tests {
    use super::{CompiledCatalog, DeploymentGeometry, deployments_with};

    fn parse_and_deployments(yaml: &[u8]) -> Vec<super::Deployment> {
        let catalog = CompiledCatalog::test_mechabellum();
        let layout = CompiledCatalog::scope(catalog, || {
            mechcore_document::parse_embedded_yaml(yaml).unwrap()
        });
        deployments_with(catalog, Some(&layout))
    }

    #[test]
    fn beacon_variants_preserve_three_ordered_points_in_world_coordinates() {
        let releases = parse_and_deployments(
            br"
kind: layout
round: 2
sides:
  south:
    team: blue
    units: []
    tactics:
    - {name: mobile_beacon, positions: [{x: -100, y: -200}, {x: 50, y: 0}, {x: 50, y: 100}]}
  north:
    team: red
    units: []
    tactics:
    - {name: mobile_beacon_card, positions: [{x: 60, y: -120}, {x: 60, y: -120}, {x: -20, y: 80}]}
",
        );
        assert_eq!(releases.len(), 2);
        assert!(releases.iter().all(|d| {
            d.geometry == DeploymentGeometry::Path
                && d.radius == 4000
                && d.start_ms == 0
                && d.interval_ms == 0
                && d.trigger_tick.is_none()
        }));
        assert_eq!(
            releases[0].path,
            [[-10000, -20000], [5000, 0], [5000, 10000]]
        );
        assert_eq!(
            releases[1].path,
            [[-6000, 12000], [-6000, 12000], [2000, -8000]]
        );
    }

    #[test]
    fn buff_and_shield_previews_use_release_ranges_without_buff_lifetimes() {
        let releases = parse_and_deployments(
            br"
kind: layout
round: 2
sides:
  south:
    team: blue
    units: []
    tactics:
    - {name: electromagnetic_impact, positions: [{x: -40, y: 60}]}
    - {name: electromagnetic_blast, positions: [{x: 40, y: 60}]}
    - {name: photon_emission, positions: [{x: 0, y: -110}]}
  north:
    team: red
    units: []
    tactics:
    - {name: shield_airdrop, positions: [{x: 30, y: -80}]}
    - {name: shield_airdrop, standing: {position: {x: -80, y: -100}}}
",
        );
        assert_eq!(
            releases
                .iter()
                .map(|d| (d.radius, d.start_ms))
                .collect::<Vec<_>>(),
            [(6000, 2700), (13000, 2700), (11000, 600), (7000, 1000)]
        );
        assert!(releases.iter().all(|d| {
            d.geometry == DeploymentGeometry::Circle
                && (d.x0, d.z0) == (d.x1, d.z1)
                && d.count == 1
                && d.interval_ms == 0
                && d.trigger_tick.is_none()
        }));
        assert_eq!((releases[0].x0, releases[0].z0), (-4000, 6000));
        assert_eq!(
            (releases[3].team, releases[3].x0, releases[3].z0),
            (1, -3000, 8000)
        );
    }

    #[test]
    fn summons_use_their_deployment_ranges_and_creator_appearance_delay() {
        let releases = parse_and_deployments(
            br"
kind: layout
round: 1
sides:
  south:
    team: blue
    units: []
    tactics:
    - {name: underground_threat, positions: [{x: 0, y: 70}]}
    - {name: rhino_assault, positions: [{x: 0, y: 70}]}
    - {name: wasp_swarm, positions: [{x: 0, y: 70}]}
    - {name: mobilize_battleship, positions: [{x: 0, y: 70}]}
    - {name: vulcans_descent, positions: [{x: 0, y: 70}]}
  north: {team: red, units: []}
",
        );
        assert_eq!(
            releases.iter().map(|d| d.radius).collect::<Vec<_>>(),
            [3200, 2000, 2500, 2500, 2500]
        );
        assert!(
            releases
                .iter()
                .all(|d| d.geometry == DeploymentGeometry::Circle
                    && d.start_ms == 2300
                    && d.count == 1
                    && d.interval_ms == 0)
        );
    }

    #[test]
    fn single_impacts_have_circle_ranges() {
        let releases = parse_and_deployments(
            br"
kind: layout
round: 1
sides:
  south:
    team: blue
    units: []
    tactics:
    - {name: missile_strike, positions: [{x: -35, y: 70}]}
    - {name: heavy_missile_strike, positions: [{x: 60, y: 100}]}
    - {name: nuke, positions: [{x: 0, y: 80}]}
    - {name: orbital_javelin, positions: [{x: 30, y: 70}]}
  north:
    team: red
    units: []
    tactics:
    - {name: nuke, positions: [{x: 90, y: 40}]}
",
        );
        assert_eq!(releases.len(), 5);
        let sizes: Vec<_> = releases.iter().map(|d| (d.radius, d.start_ms)).collect();
        assert_eq!(
            sizes,
            [
                (4000, 3000),
                (4000, 3000),
                (10000, 15000),
                (3000, 3000),
                (10000, 15000)
            ]
        );
        assert!(
            releases
                .iter()
                .all(|d| d.geometry == DeploymentGeometry::Circle
                    && d.x0 == d.x1
                    && d.z0 == d.z1
                    && d.count == 1
                    && d.interval_ms == 0)
        );
        assert_eq!((releases[4].x0, releases[4].z0), (-9000, -4000));
    }

    #[test]
    fn random_strikes_use_the_outer_footprint_and_preserve_their_release_side() {
        let releases = parse_and_deployments(
            br"
kind: layout
round: 1
sides:
  south:
    team: blue
    units: []
    tactics:
    - {name: orbital_bombardment, positions: [{x: -25, y: 40}]}
  north:
    team: red
    units: []
    tactics:
    - {name: lightning_storm, positions: [{x: 90, y: 70}]}
",
        );
        assert_eq!(releases.len(), 2);
        for release in &releases {
            assert_eq!(release.geometry, DeploymentGeometry::Circle);
            // The preview covers the entire random strike, not one 30 m hit.
            assert_eq!(release.radius, 13000);
            assert_eq!(release.start_ms, 3000);
            assert_eq!((release.x0, release.z0), (release.x1, release.z1));
        }
        assert_eq!((releases[0].count, releases[0].interval_ms), (15, 1000));
        assert_eq!((releases[1].count, releases[1].interval_ms), (30, 400));
        assert_eq!(
            (releases[0].team, releases[0].x0, releases[0].z0),
            (0, -2500, 4000)
        );
        assert_eq!(
            (releases[1].team, releases[1].x0, releases[1].z0),
            (1, -9000, -7000)
        );
    }

    #[test]
    fn ion_preview_reads_the_damage_row_and_preserves_release_direction() {
        let releases = parse_and_deployments(
            br"
kind: layout
round: 1
sides:
  south:
    team: blue
    units: []
    tactics:
    - {name: ion_blast, positions: [{x: -90, y: 40}, {x: 90, y: 40}]}
  north:
    team: red
    units: []
    tactics:
    - {name: ion_blast, positions: [{x: -90, y: 40}, {x: 90, y: 40}]}
",
        );
        assert_eq!(releases.len(), 2);
        for d in &releases {
            assert_eq!(
                (d.radius, d.start_ms, d.interval_ms, d.count),
                (2000, 3000, 300, 60)
            );
        }
        assert_eq!((releases[0].x0, releases[0].x1), (-9000, 9000));
        assert_eq!((releases[1].x0, releases[1].x1), (9000, -9000));
        assert_eq!((releases[0].z0, releases[1].z0), (4000, -4000));
    }

    #[test]
    fn releases_keep_order_and_world_coordinates_without_replaying_standing_oil() {
        let releases = parse_and_deployments(
            br"
kind: layout
round: 2
sides:
  south:
    team: blue
    units: []
    tactics:
    - {name: sticky_oil_bomb, standing: {control_points: [{x: -50, y: -40}, {x: 55, y: -40}]}}
    - {name: incendiary_bomb, positions: [{x: -70, y: -40}, {x: 70, y: -40}]}
    - {name: acid_blast, positions: [{x: -70, y: -20}, {x: 70, y: -20}]}
  north:
    team: red
    units: []
    tactics:
    - {name: smoke_bomb, positions: [{x: -80, y: -40}, {x: 80, y: -40}]}
    - {name: sticky_oil_bomb, positions: [{x: -50, y: -60}, {x: 55, y: -60}]}
",
        );
        assert_eq!(releases.len(), 4);
        assert_eq!(releases[0].key, "incendiary_bomb");
        assert_eq!(releases[0].ordinal, 1);
        assert_eq!(
            (
                releases[0].x0,
                releases[0].z0,
                releases[0].x1,
                releases[0].z1
            ),
            (-7000, -4000, 7000, -4000)
        );
        assert_eq!(releases[2].team, 1);
        assert_eq!(
            (
                releases[2].x0,
                releases[2].z0,
                releases[2].x1,
                releases[2].z1
            ),
            (8000, 4000, -8000, 4000)
        );
        assert_eq!(releases[3].ordinal, 1);
        assert!(
            releases
                .iter()
                .all(|d| d.radius > 0 && d.start_ms > 0 && d.count > 0)
        );
    }
}
