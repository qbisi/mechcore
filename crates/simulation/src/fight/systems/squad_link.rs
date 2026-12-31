//! Generic proximity squad-link side-table (`SquadLinkSystem`).
//!
//! Declaratively executes [`BoundSquadLink`] effects for same-team units of the
//! same unit type sharing a link source within edge-to-edge proximity:
//! - [`CompiledSquadLinkMode::ShareDamage`]: divides incoming hits evenly across
//!   linked living group members in deterministic chain order.
//! - [`CompiledSquadLinkMode::ScaleDamage`]: grants an additive skill-channel
//!   attack-damage rate scaled by linked partner count (capped by
//!   `max_group_size - 1`).
//!
//! Zero per-unit fields are added to [`Actor`]; all state lives in this
//! side-table.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};

use crate::{
    Result,
    data::{Channel, Correction, Entry, Index},
    modifier::{BoundSquadLink, CompiledSquadLinkMode, RuleSourceKind, SquadLinkKey},
};

use super::{
    ActorMap, Simulation,
    math::{fpoint_equal, fpoint_less_or_equal, fpoint_less_than},
    search::target_edge_distance_q32,
};

/// Overlay source tag written into `Channel::Skill` by `ScaleDamage` squad links.
pub(in crate::fight) const SQUAD_LINK_SOURCE: &str = "SquadLink";

/// Q32.32 approximate-equality tolerance (~1e-5 in fixed-point raw units).
const APPROXIMATELY: i64 = 0xA7C5;

const fn approximately(left: i64, right: i64) -> bool {
    const SENTINEL: i64 = i64::MIN + 1;
    left != SENTINEL && right != SENTINEL && left.abs_diff(right) <= APPROXIMATELY as u64
}

/// Pool key scoping proximity links within a team to one unit type and link declaration.
type PoolKey = (u32, SquadLinkKey);

/// One active linked proximity group of same-team, same-type units.
#[derive(Debug, Clone)]
struct LinkGroup {
    team: u32,
    unit_type_id: u32,
    link_key: SquadLinkKey,
    mode: CompiledSquadLinkMode,
    max_group_size: Option<usize>,
    members: Vec<u64>,
}

/// Per-team pool and group ordering state.
#[derive(Debug, Default)]
struct TeamLinkState {
    /// Participating units keyed by `(unit_type_id, link_key)` in spatial order.
    pools: BTreeMap<PoolKey, Vec<u64>>,
    /// Active group IDs on this team in deterministic group order.
    order: Vec<u64>,
}

/// Side-table managing proximity squad-link memberships and dynamic overlays.
#[derive(Debug, Default)]
pub(in crate::fight) struct SquadLinkSystem {
    /// Registered squad-link declarations per unit.
    links_by_unit: BTreeMap<u64, Vec<BoundSquadLink>>,
    /// Distinct link definitions keyed by declaration identity `(source_kind, source_id, decl_index)`.
    definitions: BTreeMap<SquadLinkKey, BoundSquadLink>,
    /// Stored active link distance per `(unit_id, link_key)` (0 when dead/inactive).
    unit_distances: BTreeMap<(u64, SquadLinkKey), i64>,
    /// Per-team pools and ordered active group lists.
    teams: BTreeMap<u32, TeamLinkState>,
    /// Active groups keyed by monotonic group ID.
    groups: BTreeMap<u64, LinkGroup>,
    /// Fast membership lookup `(unit_id, link_key) -> group_id`.
    unit_group: BTreeMap<(u64, SquadLinkKey), u64>,
    /// Fast damage-sharing lookup `unit_id -> group_id` for `ShareDamage` groups.
    share_group_of_unit: BTreeMap<u64, u64>,
    /// Last applied `ScaleDamage` bonus rate per unit to avoid redundant refreshes.
    applied_scale_rate: BTreeMap<u64, i64>,
    next_group_id: u64,
}

