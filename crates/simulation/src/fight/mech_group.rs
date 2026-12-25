//! Proximity-linked unit groups for damage sharing and group damage scaling.
//!
//! Each side tracks eligible units by unit type and dynamically maintains
//! connected chains of units of the same type whose edge-to-edge 2D distance
//! is within `share_distance_q32` (using tolerant Q32.32 `<=`). At battle
//! start, all units of a type start in one group chained squad-by-squad by
//! nearest endpoints; each tick, every unit splits disconnected components,
//! merges reachable groups, and absorbs reachable ungrouped units.
//!
//! Group behavior depends on `GroupPurpose`:
//! - `DamageShare`: incoming damage to a member (after target rate, flat
//!   reduction, and stealth) is divided by total group size (including dead
//!   members still in the group) and dealt equally to each living member in
//!   group order without further reduction or re-sharing ([`Simulation::strike`]).
//! - `DamageChange`: writes an attack-damage rate overlay on every member's
//!   main skill equal to `damage_rate_q32 * (min(group_len, max_count) - 1)`,
//!   withdrawing it when a unit leaves its group.

use super::*;
use crate::data::{Channel, Entry, Index};
use crate::modifier::{GroupPurpose, MechGroup};

/// Overlay source key used for `DamageChange` group damage-rate entries.
const SOURCE: &str = "MechGroupInternal";

/// Q32.32 approximate-equality tolerance (~1e-5 in fixed-point raw units).
const APPROXIMATELY: i64 = 0xA7C5;

/// Per-battle state for unit grouping across all teams.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct MechGroupSystem {
    /// Shared link-distance threshold last updated by `available_group_units`.
    share_distance_q32: i64,
    /// Per-team group managers indexed by team ID.
    teams: BTreeMap<u32, TeamGroups>,
    /// Registered grouping modifier configuration per unit.
    sources: BTreeMap<u64, MechGroup>,
    /// Stored link distance per unit, independent of active registration
    /// (retained while disabled; cleared on death deactivation).
    distances: BTreeMap<u64, i64>,
    /// Ordered member lists indexed by internal group ID.
    groups: BTreeMap<u64, Vec<u64>>,
    /// Active group membership per unit ID.
    member_of: BTreeMap<u64, u64>,
    next_group: u64,
}

/// Per-team grouped unit pools and active group order.
#[derive(Debug, Clone, Default)]
struct TeamGroups {
    /// Registered units bucketed by `unit_type_id` in ascending key order.
    grouped: BTreeMap<u32, Vec<u64>>,
    /// Active group IDs in deterministic manager order.
    order: Vec<u64>,
}

/// Approximate Q32.32 equality within `APPROXIMATELY` raw units (false for sentinel).
const fn approximately(left: i64, right: i64) -> bool {
    const SENTINEL: i64 = i64::MIN + 1;
    left != SENTINEL && right != SENTINEL && left.abs_diff(right) <= APPROXIMATELY as u64
}

impl Simulation {
    /// Edge-to-edge 2D Q32.32 distance between two units, clamped at zero.
    pub(in crate::fight) fn distance_2d(&self, one: u64, two: u64) -> i64 {
        let (one, two) = (&self.actors[&one], &self.actors[&two]);
        math::native_q32_magnitude(
            two.x_q32.saturating_sub(one.x_q32),
            two.z_q32.saturating_sub(one.z_q32),
        )
        .saturating_sub(space_to_q32(one.rules.collision_radius()))
        .saturating_sub(space_to_q32(two.rules.collision_radius()))
        .max(0)
    }

    fn within_share(&self, one: u64, two: u64) -> bool {
        math::fpoint_less_or_equal(
            self.distance_2d(one, two),
            self.mech_groups.share_distance_q32,
        )
    }

    /// Spatial ordering comparator: compares world `z_q32` when differing by
    /// more than 43 raw Q32.32 units, falling back to `x_q32`.
    fn group_order(&self, one: u64, two: u64) -> Ordering {
        let (one, two) = (&self.actors[&one], &self.actors[&two]);
        if one.z_q32.abs_diff(two.z_q32) > 43 {
            one.z_q32.cmp(&two.z_q32)
        } else {
            one.x_q32.cmp(&two.x_q32)
        }
    }

