//! Formation experience accumulation and kill/assist distribution.
//!
//! Every hit records its attacker on the target's unique attacker list in
//! first-hit order. When a target dies, its experience bounty is distributed
//! immediately:
//!
//! - if the killer is an eligible unit, its formation receives the full bounty;
//!   otherwise the bounty is added to the assist pool;
//! - an assist pool of `bounty * assist_kill_exp_rate` is split evenly across
//!   every eligible formation that hit the target plus every eligible friendly
//!   formation within `assist_exp_range` of the target, each counted once.
//!
//! Formations initialize to `-1.0` Q32.32 (or their positive starting layout
//! experience). The first gain starts from `0`, and totals clamp at the
//! formation's level bar.

use std::sync::Arc;

use mechcore_document::CompiledCatalog;
use mechcore_modpack::pack_rules::decimal_to_q32_trunc;

use super::*;
use crate::data::ExperienceRate;

/// Formation experience state, per-target attacker lists, and building bounties.
pub(in crate::fight) struct ExpSystem {
    /// The bars and loot of every unit type.
    pub(in crate::fight) table: Arc<ExperienceTable>,
    /// Each formation's experience, by formation.
    pub(in crate::fight) formations: BTreeMap<u64, FormationExperience>,
    /// Who has hit each target, first hit first.
    pub(in crate::fight) attackers: BTreeMap<ObjectRef, Vec<ObjectRef>>,
    /// What each building's destruction hands out, by building.
    pub(in crate::fight) building_exp: BTreeMap<u64, i64>,
}

impl ExpSystem {
    /// No experience gained yet, with each building's loot.
    pub(in crate::fight) fn new(
        table: Arc<ExperienceTable>,
        building_exp: BTreeMap<u64, i64>,
    ) -> Self {
        Self {
            table,
            formations: BTreeMap::new(),
            attackers: BTreeMap::new(),
            building_exp,
        }
    }
}

struct ExperienceRow {
    max_level: i64,
    upgrade_exp: Vec<i64>,
    loot_exp: Vec<i64>,
}

/// Each unit's experience bars and kill loot, loaded from [`CompiledCatalog`].
pub(crate) struct ExperienceTable {
    assist_kill_exp_rate: i64,
    /// Metres.
    assist_exp_range: i64,
    units: BTreeMap<String, ExperienceRow>,
}

impl ExperienceTable {
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let assist_kill_exp_rate =
            decimal_to_q32_trunc(doc.rules.world.experience.assist_kill_exp_rate)
                .map_err(Error::new)?;
        Ok(Self {
            assist_kill_exp_rate,
            assist_exp_range: doc.rules.world.experience.assist_exp_range,
            units: doc
                .rules
                .units
                .iter()
                .map(|(name, spec)| {
                    (
                        name.clone(),
                        ExperienceRow {
                            max_level: i64::from(spec.max_level),
                            upgrade_exp: spec.experience.upgrade_exp.clone(),
                            loot_exp: spec.experience.loot_exp.clone(),
                        },
                    )
                })
                .collect(),
        })
    }

    fn row(&self, type_name: &str) -> Result<&ExperienceRow> {
        self.units
            .get(type_name)
            .ok_or_else(|| Error::new(format!("{type_name:?} has no experience row")))
    }

    /// Experience required to level up from `level`, bounded by the unit's
    /// declared `max_level` and clamping to the last entry of `upgrade_exp`
    /// (matching [`CompiledCatalog::experience_full`]).
    fn bar(&self, type_name: &str, level: i64) -> Result<i64> {
        let row = self.row(type_name)?;
        if !(1..=row.max_level).contains(&level) {
            return Err(Error::new(format!(
                "{type_name:?} has no bar at level {level} (max_level={})",
                row.max_level
            )));
        }
        let last = row
            .upgrade_exp
            .len()
            .checked_sub(1)
            .ok_or_else(|| Error::new(format!("{type_name:?} has no bar at level {level}")))?;
        let index = usize::try_from(level - 1).unwrap_or_default().min(last);
        Ok(row.upgrade_exp[index])
    }

    /// What one unit of this level hands out when it is killed, clamped into
    /// `1..=max_level` and tail-clamped to the last `loot_exp` entry.
    fn loot(&self, type_name: &str, level: i64) -> Result<i64> {
        let row = self.row(type_name)?;
        if row.max_level < 1 {
            return Err(Error::new(format!(
                "{type_name:?} hands out nothing at level {level}"
            )));
        }
        let last = row.loot_exp.len().checked_sub(1).ok_or_else(|| {
            Error::new(format!("{type_name:?} hands out nothing at level {level}"))
        })?;
        let clamped = level.clamp(1, row.max_level);
        let index = usize::try_from(clamped - 1).unwrap_or_default().min(last);
        Ok(row.loot_exp[index])
    }
}