impl SquadLinkSystem {
    /// Initializes the squad-link side-table from compiled per-formation links.
    pub(in crate::fight) fn enter(
        actors: &ActorMap,
        formation_links: &BTreeMap<(u32, i32), Vec<BoundSquadLink>>,
    ) -> Self {
        let mut system = Self::default();
        if formation_links.is_empty() {
            return system;
        }
        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            if let Some(links) = formation_links.get(&key)
                && !links.is_empty()
            {
                for &link in links {
                    system.definitions.entry(link.key()).or_insert(link);
                }
                system.links_by_unit.insert(unit_id, links.clone());
            }
        }
        system
    }

    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.links_by_unit.is_empty()
    }

    /// Returns the ordered member list of the unit's active `ShareDamage`
    /// group when it contains more than one member.
    pub(in crate::fight) fn shared_damage_members(&self, unit_id: u64) -> Option<Vec<u64>> {
        if self.share_group_of_unit.is_empty() {
            return None;
        }
        let &group_id = self.share_group_of_unit.get(&unit_id)?;
        let group = self.groups.get(&group_id)?;
        (group.members.len() > 1).then(|| group.members.clone())
    }

    fn alloc_group_id(&mut self) -> u64 {
        self.next_group_id += 1;
        self.next_group_id
    }
}

fn link_enabled(link: &BoundSquadLink, tech_disabled: bool) -> bool {
    match link.source_kind {
        RuleSourceKind::Equipment | RuleSourceKind::Specialist => true,
        RuleSourceKind::Technology | RuleSourceKind::Variant => link.emp_immune || !tech_disabled,
    }
}

/// Stable insertion sort for non-transitive tolerant spatial comparators:
/// inserts each element immediately after the last placed element that does not
/// compare strictly greater than it.
fn stable_insertion_sort<T>(items: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
    for i in 1..items.len() {
        let mut j = i;
        while j > 0 && cmp(&items[j - 1], &items[j]) == Ordering::Greater {
            items.swap(j - 1, j);
            j -= 1;
        }
    }
}

impl Simulation {
    /// Tolerant spatial order comparator (`z_q32` when `|a.z - b.z| > 43`, else
    /// exact `x_q32`).
    fn squad_link_group_order_cmp(&self, a: u64, b: u64) -> Ordering {
        let ua = &self.actors[&a];
        let ub = &self.actors[&b];
        if ua.z_q32.abs_diff(ub.z_q32) > 43 {
            ua.z_q32.cmp(&ub.z_q32)
        } else {
            ua.x_q32.cmp(&ub.x_q32)
        }
    }

    /// Edge-to-edge 2D Q32.32 distance clamped `>= 0` (subtracting both units'
    /// collision radii).
    fn squad_link_distance(&self, a: u64, b: u64) -> i64 {
        let ua = &self.actors[&a];
        let ub = &self.actors[&b];
        target_edge_distance_q32(
            ua.x_q32,
            ua.z_q32,
            ua.rules.collision_radius(),
            ub.x_q32,
            ub.z_q32,
            ub.rules.collision_radius(),
        )
    }

    /// Returns a unit's currently active stored link distance (`0` when dead,
    /// travelling, not registered, or EMP-disabled).
    fn active_link_distance(&self, unit_id: u64, link_key: SquadLinkKey) -> i64 {
        let Some(&stored) = self.squad_links.unit_distances.get(&(unit_id, link_key)) else {
            return 0;
        };
        if fpoint_equal(stored, 0) {
            return 0;
        }
        if let Some(def) = self.squad_links.definitions.get(&link_key)
            && !link_enabled(def, self.is_tech_disabled(unit_id))
        {
            return 0;
        }
        stored
    }

    /// Endpoint chaining joining `source` and `target` at their nearest
    /// endpoint pair `(s0, s1)` x `(t0, t1)`.
    fn link_units(&self, mut source: Vec<u64>, mut target: Vec<u64>) -> Vec<u64> {
        if source.is_empty() {
            return target;
        }
        if target.is_empty() {
            return source;
        }
        let s0 = source[0];
        let s1 = *source.last().expect("non-empty source");
        let t0 = target[0];
        let t1 = *target.last().expect("non-empty target");
        let a = self.squad_link_distance(s0, t0);
        let b = self.squad_link_distance(s0, t1);
        let c = self.squad_link_distance(s1, t0);
        let d = self.squad_link_distance(s1, t1);
        let mut nearest = a;
        if fpoint_less_than(b, nearest) {
            nearest = b;
        }
        if fpoint_less_than(c, nearest) {
            nearest = c;
        }
        if fpoint_less_than(d, nearest) {
            nearest = d;
        }
        if approximately(nearest, c) {
            source.extend(target);
            source
        } else if approximately(nearest, b) {
            target.extend(source);
            target
        } else if approximately(nearest, d) {
            target.reverse();
            source.extend(target);
            source
        } else {
            if approximately(nearest, a) {
                source.reverse();
            }
            source.extend(target);
            source
        }
    }