    /// Stable insertion sort under [`Self::group_order`] (which is a tolerant
    /// non-transitive comparator): inserts each unit after the last placed
    /// unit that does not compare greater than it.
    fn sort_group(&self, units: &[u64]) -> Vec<u64> {
        let mut sorted: Vec<u64> = Vec::with_capacity(units.len());
        for &unit in units {
            let at = sorted
                .iter()
                .rposition(|&placed| self.group_order(placed, unit) != Ordering::Greater)
                .map_or(0, |index| index + 1);
            sorted.insert(at, unit);
        }
        sorted
    }

    /// Chains `target` onto `source` by whichever pair of endpoints is closest,
    /// preserving earlier endpoints when later distances are not strictly
    /// smaller beyond the Q32.32 tolerance.
    fn link_units(&self, source: &mut Vec<u64>, mut target: Vec<u64>) {
        let (Some(&source_first), Some(&target_first)) = (source.first(), target.first()) else {
            source.extend(target);
            return;
        };
        let source_last = *source.last().expect("a list with a first has a last");
        let target_last = *target.last().expect("a list with a first has a last");
        let a = self.distance_2d(source_first, target_first);
        let b = self.distance_2d(source_first, target_last);
        let c = self.distance_2d(source_last, target_first);
        let d = self.distance_2d(source_last, target_last);
        let nearest = [b, c, d].into_iter().fold(a, |nearest, distance| {
            if fpoint_less_than(distance, nearest) {
                distance
            } else {
                nearest
            }
        });
        if approximately(nearest, c) {
            source.extend(target);
        } else if approximately(nearest, b) {
            source.splice(0..0, target);
        } else if approximately(nearest, d) {
            target.reverse();
            source.extend(target);
        } else {
            if approximately(nearest, a) {
                source.reverse();
            }
            source.extend(target);
        }
    }

    /// Stores the unit's grouping link distance and registers it for grouping.
    /// Re-enabling a previously disabled unit does not overwrite this distance.
    pub(in crate::fight) fn activate_group_unit(&mut self, unit: u64) {
        if let Some(source) = self.actors[&unit].placement.effects.mech_group {
            self.mech_groups.distances.insert(unit, source.distance_q32);
            self.add_group_unit(unit);
        }
    }

    /// Clears the unit's stored grouping distance and unregisters it on death
    /// (even if already unregistered while disabled).
    pub(in crate::fight) fn deactivate_group_unit(&mut self, unit: u64) {
        self.mech_groups.distances.remove(&unit);
        self.remove_group_unit(unit);
    }

    /// Registers `unit` with its team's grouping pool and refreshes groups.
    /// Relies on the distance previously stored by `activate_group_unit`.
    pub(in crate::fight) fn add_group_unit(&mut self, unit: u64) {
        let actor = &self.actors[&unit];
        let Some(source) = actor.placement.effects.mech_group else {
            return;
        };
        let (team, kind) = (actor.placement.team, actor.rules.unit_type_id);
        self.mech_groups.sources.insert(unit, source);
        self.mech_groups
            .teams
            .entry(team)
            .or_default()
            .grouped
            .entry(kind)
            .or_default()
            .push(unit);
        self.refresh_groups(team);
    }

    /// Unregisters `unit` from its team's groups without clearing its stored distance.
    pub(in crate::fight) fn remove_group_unit(&mut self, unit: u64) {
        if self.mech_groups.sources.remove(&unit).is_none() {
            return;
        }
        self.leave_side_groups(self.actors[&unit].placement.team, unit);
    }

    /// Toggles group membership when technologies are disabled or re-enabled.
    /// Disabling removes the unit from its group (and withdraws any group
    /// damage overlay) while preserving its stored link distance; re-enabling
    /// re-registers it.
    pub(in crate::fight) fn switch_group_unit(&mut self, unit: u64, on: bool) {
        if on {
            let actor = &self.actors[&unit];
            if !actor.travelling && !self.mech_groups.sources.contains_key(&unit) {
                self.add_group_unit(unit);
            }
        } else {
            self.remove_group_unit(unit);
        }
    }