/// One formation's experience state in raw Q32.32 fixed-point.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct FormationExperience {
    team: u32,
    experience: i64,
    bar: i64,
    /// Card-level additive and multiplicative experience rate modifiers.
    rate: ExperienceRate,
}

impl FormationExperience {
    fn full(self) -> bool {
        self.experience >= self.bar
    }
}

impl Simulation {
    /// Seeds every formation's level threshold and initial experience.
    ///
    /// Formations default to `-1.0` Q32.32 and load any positive integer
    /// layout experience as `exp << 32`.
    pub(in crate::fight) fn seed_experience(&mut self) -> Result<()> {
        for actor in self.actors.values() {
            if self
                .exp
                .formations
                .contains_key(&actor.placement.formation_id)
            {
                continue;
            }
            let bar = self
                .exp
                .table
                .bar(&actor.placement.type_name, actor.placement.level)?;
            self.exp.formations.insert(
                actor.placement.formation_id,
                FormationExperience {
                    team: actor.placement.team,
                    experience: if actor.placement.exp > 0 {
                        actor.placement.exp << 32
                    } else {
                        -Q32_ONE
                    },
                    bar: bar << 32,
                    rate: actor.placement.experience_rate,
                },
            );
        }
        Ok(())
    }

    pub(in crate::fight) fn formation_states(&self) -> Vec<FormationState> {
        self.exp
            .formations
            .iter()
            .map(|(formation_id, formation)| FormationState {
                formation_id: *formation_id,
                team_id: formation.team,
                experience: formation.experience,
                max_experience: formation.bar,
            })
            .collect()
    }

    /// What killing the target hands out, or nothing when it hands out none.
    fn provided(&self, target: FightActorRef) -> Result<i64> {
        match target {
            FightActorRef::Unit(id) => {
                let actor = &self.actors[&id];
                self.exp
                    .table
                    .loot(&actor.placement.type_name, actor.placement.level)
            }
            FightActorRef::Building(id) => Ok(self.exp.building_exp.get(&id).copied().unwrap_or(0)),
        }
    }

    /// A unit that may take experience: alive, in a formation whose bar is
    /// not full.
    fn may_gain(&self, unit_id: u64) -> Option<u64> {
        let actor = self.actors.get(&unit_id)?;
        let formation = actor.placement.formation_id;
        (actor.alive()
            && self
                .exp
                .formations
                .get(&formation)
                .is_some_and(|state| !state.full()))
        .then_some(formation)
    }

    /// Truncates positive formation experience down to whole integers at
    /// battle end, preserving `-1.0` for formations that never gained experience.
    pub(in crate::fight) fn prune_experience(&mut self) {
        for state in self.exp.formations.values_mut() {
            if state.experience > 0 {
                state.experience &= !(Q32_ONE - 1);
            }
        }
    }

    /// Adds `amount` scaled by the formation's and unit's experience rates,
    /// starting from 0 if the formation was at `-1.0` and capping at its bar.
    ///
    /// Effective rate is `(1 + formation.add + own.add) * formation.remaining * own.remaining`,
    /// where `own` comes from `unit` (or the formation's first unit for assist
    /// shares) while its technologies are enabled.
    fn gain(&mut self, formation: u64, amount: i64, unit: Option<u64>) {
        let own = unit
            .or_else(|| {
                self.actors
                    .values()
                    .find(|actor| actor.placement.formation_id == formation)
                    .map(|actor| actor.placement.unit_id)
            })
            .and_then(|unit| self.actors.get(&unit))
            .filter(|actor| !self.is_tech_disabled(actor.placement.unit_id))
            .map(|actor| actor.placement.unit_experience_rate)
            .unwrap_or_default();
        if let Some(state) = self.exp.formations.get_mut(&formation) {
            let rate = q32_mul(
                q32_mul(
                    Q32_ONE
                        .saturating_add(state.rate.add)
                        .saturating_add(own.add),
                    state.rate.remaining,
                ),
                own.remaining,
            );
            // Q32.32 min with 43-raw-unit epsilon tolerance clamps near the bar.
            state.experience = fpoint_min(
                state
                    .experience
                    .max(0)
                    .saturating_add(q32_mul(amount, rate)),
                state.bar,
            );
        }
    }