    /// Inserts `unit` at the closer endpoint of `members` (`dist(unit, first) <
    /// dist(unit, last)` prepends, otherwise appends).
    fn insert_unit_at_closer_end(&self, members: &mut Vec<u64>, unit: u64) {
        if members.len() < 2 {
            members.push(unit);
            return;
        }
        let first = members[0];
        let last = *members.last().expect("members len >= 2");
        if fpoint_less_than(
            self.squad_link_distance(unit, first),
            self.squad_link_distance(unit, last),
        ) {
            members.insert(0, unit);
        } else {
            members.push(unit);
        }
    }

    /// Registers a new group on `team`, appending its ID to `team.order` and
    /// updating membership indices.
    fn create_link_group(
        &mut self,
        team: u32,
        unit_type_id: u32,
        def: BoundSquadLink,
        members: Vec<u64>,
    ) -> u64 {
        let gid = self.squad_links.alloc_group_id();
        let link_key = def.key();
        for &uid in &members {
            self.squad_links.unit_group.insert((uid, link_key), gid);
            if matches!(def.mode, CompiledSquadLinkMode::ShareDamage) {
                self.squad_links.share_group_of_unit.insert(uid, gid);
            }
        }
        self.squad_links.groups.insert(
            gid,
            LinkGroup {
                team,
                unit_type_id,
                link_key,
                mode: def.mode,
                max_group_size: def.max_group_size,
                members,
            },
        );
        self.squad_links
            .teams
            .entry(team)
            .or_default()
            .order
            .push(gid);
        gid
    }

    /// Removes group `gid` from `groups`, `team.order`, and all membership
    /// lookup maps.
    fn dissolve_link_group(&mut self, gid: u64) {
        let Some(group) = self.squad_links.groups.remove(&gid) else {
            return;
        };
        for &uid in &group.members {
            if self.squad_links.unit_group.get(&(uid, group.link_key)) == Some(&gid) {
                self.squad_links.unit_group.remove(&(uid, group.link_key));
            }
            if matches!(group.mode, CompiledSquadLinkMode::ShareDamage)
                && self.squad_links.share_group_of_unit.get(&uid) == Some(&gid)
            {
                self.squad_links.share_group_of_unit.remove(&uid);
            }
        }
        if let Some(team_state) = self.squad_links.teams.get_mut(&group.team) {
            team_state.order.retain(|&id| id != gid);
        }
    }

    /// Battle-start initialization: registers non-travelling linked units into
    /// per-`(team, unit_type, link_key)` pools, creates one initial group per
    /// non-empty pool, runs `refresh_groups(team)`, and syncs `ScaleDamage`
    /// overlays before `S(0)`.
    pub(in crate::fight) fn start_squad_links(&mut self) -> Result<()> {
        if self.squad_links.is_empty() {
            return Ok(());
        }
        let unit_order = self.units_in_update_order();
        for unit_id in unit_order {
            if self.is_travelling(unit_id) || !self.actors[&unit_id].alive() {
                continue;
            }
            let Some(links) = self.squad_links.links_by_unit.get(&unit_id).cloned() else {
                continue;
            };
            let actor = &self.actors[&unit_id];
            let team = actor.placement.team;
            let unit_type_id = actor.rules.unit_type_id;
            for link in links {
                let link_key = link.key();
                self.squad_links
                    .unit_distances
                    .insert((unit_id, link_key), link.link_distance_q32);
                self.squad_links
                    .teams
                    .entry(team)
                    .or_default()
                    .pools
                    .entry((unit_type_id, link_key))
                    .or_default()
                    .push(unit_id);
            }
        }

        let teams: Vec<u32> = self.squad_links.teams.keys().copied().collect();
        for team in teams {
            let pool_keys: Vec<PoolKey> = self.squad_links.teams[&team]
                .pools
                .keys()
                .copied()
                .collect();
            for (unit_type_id, link_key) in pool_keys {
                let mut pool = self
                    .squad_links
                    .teams
                    .get_mut(&team)
                    .expect("team exists")
                    .pools
                    .get_mut(&(unit_type_id, link_key))
                    .expect("pool exists")
                    .clone();
                stable_insertion_sort(&mut pool, |&a, &b| self.squad_link_group_order_cmp(a, b));
                self.squad_links
                    .teams
                    .get_mut(&team)
                    .expect("team exists")
                    .pools
                    .insert((unit_type_id, link_key), pool.clone());
                if !pool.is_empty() {
                    let def = self.squad_links.definitions[&link_key];
                    self.create_link_group(team, unit_type_id, def, pool);
                }
            }
            self.refresh_squad_link_groups(team);
        }

        self.sync_scale_damage_overlays()
    }