    /// Moves a registered unit's grouping membership from `old_team` to its
    /// current team, keeping its stored link distance and refreshing both sides.
    pub(in crate::fight) fn change_group_side(&mut self, unit: u64, old_team: u32) {
        if !self.mech_groups.sources.contains_key(&unit) {
            return;
        }
        self.leave_side_groups(old_team, unit);
        let actor = &self.actors[&unit];
        let (team, kind) = (actor.placement.team, actor.rules.unit_type_id);
        self.mech_groups
            .teams
            .entry(team)
            .or_default()
            .grouped
            .entry(kind)
            .or_default()
            .push(unit);
        self.refresh_groups(team);
    }

    /// Removes `unit` from its group and type pool on `team`, then refreshes `team`.
    fn leave_side_groups(&mut self, team: u32, unit: u64) {
        let kind = self.actors[&unit].rules.unit_type_id;
        if let Some(group) = self.mech_groups.member_of.get(&unit).copied() {
            self.group_remove(group, unit);
            if self.mech_groups.groups[&group].is_empty() {
                self.destroy_group(team, group);
            }
        }
        if let Some(units) = self
            .mech_groups
            .teams
            .get_mut(&team)
            .and_then(|side| side.grouped.get_mut(&kind))
            && let Some(index) = units.iter().position(|&held| held == unit)
        {
            units.remove(index);
        }
        self.refresh_groups(team);
    }

    /// Initializes grouping at battle start for all non-travelling units:
    /// forms one initial group per `(team, unit_type_id)` and refreshes them.
    pub(in crate::fight) fn start_groups(&mut self) {
        let held = self
            .actors
            .iter()
            .filter(|(_, actor)| !actor.travelling && actor.placement.effects.mech_group.is_some())
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for unit in held {
            self.activate_group_unit(unit);
        }
        for team in self.mech_groups.teams.keys().copied().collect::<Vec<_>>() {
            for group in self.mech_groups.teams[&team]
                .order
                .clone()
                .into_iter()
                .rev()
            {
                self.destroy_group(team, group);
            }
            self.sort_grouped(team);
            let side = self.mech_groups.teams.get_mut(&team).expect("a side held");
            side.grouped.retain(|_, units| !units.is_empty());
            for units in side.grouped.values().cloned().collect::<Vec<_>>() {
                self.create_group(team, units);
            }
            self.refresh_groups(team);
        }
    }

    /// Steps group connectivity updates for all teams (after battlefield
    /// shields and before terrain updates).
    pub(in crate::fight) fn step_groups(&mut self) {
        for team in self.mech_groups.teams.keys().copied().collect::<Vec<_>>() {
            self.update_groups(team);
        }
    }

    /// Sorts every unit-type pool on `team` by spatial order.
    fn sort_grouped(&mut self, team: u32) {
        let lists = self.mech_groups.teams[&team].grouped.clone();
        for (kind, units) in lists {
            let sorted = self.sort_group(&units);
            self.mech_groups
                .teams
                .get_mut(&team)
                .expect("a side held")
                .grouped
                .insert(kind, sorted);
        }
    }

    /// Reorders non-empty groups, drops empty ones, sorts groups by their
    /// first member, and runs connectivity updates for `team`.
    fn refresh_groups(&mut self, team: u32) {
        self.sort_grouped(team);
        for group in self.mech_groups.teams[&team].order.clone() {
            if self.mech_groups.groups[&group].is_empty() {
                self.destroy_group(team, group);
            } else {
                self.reorder_group(group);
            }
        }
        let order = self.mech_groups.teams[&team].order.clone();
        let firsts = order
            .iter()
            .map(|group| self.mech_groups.groups[group][0])
            .collect::<Vec<_>>();
        let sorted = self.sort_group(&firsts);
        let order = sorted
            .into_iter()
            .map(|first| {
                order
                    .iter()
                    .copied()
                    .find(|group| self.mech_groups.groups[group][0] == first)
                    .expect("each first is a group's")
            })
            .collect();
        self.mech_groups
            .teams
            .get_mut(&team)
            .expect("a side held")
            .order = order;
        self.update_groups(team);
    }