    /// Records `source` as an attacker of `target` and distributes experience
    /// immediately if `killed` is true.
    pub(in crate::fight) fn count_experience(
        &mut self,
        source: Option<ObjectRef>,
        source_team: u32,
        target: FightActorRef,
        killed: bool,
    ) -> Result<()> {
        let provided = self.provided(target)?;
        // A building that hands out nothing keeps no list; a unit always does.
        if matches!(target, FightActorRef::Building(_)) && provided <= 0 {
            return Ok(());
        }
        let attackers = self.exp.attackers.entry(target.object_ref()).or_default();
        if let Some(source) = source
            && !attackers.contains(&source)
        {
            attackers.push(source);
        }
        if !killed {
            return Ok(());
        }
        self.hand_out(source, source_team, target, provided)
    }

    /// Distributes experience when `unit` is converted to `team`: awards no
    /// direct killer share, routing the entire bounty through the assist pool.
    pub(in crate::fight) fn hand_out_turned(&mut self, team: u32, unit: u64) -> Result<()> {
        let target = FightActorRef::Unit(unit);
        let provided = self.provided(target)?;
        self.hand_out(None, team, target, provided)
    }

    /// Computes and distributes kill and assist experience for `target`.
    fn hand_out(
        &mut self,
        source: Option<ObjectRef>,
        source_team: u32,
        target: FightActorRef,
        provided: i64,
    ) -> Result<()> {
        let base = provided << 32;
        let mut pool = q32_mul(base, self.exp.table.assist_kill_exp_rate);
        let killer = source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id);
        match killer {
            Some(unit) => {
                if let Some(formation) = self.may_gain(unit) {
                    self.gain(formation, base, Some(unit));
                }
            }
            None => pool = pool.saturating_add(base),
        }
        let mut shared = Vec::<u64>::new();
        for attacker in self
            .exp
            .attackers
            .get(&target.object_ref())
            .cloned()
            .unwrap_or_default()
        {
            if attacker.kind != ObjectKind::Unit {
                continue;
            }
            if let Some(formation) = self.may_gain(attacker.id)
                && !shared.contains(&formation)
            {
                shared.push(formation);
            }
        }
        // Unowned projectile hits use `source_team`; completely unattributed
        // kills (such as landing drop impacts) credit the opposing side of
        // the killed target regardless of who triggered the drop.
        let side = match source {
            Some(source) => self.side_of(source).or(Some(source_team)),
            None => self.side_of(target.object_ref()).map(|team| team ^ 1),
        };
        // Friendly-fire kills award assist proximity to the victim's enemies.
        let side = side.map(|side| {
            if Some(side) == self.side_of(target.object_ref()) {
                side ^ 1
            } else {
                side
            }
        });
        if let Some(side) = side {
            self.add_nearby(side, target, &mut shared)?;
            // A kill no unit made, with no one to share it, goes to every unit
            // of the killer's side that may take experience.
            if killer.is_none() && shared.is_empty() {
                let units = self
                    .actors
                    .values()
                    .filter(|actor| actor.placement.team == side)
                    .map(|actor| actor.placement.unit_id)
                    .collect::<Vec<_>>();
                for unit in units {
                    if let Some(formation) = self.may_gain(unit)
                        && !shared.contains(&formation)
                    {
                        shared.push(formation);
                    }
                }
            }
        }
        if shared.is_empty() {
            return Ok(());
        }
        let count = i64::try_from(shared.len()).map_err(|_| Error::new("too many sharers"))?;
        let share = q32_div(pool, count << 32);
        for formation in shared {
            self.gain(formation, share, None);
        }
        self.exp.attackers.remove(&target.object_ref());
        Ok(())
    }

    fn side_of(&self, object: ObjectRef) -> Option<u32> {
        match object.kind {
            ObjectKind::Unit => self
                .actors
                .get(&object.id)
                .map(|actor| actor.placement.team),
            ObjectKind::Building => self
                .buildings
                .iter()
                .find(|building| building.building_id == object.id)
                .map(|building| building.team_id),
            _ => None,
        }
    }

    /// Appends every eligible formation on `side` with a unit found in the
    /// unit quadtree query square of width `assist_exp_range` around `target`
    /// whose edge distance is `<= assist_exp_range` (with Q32.32 epsilon).
    /// Matches quadtree membership without rechecking unit liveness.
    fn add_nearby(&self, side: u32, target: FightActorRef, shared: &mut Vec<u64>) -> Result<()> {
        let (x, z) = match target {
            FightActorRef::Unit(id) => {
                let actor = &self.actors[&id];
                (actor.x_q32, actor.z_q32)
            }
            FightActorRef::Building(id) => self
                .buildings
                .iter()
                .find(|building| building.building_id == id)
                .map(|building| (building.position.x, building.position.z))
                .ok_or_else(|| Error::new("a killed building is absent"))?,
        };
        let range = self.exp.table.assist_exp_range << 32;
        let Some(tree) = self.mech_quadtrees.get(&side) else {
            return Ok(());
        };
        for found in tree.query_square(x, z, range) {
            let FightActorRef::Unit(id) = found else {
                continue;
            };
            let Some(actor) = self.actors.get(&id) else {
                continue;
            };
            // Dynamically summoned and team-converted units have no eligible
            // formation and do not dilute the assist pool.
            if self.is_summoned(id) || actor.placement.team != actor.original_team {
                continue;
            }
            let formation = actor.placement.formation_id;
            if shared.contains(&formation) {
                continue;
            }
            let distance =
                native_q32_magnitude(actor.x_q32.wrapping_sub(x), actor.z_q32.wrapping_sub(z));
            let edge = distance.wrapping_sub(space_to_q32(actor.rules.collision_radius()));
            if fpoint_less_or_equal(edge, range) {
                shared.push(formation);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ExperienceTable;
    use crate::test_support::{LayoutDraft, PackDraft};

    #[test]
    fn experience_table_and_seeding_align_with_per_unit_max_level() {
        let mut draft = PackDraft::sandbox();
        draft.rules_mut(|rules| {
            let trooper = rules.units.get_mut("trooper").unwrap();
            trooper.max_level = 3;
            trooper.experience.upgrade_exp = vec![800, 1600];
            trooper.experience.loot_exp = vec![200, 400, 600];

            let brawler = rules.units.get_mut("brawler").unwrap();
            brawler.max_level = 4;
            brawler.experience.upgrade_exp = vec![500];
            brawler.experience.loot_exp = vec![100, 200];

            let sniper = rules.units.get_mut("sniper").unwrap();
            sniper.max_level = 12;
            sniper.experience.upgrade_exp = (1..=11).map(|n| n * 100).collect();
            sniper.experience.loot_exp = (1..=12).map(|n| n * 50).collect();
        });
        let catalog = draft.compile();
        let table = ExperienceTable::from_document(&catalog.document).unwrap();

        // `max_level < 9`: level 3 tail-clamps `upgrade_exp`, level 4 rejected in `bar`,
        // `loot` clamps parent-inherited high levels to `max_level`.
        for level in 1..=3 {
            assert_eq!(
                table.bar("trooper", i64::from(level)).unwrap(),
                i64::from(catalog.document.experience_full("trooper", level).unwrap())
            );
        }
        assert!(table.bar("trooper", 0).is_err());
        assert!(table.bar("trooper", 4).is_err());
        assert_eq!(table.loot("trooper", 1).unwrap(), 200);
        assert_eq!(table.loot("trooper", 3).unwrap(), 600);
        assert_eq!(table.loot("trooper", 5).unwrap(), 600);

        // Short tables tail-clamp cleanly within `1..=max_level`.
        assert_eq!(table.bar("brawler", 4).unwrap(), 500);
        assert_eq!(table.loot("brawler", 4).unwrap(), 200);

        // `max_level > 9`: levels 9..=12 read entries 8..=10 instead of clamping at 8/9.
        for level in 1..=12 {
            assert_eq!(
                table.bar("sniper", i64::from(level)).unwrap(),
                i64::from(catalog.document.experience_full("sniper", level).unwrap())
            );
        }
        assert_eq!(table.bar("sniper", 9).unwrap(), 900);
        assert_eq!(table.bar("sniper", 10).unwrap(), 1000);
        assert_eq!(table.bar("sniper", 12).unwrap(), 1100);
        assert!(table.bar("sniper", 13).is_err());
        assert_eq!(table.loot("sniper", 10).unwrap(), 500);
        assert_eq!(table.loot("sniper", 12).unwrap(), 600);
        assert_eq!(table.loot("sniper", 13).unwrap(), 600);

        // End-to-end `seed_experience` succeeds for both `max_level < 9` and `max_level > 9`.
        let sim = LayoutDraft::new()
            .blue_opts("trooper", 5, -40, "level: 3")
            .red_opts("sniper", 0, -200, "level: 10")
            .sim(&catalog);
        let bars: Vec<i64> = sim
            .formation_states()
            .into_iter()
            .map(|state| state.max_experience >> 32)
            .collect();
        assert_eq!(bars, vec![1600, 1000]);
    }
}