    /// Re-sorts team pools, reorders every active group by squad chaining,
    /// sorts the team's group list by each group's first member, and runs
    /// `update_groups(team)`.
    fn refresh_squad_link_groups(&mut self, team: u32) {
        let Some(pool_keys) = self
            .squad_links
            .teams
            .get(&team)
            .map(|state| state.pools.keys().copied().collect::<Vec<_>>())
        else {
            return;
        };
        for key in pool_keys {
            let mut pool = self.squad_links.teams[&team].pools[&key].clone();
            stable_insertion_sort(&mut pool, |&a, &b| self.squad_link_group_order_cmp(a, b));
            self.squad_links
                .teams
                .get_mut(&team)
                .expect("team exists")
                .pools
                .insert(key, pool);
        }

        let order = self.squad_links.teams[&team].order.clone();
        for gid in order {
            let Some(members) = self.squad_links.groups.get(&gid).map(|g| g.members.clone()) else {
                continue;
            };
            if members.is_empty() {
                self.dissolve_link_group(gid);
                continue;
            }
            let reordered = self.reorder_squad_link_group(team, members);
            if let Some(group) = self.squad_links.groups.get_mut(&gid) {
                group.members = reordered;
            }
        }

        let mut group_order = self.squad_links.teams[&team].order.clone();
        group_order.retain(|gid| {
            self.squad_links
                .groups
                .get(gid)
                .is_some_and(|g| !g.members.is_empty())
        });
        stable_insertion_sort(&mut group_order, |&ga, &gb| {
            let first_a = self.squad_links.groups[&ga].members[0];
            let first_b = self.squad_links.groups[&gb].members[0];
            self.squad_link_group_order_cmp(first_a, first_b)
        });
        self.squad_links
            .teams
            .get_mut(&team)
            .expect("team exists")
            .order = group_order;

        self.update_team_squad_links(team);
    }

    /// Sorts `members` by spatial `group_order`, partitions into squads by
    /// `(original_team == team ? Some(formation_id) : None)` preserving first
    /// appearance order, and chains squads sequentially via `link_units`.
    fn reorder_squad_link_group(&self, team: u32, mut members: Vec<u64>) -> Vec<u64> {
        stable_insertion_sort(&mut members, |&a, &b| self.squad_link_group_order_cmp(a, b));
        let mut squads: Vec<(Option<u64>, Vec<u64>)> = Vec::new();
        for uid in members {
            let actor = &self.actors[&uid];
            let squad_key = (actor.original_team == team).then_some(actor.original_formation);
            if let Some(key) = squad_key {
                if let Some((_, list)) = squads
                    .iter_mut()
                    .find(|(existing, _)| *existing == Some(key))
                {
                    list.push(uid);
                } else {
                    squads.push((Some(key), vec![uid]));
                }
            } else {
                squads.push((None, vec![uid]));
            }
        }
        let mut iter = squads.into_iter().map(|(_, list)| list);
        let Some(mut acc) = iter.next() else {
            return Vec::new();
        };
        for next in iter {
            acc = self.link_units(acc, next);
        }
        acc
    }

    /// Per-tick squad-link update across all teams (called pre-core after
    /// conversions/shields and before terrains), followed by `ScaleDamage`
    /// overlay synchronization.
    pub(in crate::fight) fn update_squad_links(&mut self) -> Result<()> {
        if self.squad_links.is_empty() {
            return Ok(());
        }
        let teams: Vec<u32> = self.squad_links.teams.keys().copied().collect();
        for team in teams {
            self.update_team_squad_links(team);
        }
        self.sync_scale_damage_overlays()
    }