    /// Iterates every registered unit on `team` by unit type and refreshes
    /// its group splits, merges, and ungrouped acquisitions.
    fn update_groups(&mut self, team: u32) {
        let kinds = self.mech_groups.teams[&team]
            .grouped
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for kind in kinds {
            let mut index = 0;
            while let Some(&unit) = self.mech_groups.teams[&team]
                .grouped
                .get(&kind)
                .and_then(|units| units.get(index))
            {
                self.update_group_info(team, kind, unit);
                index += 1;
            }
        }
    }

    /// Returns the unit's stored grouping link distance (retained while disabled).
    fn held_distance(&self, unit: u64) -> i64 {
        self.mech_groups.distances.get(&unit).copied().unwrap_or(0)
    }

    /// Collects living units of `(team, kind)` with a nonzero link distance up
    /// to the first dead unit, updating `share_distance_q32` for each accepted unit.
    fn available_group_units(&mut self, team: u32, kind: u32) -> Vec<u64> {
        let mut available = Vec::new();
        for unit in self.mech_groups.teams[&team].grouped[&kind].clone() {
            let distance = self.held_distance(unit);
            if approximately(distance, 0) {
                continue;
            }
            if !self.actors[&unit].alive() {
                break;
            }
            self.mech_groups.share_distance_q32 = distance;
            available.push(unit);
        }
        available
    }

    /// Splits, merges, and expands groups around `source`.
    fn update_group_info(&mut self, team: u32, kind: u32, source: u64) {
        // Skip units with effectively zero link distance.
        if approximately(self.held_distance(source), 0) {
            return;
        }
        let available = self.available_group_units(team, kind);
        if let Some(group) = self.mech_groups.member_of.get(&source).copied() {
            self.split_group(team, group);
        }
        let own = self.mech_groups.member_of.get(&source).copied();
        let linked = self.mech_groups.teams[&team]
            .order
            .iter()
            .copied()
            .filter(|&group| Some(group) != own && self.connects(source, group))
            .collect::<Vec<_>>();
        let near = available
            .into_iter()
            .filter(|&unit| {
                unit != source
                    && !self.mech_groups.member_of.contains_key(&unit)
                    && self.within_share(unit, source)
            })
            .collect::<Vec<_>>();
        if linked.is_empty() && near.is_empty() {
            return;
        }
        if own.is_none()
            && let Some(&first) = linked.first()
        {
            self.group_add(first, source);
        }
        for group in linked {
            let own = self.mech_groups.member_of[&source];
            if own != group {
                self.group_link(own, group);
                self.destroy_group(team, group);
            }
        }
        for unit in near {
            match self.mech_groups.member_of.get(&source).copied() {
                None => self.create_group(team, vec![source, unit]),
                Some(own) => self.group_add(own, unit),
            }
        }
    }

    /// Returns whether `group` has the same unit type as `unit` and contains
    /// at least one member within `share_distance_q32` of `unit`.
    fn connects(&self, unit: u64, group: u64) -> bool {
        let members = &self.mech_groups.groups[&group];
        let Some(&first) = members.first() else {
            return false;
        };
        self.actors[&first].rules.unit_type_id == self.actors[&unit].rules.unit_type_id
            && members
                .iter()
                .any(|&member| self.within_share(unit, member))
    }