    /// Splits separated groups and merges newly adjacent groups/units on `team`.
    fn update_team_squad_links(&mut self, team: u32) {
        let Some(pool_keys) = self
            .squad_links
            .teams
            .get(&team)
            .map(|state| state.pools.keys().copied().collect::<Vec<_>>())
        else {
            return;
        };

        for (unit_type_id, link_key) in pool_keys {
            let def = self.squad_links.definitions[&link_key];
            let pool = self.squad_links.teams[&team].pools[&(unit_type_id, link_key)].clone();

            for &source in &pool {
                let source_dist = self.active_link_distance(source, link_key);
                if fpoint_equal(source_dist, 0) {
                    continue;
                }

                // Collect `available`: walk pool in order, skipping distance ~= 0,
                // stopping at the first dead unit; each accepted unit updates the
                // active threshold `share_distance`.
                let mut available = Vec::new();
                let mut share_distance = 0_i64;
                for &candidate in &pool {
                    let d = self.active_link_distance(candidate, link_key);
                    if fpoint_equal(d, 0) {
                        continue;
                    }
                    if !self.actors[&candidate].alive() {
                        break;
                    }
                    share_distance = d;
                    available.push(candidate);
                }
                if fpoint_equal(share_distance, 0) {
                    continue;
                }

                if let Some(&gid) = self.squad_links.unit_group.get(&(source, link_key)) {
                    self.split_squad_link_group(team, unit_type_id, def, gid, share_distance);
                }

                self.merge_squad_link_neighbors(
                    team,
                    unit_type_id,
                    def,
                    source,
                    share_distance,
                    &available,
                );
            }
        }
    }

    fn merge_squad_link_neighbors(
        &mut self,
        team: u32,
        unit_type_id: u32,
        def: BoundSquadLink,
        source: u64,
        share_distance: i64,
        available: &[u64],
    ) {
        let link_key = def.key();
        let current_gid = self
            .squad_links
            .unit_group
            .get(&(source, link_key))
            .copied();

        let linked: Vec<u64> = self.squad_links.teams[&team]
            .order
            .iter()
            .copied()
            .filter(|&gid| {
                Some(gid) != current_gid
                    && self.squad_links.groups.get(&gid).is_some_and(|group| {
                        group.unit_type_id == unit_type_id
                            && group.link_key == link_key
                            && group.members.iter().any(|&member| {
                                fpoint_less_or_equal(
                                    self.squad_link_distance(source, member),
                                    share_distance,
                                )
                            })
                    })
            })
            .collect();

        let near: Vec<u64> = available
            .iter()
            .copied()
            .filter(|&candidate| {
                candidate != source
                    && !self
                        .squad_links
                        .unit_group
                        .contains_key(&(candidate, link_key))
                    && fpoint_less_or_equal(
                        self.squad_link_distance(source, candidate),
                        share_distance,
                    )
            })
            .collect();

        let mut src_gid = current_gid;
        let mut linked_iter = linked.into_iter();
        if src_gid.is_none()
            && let Some(first_gid) = linked_iter.next()
        {
            self.attach_unit_to_group(first_gid, def, source);
            src_gid = Some(first_gid);
        }

        if let Some(target_gid) = src_gid {
            for other_gid in linked_iter {
                if other_gid == target_gid {
                    continue;
                }
                let Some(other_members) = self
                    .squad_links
                    .groups
                    .get(&other_gid)
                    .map(|g| g.members.clone())
                else {
                    continue;
                };
                self.dissolve_link_group(other_gid);
                for &uid in &other_members {
                    self.squad_links
                        .unit_group
                        .insert((uid, link_key), target_gid);
                    if matches!(def.mode, CompiledSquadLinkMode::ShareDamage) {
                        self.squad_links.share_group_of_unit.insert(uid, target_gid);
                    }
                }
                let current_members = self.squad_links.groups[&target_gid].members.clone();
                let merged = self.link_units(current_members, other_members);
                self.squad_links
                    .groups
                    .get_mut(&target_gid)
                    .expect("target group exists")
                    .members = merged;
            }
        }

        for unit in near {
            if self.squad_links.unit_group.contains_key(&(unit, link_key)) {
                continue;
            }
            if let Some(target_gid) = src_gid {
                self.attach_unit_to_group(target_gid, def, unit);
            } else {
                src_gid = Some(self.create_link_group(team, unit_type_id, def, vec![source, unit]));
            }
        }
    }

    fn attach_unit_to_group(&mut self, gid: u64, def: BoundSquadLink, unit: u64) {
        let mut members = self.squad_links.groups[&gid].members.clone();
        self.insert_unit_at_closer_end(&mut members, unit);
        self.squad_links
            .groups
            .get_mut(&gid)
            .expect("target group exists")
            .members = members;
        self.squad_links.unit_group.insert((unit, def.key()), gid);
        if matches!(def.mode, CompiledSquadLinkMode::ShareDamage) {
            self.squad_links.share_group_of_unit.insert(unit, gid);
        }
    }

    /// Partitions an existing group into reachable partial chains and merges
    /// adjacent partial chains in a single pass. Leaves the original group
    /// untouched if no split occurred; otherwise drops length-1 singletons and
    /// spins off any additional chains into new groups.
    fn split_squad_link_group(
        &mut self,
        team: u32,
        unit_type_id: u32,
        def: BoundSquadLink,
        gid: u64,
        share_distance: i64,
    ) {
        let Some(members) = self.squad_links.groups.get(&gid).map(|g| g.members.clone()) else {
            return;
        };
        let mut parts: Vec<Vec<u64>> = Vec::new();
        for &unit in &members {
            let mut attached = false;
            for chain in &mut parts {
                if chain.iter().any(|&m| {
                    fpoint_less_or_equal(self.squad_link_distance(unit, m), share_distance)
                }) {
                    if chain.len() < 2
                        || fpoint_less_or_equal(
                            self.squad_link_distance(unit, *chain.last().expect("len >= 2")),
                            self.squad_link_distance(unit, chain[0]),
                        )
                    {
                        chain.push(unit);
                    } else {
                        chain.insert(0, unit);
                    }
                    attached = true;
                    break;
                }
            }
            if !attached {
                parts.push(vec![unit]);
            }
        }

        // Single-pass merge across partial chains via `link_units`.
        let len = parts.len();
        for i in 0..len {
            if parts[i].is_empty() {
                continue;
            }
            for j in 0..len {
                if i == j || parts[j].is_empty() {
                    continue;
                }
                let reachable = parts[i].iter().any(|&u| {
                    parts[j].iter().any(|&v| {
                        fpoint_less_or_equal(self.squad_link_distance(u, v), share_distance)
                    })
                });
                if reachable {
                    let left = std::mem::take(&mut parts[i]);
                    let right = std::mem::take(&mut parts[j]);
                    parts[i] = self.link_units(left, right);
                }
            }
        }

        parts.retain(|part| !part.is_empty());
        // Detach length-1 singletons from `gid` via endpoint re-chaining
        // (preserving existing member order when the remaining group stays whole).
        let link_key = def.key();
        for index in (0..parts.len()).rev() {
            if parts[index].len() == 1 {
                let singleton = parts[index][0];
                if self
                    .squad_links
                    .groups
                    .get(&gid)
                    .is_some_and(|g| !g.members.is_empty())
                {
                    self.detach_unit_from_group_inplace(gid, link_key, def.mode, singleton);
                }
                parts.remove(index);
            }
        }
        if parts.is_empty() {
            self.dissolve_link_group(gid);
        } else if parts.len() >= 2 {
            let mut iter = parts.into_iter();
            let first = iter.next().expect("two parts");
            self.squad_links
                .groups
                .get_mut(&gid)
                .expect("original group exists")
                .members = first;
            for extra in iter {
                self.create_link_group(team, unit_type_id, def, extra);
            }
        }
    }

    /// Removes `unit_id` from `gid` in-place, re-chaining its prefix and tail
    /// via `link_units` and dissolving the group if fewer than two members remain.
    fn detach_unit_from_group_inplace(
        &mut self,
        gid: u64,
        link_key: SquadLinkKey,
        mode: CompiledSquadLinkMode,
        unit_id: u64,
    ) {
        if self.squad_links.unit_group.get(&(unit_id, link_key)) == Some(&gid) {
            self.squad_links.unit_group.remove(&(unit_id, link_key));
        }
        if matches!(mode, CompiledSquadLinkMode::ShareDamage)
            && self.squad_links.share_group_of_unit.get(&unit_id) == Some(&gid)
        {
            self.squad_links.share_group_of_unit.remove(&unit_id);
        }
        let Some(members) = self.squad_links.groups.get(&gid).map(|g| g.members.clone()) else {
            return;
        };
        if let Some(pos) = members.iter().position(|&id| id == unit_id) {
            let prefix = members[..pos].to_vec();
            let tail = members[(pos + 1)..].to_vec();
            let reconnected = self.link_units(prefix, tail);
            if reconnected.len() < 2 {
                self.dissolve_link_group(gid);
            } else {
                self.squad_links
                    .groups
                    .get_mut(&gid)
                    .expect("group exists")
                    .members = reconnected;
            }
        }
    }