    /// Partitions `group` into connected components within `share_distance_q32`.
    /// Singleton units leave the group; the original group keeps the first
    /// component and any remaining components become new groups.
    fn split_group(&mut self, team: u32, group: u64) {
        let mut parts: Vec<Vec<u64>> = Vec::new();
        for unit in self.mech_groups.groups[&group].clone() {
            // Attach to the first reachable partial chain at its nearer end,
            // or start a new partial chain.
            let joined = parts
                .iter()
                .position(|part| part.iter().any(|&member| self.within_share(member, unit)));
            match joined {
                Some(index) => {
                    let part = &parts[index];
                    let (first, last) = (part[0], part[part.len() - 1]);
                    if part.len() < 2
                        || math::fpoint_less_or_equal(
                            self.distance_2d(unit, last),
                            self.distance_2d(unit, first),
                        )
                    {
                        parts[index].push(unit);
                    } else {
                        parts[index].insert(0, unit);
                    }
                }
                None => parts.push(vec![unit]),
            }
        }
        // Single-pass merge of reachable partial chains.
        for one in 0..parts.len() {
            if parts[one].is_empty() {
                continue;
            }
            for two in 0..parts.len() {
                if one == two || parts[two].is_empty() {
                    continue;
                }
                let reaches = parts[one]
                    .iter()
                    .any(|&a| parts[two].iter().any(|&b| self.within_share(a, b)));
                if reaches {
                    let taken = std::mem::take(&mut parts[two]);
                    let mut joined = std::mem::take(&mut parts[one]);
                    self.link_units(&mut joined, taken);
                    parts[one] = joined;
                }
            }
        }
        parts.retain(|part| !part.is_empty());
        for index in (0..parts.len()).rev() {
            if parts[index].len() == 1 {
                if !self.mech_groups.groups[&group].is_empty() {
                    self.group_remove(group, parts[index][0]);
                }
                parts.remove(index);
            }
        }
        if parts.is_empty() {
            self.destroy_group(team, group);
        } else if parts.len() >= 2 {
            let mut parts = parts.into_iter();
            let first = parts.next().expect("two parts");
            self.group_set(group, first);
            for part in parts {
                self.create_group(team, part);
            }
        }
    }

    /// Creates a new group appended to `team`'s group order and assigns `members`.
    fn create_group(&mut self, team: u32, members: Vec<u64>) {
        let group = self.mech_groups.next_group;
        self.mech_groups.next_group += 1;
        self.mech_groups
            .teams
            .get_mut(&team)
            .expect("a side held")
            .order
            .push(group);
        self.mech_groups.groups.insert(group, Vec::new());
        self.group_set(group, members);
    }

    /// Removes `group` from `team`'s group order without modifying member links.
    fn destroy_group(&mut self, team: u32, group: u64) {
        if let Some(side) = self.mech_groups.teams.get_mut(&team) {
            side.order.retain(|&held| held != group);
        }
    }

    /// Replaces `group`'s member list and refreshes group overlays.
    fn group_set(&mut self, group: u64, members: Vec<u64>) {
        self.mech_groups.groups.insert(group, members.clone());
        for unit in members {
            self.set_group(unit, Some(group));
        }
        self.refresh_group_data(group);
    }

    /// Inserts `unit` at whichever end of `group` is closer.
    fn group_add(&mut self, group: u64, unit: u64) {
        let members = &self.mech_groups.groups[&group];
        let (first, last) = (members[0], members[members.len() - 1]);
        let to_first = self.distance_2d(unit, first);
        let to_last = self.distance_2d(unit, last);
        let members = self
            .mech_groups
            .groups
            .get_mut(&group)
            .expect("a group held");
        if fpoint_less_than(to_first, to_last) {
            members.insert(0, unit);
        } else {
            members.push(unit);
        }
        self.set_group(unit, Some(group));
        self.refresh_group_data(group);
    }

    /// Removes `unit` from `group`, re-chains the prefix and suffix by their
    /// nearest endpoints, and dissolves the group if fewer than two members remain.
    fn group_remove(&mut self, group: u64, unit: u64) {
        self.set_group(unit, None);
        let mut members = std::mem::take(
            self.mech_groups
                .groups
                .get_mut(&group)
                .expect("a group held"),
        );
        if let Some(index) = members.iter().position(|&member| member == unit) {
            let tail = members.split_off(index + 1);
            members.truncate(index);
            self.link_units(&mut members, tail);
        }
        // Dissolve groups with fewer than two remaining members.
        let cleared = if members.len() < 2 {
            std::mem::take(&mut members)
        } else {
            Vec::new()
        };
        self.mech_groups.groups.insert(group, members);
        for member in cleared {
            self.set_group(member, None);
        }
        self.refresh_group_data(group);
    }