    /// Removes `unit_id` from its active group for `link_key`, splits and
    /// re-chains the remaining members via `link_units`, dissolves the group if
    /// fewer than 2 remain, and refreshes `team`.
    fn remove_unit_from_squad_link(
        &mut self,
        unit_id: u64,
        link_key: SquadLinkKey,
        clear_distance: bool,
    ) {
        if clear_distance {
            self.squad_links
                .unit_distances
                .insert((unit_id, link_key), 0);
        }
        let Some(gid) = self.squad_links.unit_group.remove(&(unit_id, link_key)) else {
            return;
        };
        let Some(group_team) = self.squad_links.groups.get(&gid).map(|g| g.team) else {
            return;
        };
        let mode = self.squad_links.groups[&gid].mode;
        if matches!(mode, CompiledSquadLinkMode::ShareDamage)
            && self.squad_links.share_group_of_unit.get(&unit_id) == Some(&gid)
        {
            self.squad_links.share_group_of_unit.remove(&unit_id);
        }

        let members = self.squad_links.groups[&gid].members.clone();
        if let Some(pos) = members.iter().position(|&id| id == unit_id) {
            let prefix = members[..pos].to_vec();
            let tail = members[(pos + 1)..].to_vec();
            let reconnected = self.link_units(prefix, tail);
            if reconnected.len() < 2 {
                self.dissolve_link_group(gid);
            } else {
                self.squad_links
                    .groups
                    .get_mut(&gid)
                    .expect("group exists")
                    .members = reconnected;
            }
        }
        self.refresh_squad_link_groups(group_team);
    }

    /// Removes a dead unit from its squad-link groups immediately during
    /// end-of-tick death cleanup and refreshes remaining members' `ScaleDamage`
    /// overlays before the tick snapshot is serialized.
    pub(in crate::fight) fn on_squad_link_unit_dead(&mut self, unit_id: u64) -> Result<()> {
        if self.squad_links.is_empty() || !self.squad_links.links_by_unit.contains_key(&unit_id) {
            return Ok(());
        }
        let links = self.squad_links.links_by_unit[&unit_id].clone();
        for link in links {
            self.remove_unit_from_squad_link(unit_id, link.key(), true);
        }
        self.sync_scale_damage_overlays()
    }

    /// Moves a converted unit (e.g. control-beam team change) out of its old
    /// team's pool/groups (preserving its stored link distance), appends it to
    /// its new team's pool, refreshes both teams, and syncs `ScaleDamage`
    /// overlays.
    pub(in crate::fight) fn on_squad_link_team_changed(
        &mut self,
        unit_id: u64,
        old_team: u32,
        new_team: u32,
    ) -> Result<()> {
        if self.squad_links.is_empty() || !self.squad_links.links_by_unit.contains_key(&unit_id) {
            return Ok(());
        }
        let unit_type_id = self.actors[&unit_id].rules.unit_type_id;
        let links = self.squad_links.links_by_unit[&unit_id].clone();
        for link in links {
            let link_key = link.key();
            if let Some(old_state) = self.squad_links.teams.get_mut(&old_team)
                && let Some(pool) = old_state.pools.get_mut(&(unit_type_id, link_key))
            {
                pool.retain(|&id| id != unit_id);
            }
            self.remove_unit_from_squad_link(unit_id, link_key, false);
            let new_pool = self
                .squad_links
                .teams
                .entry(new_team)
                .or_default()
                .pools
                .entry((unit_type_id, link_key))
                .or_default();
            if !new_pool.contains(&unit_id) {
                new_pool.push(unit_id);
            }
        }
        self.refresh_squad_link_groups(old_team);
        self.refresh_squad_link_groups(new_team);
        self.sync_scale_damage_overlays()
    }

    /// Registers and activates squad links for a mid-battle joining summoned unit.
    pub(in crate::fight) fn join_squad_links_unit(
        &mut self,
        unit_id: u64,
        links: Vec<BoundSquadLink>,
    ) -> Result<()> {
        if links.is_empty() {
            return Ok(());
        }
        for &link in &links {
            self.squad_links
                .definitions
                .entry(link.key())
                .or_insert(link);
        }
        self.squad_links.links_by_unit.insert(unit_id, links);
        self.on_squad_link_arrived(unit_id)
    }

    /// Registers a flank-travelling unit into its team's squad-link pools when
    /// it finishes arriving on the battlefield.
    pub(in crate::fight) fn on_squad_link_arrived(&mut self, unit_id: u64) -> Result<()> {
        if self.squad_links.is_empty()
            || !self.squad_links.links_by_unit.contains_key(&unit_id)
            || !self.actors.get(&unit_id).is_some_and(super::Actor::alive)
        {
            return Ok(());
        }
        let actor = &self.actors[&unit_id];
        let team = actor.placement.team;
        let unit_type_id = actor.rules.unit_type_id;
        let links = self.squad_links.links_by_unit[&unit_id].clone();
        for link in links {
            let link_key = link.key();
            self.squad_links
                .unit_distances
                .insert((unit_id, link_key), link.link_distance_q32);
            let pool = self
                .squad_links
                .teams
                .entry(team)
                .or_default()
                .pools
                .entry((unit_type_id, link_key))
                .or_default();
            if !pool.contains(&unit_id) {
                pool.push(unit_id);
            }
        }
        self.refresh_squad_link_groups(team);
        self.sync_scale_damage_overlays()
    }

    /// Removes a unit from non-EMP-immune technology squad-link groups while
    /// preserving its stored link distance so re-enabling can relink cleanly.
    pub(in crate::fight) fn on_squad_link_tech_disabled(&mut self, unit_id: u64) -> Result<()> {
        if self.squad_links.is_empty() || !self.squad_links.links_by_unit.contains_key(&unit_id) {
            return Ok(());
        }
        let links = self.squad_links.links_by_unit[&unit_id].clone();
        for link in links {
            if !link_enabled(&link, true) {
                self.remove_unit_from_squad_link(unit_id, link.key(), false);
            }
        }
        self.sync_scale_damage_overlays()
    }

    /// Re-evaluates squad-link groups on `unit_id`'s team immediately when EMP
    /// expires so newly re-enabled links and `ScaleDamage` overlays apply on
    /// the same tick.
    pub(in crate::fight) fn on_squad_link_tech_enabled(&mut self, unit_id: u64) -> Result<()> {
        if self.squad_links.is_empty()
            || !self.squad_links.links_by_unit.contains_key(&unit_id)
            || !self.actors.get(&unit_id).is_some_and(super::Actor::alive)
        {
            return Ok(());
        }
        let team = self.actors[&unit_id].placement.team;
        self.update_team_squad_links(team);
        self.sync_scale_damage_overlays()
    }

    fn sync_scale_damage_overlays(&mut self) -> Result<()> {
        let mut desired: BTreeMap<u64, i64> = BTreeMap::new();
        for group in self.squad_links.groups.values() {
            let CompiledSquadLinkMode::ScaleDamage {
                damage_rate_per_link_q32,
            } = group.mode
            else {
                continue;
            };
            let effective_size = group
                .max_group_size
                .map_or(group.members.len(), |cap| group.members.len().min(cap));
            let partner_count = effective_size.saturating_sub(1);
            if partner_count == 0 {
                continue;
            }
            let bonus = damage_rate_per_link_q32
                .saturating_mul(i64::try_from(partner_count).unwrap_or(i64::MAX));
            for &unit_id in &group.members {
                *desired.entry(unit_id).or_default() += bonus;
            }
        }

        let all_units: BTreeSet<u64> = self
            .squad_links
            .applied_scale_rate
            .keys()
            .copied()
            .chain(desired.keys().copied())
            .collect();

        for unit_id in all_units {
            let target_rate = desired.get(&unit_id).copied().unwrap_or(0);
            let prev_rate = self
                .squad_links
                .applied_scale_rate
                .get(&unit_id)
                .copied()
                .unwrap_or(0);
            if target_rate == prev_rate {
                continue;
            }
            if let Some(actor) = self.actors.get_mut(&unit_id) {
                actor
                    .stats
                    .overlays
                    .channel(Channel::Skill)
                    .withdraw(SQUAD_LINK_SOURCE);
                if target_rate != 0 {
                    let correction = if target_rate > 0 {
                        Correction::Rate {
                            add: target_rate,
                            reduce: 0,
                        }
                    } else {
                        Correction::Rate {
                            add: 0,
                            reduce: -target_rate,
                        }
                    };
                    actor.stats.overlays.channel(Channel::Skill).write(Entry {
                        index: Index::AttackDamage,
                        source: SQUAD_LINK_SOURCE.into(),
                        correction,
                    });
                }
                actor.stats.refresh(&actor.rules)?;
            }
            if target_rate == 0 {
                self.squad_links.applied_scale_rate.remove(&unit_id);
            } else {
                self.squad_links
                    .applied_scale_rate
                    .insert(unit_id, target_rate);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "squad_link_tests.rs"]
mod tests;