    /// Appends all members of `other` onto `group` by nearest endpoints.
    fn group_link(&mut self, group: u64, other: u64) {
        let taken = std::mem::take(
            self.mech_groups
                .groups
                .get_mut(&other)
                .expect("a group held"),
        );
        for &unit in &taken {
            self.set_group(unit, Some(group));
        }
        let mut members = std::mem::take(
            self.mech_groups
                .groups
                .get_mut(&group)
                .expect("a group held"),
        );
        self.link_units(&mut members, taken);
        self.mech_groups.groups.insert(group, members);
        self.refresh_group_data(group);
    }

    /// Reorders `group`'s members spatially, grouping by formation (converted
    /// units form singleton squads) and chaining each squad by nearest endpoints.
    fn reorder_group(&mut self, group: u64) {
        let sorted = self.sort_group(&self.mech_groups.groups[&group]);
        let mut squads: Vec<(Option<u64>, u64, Vec<u64>)> = Vec::new();
        for unit in sorted {
            let actor = &self.actors[&unit];
            let key = (actor.placement.team == actor.original_team)
                .then_some(actor.placement.formation_id);
            match squads
                .iter_mut()
                .find(|(squad, alone, _)| *squad == key && (key.is_some() || *alone == unit))
            {
                Some((_, _, members)) => members.push(unit),
                None => squads.push((key, unit, vec![unit])),
            }
        }
        let mut members = Vec::new();
        for (_, _, squad) in squads {
            self.link_units(&mut members, squad);
        }
        self.mech_groups.groups.insert(group, members);
        self.refresh_group_data(group);
    }

    /// Returns the grouping modifier configuration shared by `group`'s members.
    fn group_source(&self, group: u64) -> Option<MechGroup> {
        self.mech_groups.groups[&group]
            .iter()
            .find_map(|unit| self.mech_groups.sources.get(unit).copied())
    }

    /// Updates `unit`'s group membership, withdrawing any prior group's damage
    /// overlay first.
    fn set_group(&mut self, unit: u64, group: Option<u64>) {
        if self.mech_groups.member_of.contains_key(&unit) {
            self.remove_group_data(unit);
        }
        match group {
            Some(group) => self.mech_groups.member_of.insert(unit, group),
            None => self.mech_groups.member_of.remove(&unit),
        };
    }

    /// For `DamageChange` groups, writes `damage_rate_q32 * (min(len, max_count) - 1)`
    /// (Q32.32) onto every member's main-skill attack damage overlay.
    fn refresh_group_data(&mut self, group: u64) {
        let Some(source) = self.group_source(group) else {
            return;
        };
        if source.purpose != GroupPurpose::DamageChange {
            return;
        }
        let members = self.mech_groups.groups[&group].clone();
        let mut count = i64::try_from(members.len()).expect("a group is small");
        if source.max_count > 0 {
            count = count.min(i64::from(source.max_count));
        }
        let rate = math::q32_mul(source.damage_rate_q32, (count - 1) << 32);
        for unit in members {
            let actor = self
                .actors
                .get_mut(&unit)
                .expect("actor identity is stable");
            let skill = actor.stats.overlays.channel(Channel::Skill);
            skill.withdraw(SOURCE);
            skill.write(Entry {
                index: Index::AttackDamage,
                source: SOURCE.into(),
                correction: super::tower::rate(rate),
            });
            actor
                .stats
                .refresh(&actor.rules)
                .expect("a rate on damage resolves");
        }
    }

    /// Withdraws any `DamageChange` group overlay from `unit`'s main skill.
    fn remove_group_data(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        let skill = actor.stats.overlays.channel(Channel::Skill);
        if skill.take(SOURCE).is_empty() {
            return;
        }
        actor
            .stats
            .refresh(&actor.rules)
            .expect("the numbers resolved before the rate was written");
    }

    /// Returns the ordered member list (including dead members) if `unit`
    /// belongs to a non-empty `DamageShare` group.
    pub(in crate::fight) fn sharing_group(&self, unit: u64) -> Option<Vec<u64>> {
        let group = *self.mech_groups.member_of.get(&unit)?;
        if self.group_source(group)?.purpose != GroupPurpose::DamageShare {
            return None;
        }
        Some(self.mech_groups.groups[&group].clone()).filter(|members| !members.is_empty())
    }
}
