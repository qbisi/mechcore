//! Support unit creators and delayed summon spawns.
//!
//! Landing support skills register a temporary creator on their side; units
//! with production technologies carry persistent creators. Each tick after
//! interception, creators spawn summons in batches (first on their initial
//! update, then every `interval` up to `max_count`). Each summon joins at
//! level 1 without a formation, inheriting its side's officers, technologies,
//! and tower skills, and scattering around the target via two draws from its
//! side's RNG stream when multiple units spawn. During its 1-second appear
//! delay it acts as a movement obstacle without entering target trees; at the
//! start of the tick when it arrives, air-dropped summons deal their full life
//! as drop damage to overlapping targets of either side and lose the damage
//! dealt.

use super::math::{q32_div, q32_pow, q32_sin};
use super::*;
use crate::layout::Summon;

/// Degrees-to-radians conversion factor in Q32.32.
const DEG_TO_RAD: i64 = 0x0477_D1A9;

/// A quarter turn, Q32.32 radians: `SinFastest` of an angle a quarter turn
/// on is its cosine.
const QUARTER_TURN: i64 = 0x1_921F_B544;

/// Radius-ratio exponent (`1.5`) used to scale death-summon counts.
const DEAD_FACTOR: i64 = 0x1_8000_0000;

/// Default summon appear delay (one second, in logic ticks).
pub(crate) const APPEAR_TICKS: u64 = 20;

/// Active support creators and delayed summons still in their appear delay.
#[derive(Default)]
pub(in crate::fight) struct SupportUnitSystem {
    /// Persistent unit-owned production lines (do not hold fight completion).
    pub(in crate::fight) lines: Vec<Creator>,
    /// Temporary battle-skill creators while active or keeping summons alive
    /// (hold fight completion).
    pub(in crate::fight) creators: Vec<Creator>,
    /// The summons created and not yet let into the fight, in the order they
    /// were created.
    pub(in crate::fight) appearing: Vec<Appearing>,
    /// What each side's buffs make a dying unit summon, by side and type id.
    pub(in crate::fight) death_summons: BTreeMap<(u32, u32, i64), crate::layout::DeathSummon>,
    /// Why a side could not describe a summon a control would hand it.
    pub(in crate::fight) taken_summon_refusals: BTreeMap<u32, String>,
    production_profiles: crate::layout::ProductionProfiles,
    /// Config-owned spawn offset cursor shared by owners of that source.
    position_indices: BTreeMap<i32, usize>,
    /// The `unit_created` of what each unit that died this tick summoned: a
    /// technology's, to precede its `unit_died`, and its buffs', to follow
    /// it.
    pub(in crate::fight) summoned_events: BTreeMap<u64, (Vec<Event>, Vec<Event>)>,
}

impl SupportUnitSystem {
    /// Initializes unit-owned production lines and death-summon buff rules.
    ///
    /// Production lines per side are sorted by produced unit ID, then by
    /// granting technology/item ID, then by owner position. Updates iterate in
    /// reverse, so when two lines fire on the same tick the higher produced
    /// unit ID spawns first.
    pub(in crate::fight) fn new(
        lines: Vec<Creator>,
        layout: &crate::layout::CompiledLayout,
    ) -> Self {
        let order = super::deploy::sort_by_actor_comparer(0..lines.len(), |index| {
            let creator = &lines[index];
            (
                (creator.summon.rules.unit_type_id, creator.source_id),
                creator.z_q32,
                creator.x_q32,
            )
        });
        let mut lines = lines.into_iter().map(Some).collect::<Vec<_>>();
        let lines = order
            .into_iter()
            .filter_map(|index| lines[index].take())
            .collect();
        Self {
            lines,
            creators: Vec::new(),
            appearing: Vec::new(),
            death_summons: layout.death_summons.clone(),
            taken_summon_refusals: layout.taken_summon_refusals.clone(),
            production_profiles: layout.production_profiles.clone(),
            position_indices: BTreeMap::new(),
            summoned_events: BTreeMap::new(),
        }
    }
}

/// One `SupportUnitCreator` still creating or still alive.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of the line or of `SupportUnitCreator`"
)]
pub(in crate::fight) struct Creator {
    origin: mechcore_mcfr::UnitOrigin,
    team: u32,
    x_q32: i64,
    z_q32: i64,
    summon: Summon,
    /// Owning unit for a production line; spawns stand at `offsets` relative
    /// to this unit's position and facing.
    owner: Option<u64>,
    /// `GetPositionDatas`, Q32.32 metres right and forward of the owner.
    offsets: Vec<(i64, i64)>,
    /// How many ticks a make takes to appear before it joins the fight.
    appear_ticks: u64,
    /// Whether a make takes its owner's level.
    parent_level: bool,
    /// Whether an offset turns with the owner's body rather than its root.
    body_frame: bool,
    /// Whether its makes come out of their owner, taking their places as
    /// they join.
    comes_out: bool,
    /// Whether its owner's support skill lets each batch out, and whether
    /// it holds the line locked.
    gate: Gate,
    /// `GetBatchMaxCount`: how many batches it makes in all, none for no
    /// bound.
    max_batch: u32,
    /// `createBatchCount`.
    batches: u32,
    /// `GetMaxAliveCount`: how many of its makes may stand at once, none for
    /// no bound.
    max_alive: u32,
    /// `AddMech` registrations, retained until `RemoveMech` handles `OnMechDead`.
    made: Vec<u64>,
    /// `intervalTimeCounter`.
    counter: u32,
    /// `createCount`, which a summon's death never takes back.
    created: u32,
    /// `lifeTime`: the updates it has run.
    updates: u64,
    /// `isEnable`, cleared while the technology that hands its owner the line
    /// is switched off: it counts on but makes nothing.
    enabled: bool,
    /// Technology ID that toggles this production line (whether granted
    /// directly or gated by a support skill).
    technology: Option<i32>,
    /// Technology or item ID granting a unit-owned production line, or `None`
    /// for a battle skill creator.
    source_id: Option<i32>,
}

/// What a support skill makes of its production line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// No skill gates the line: an item's or a battle skill's.
    None,
    /// A support skill gates it, and it runs.
    Open,
    /// `isLocked`: its support skill locked it while a batch was due and the
    /// skill could not start; it does not count until unlocked.
    Locked,
}

/// Which of a `TeamSupportUnitManager`'s lists a creator is in.
#[derive(Clone, Copy)]
enum List {
    Lines,
    Temporary,
}

impl SupportUnitSystem {
    fn list(&self, list: List) -> &Vec<Creator> {
        match list {
            List::Lines => &self.lines,
            List::Temporary => &self.creators,
        }
    }

    fn list_mut(&mut self, list: List) -> &mut Vec<Creator> {
        match list {
            List::Lines => &mut self.lines,
            List::Temporary => &mut self.creators,
        }
    }
}

/// A summon created and not yet let into the fight.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Appearing {
    timer: u64,
    pub(in crate::fight) actor: Actor,
    /// The tick at whose start it joins the fight.
    joins_on: u64,
    drop_damage: bool,
    /// Where one that comes out of its owner stands as it joins.
    coming_out: Option<ComingOut>,
}

/// Delayed summon anchored to an owner: stores the owner and the summon's
/// local offset (right and forward of the owner's facing, in Q32.32 metres).
#[derive(Debug, Clone, Copy)]
struct ComingOut {
    owner: u64,
    right_q32: i64,
    forward_q32: i64,
}

impl Creator {
    /// Batch spawn count, bounded by both total creation limit and remaining
    /// live-child capacity.
    fn create_count(&self) -> u32 {
        let count = self.summon.per_time.min(self.summon.count - self.created);
        if self.max_alive == 0 {
            count
        } else {
            count.min(
                self.max_alive
                    .saturating_sub(u32::try_from(self.made.len()).unwrap_or(u32::MAX)),
            )
        }
    }

    /// The creator `MoveAbilitySummonSystem` hands a unit's side each time
    /// the unit begins to surface (`TeamSupportUnitManager.
    /// AddTemporaryCreator`): its line's, which `SupportUnitCreator.
    /// IsFinished` ends after its first update, as its source's
    /// `GetLifeTime` is -1.
    pub(in crate::fight) fn surfacing(
        owner: &Actor,
        production: &crate::layout::Production,
    ) -> Self {
        let mut creator = Self::production(owner, production);
        creator.summon.finish_time_q32 = Some(-Q32_ONE);
        creator
    }

    pub(in crate::fight) fn new(team: u32, skill_id: u64, x: i64, z: i64, summon: Summon) -> Self {
        Self {
            team,
            x_q32: space_to_q32(x),
            z_q32: space_to_q32(z),
            // Set so that the first update creates.
            counter: summon.interval_ticks,
            summon,
            origin: mechcore_mcfr::UnitOrigin::Summon { skill_id },
            owner: None,
            offsets: Vec::new(),
            appear_ticks: APPEAR_TICKS,
            parent_level: false,
            body_frame: false,
            comes_out: false,
            gate: Gate::None,
            max_batch: 0,
            batches: 0,
            max_alive: 0,
            made: Vec::new(),
            created: 0,
            updates: 0,
            enabled: true,
            technology: None,
            source_id: None,
        }
    }

    /// A production line's creator, as `SupportUnitEffectProvider` hands its
    /// owner's side one when the fight starts: it makes for as long as the
    /// fight lasts, bound by its batches and by how many of its makes live.
    pub(in crate::fight) fn production(
        owner: &Actor,
        production: &crate::layout::Production,
    ) -> Self {
        let line = &production.line;
        let summon = Summon {
            rules: production.rules.clone(),
            count: u32::MAX,
            per_time: line.per_time,
            interval_ticks: u32::try_from(seconds_q32_to_steps(line.interval_q32))
                .unwrap_or(u32::MAX),
            // A line without fixed offsets scatters around its owner within
            // the owner's radius.
            range_q32: if line.offsets.is_empty() {
                space_to_q32(owner.rules.collision_radius())
            } else {
                0
            },
            drop_damage: false,
            finish_time_q32: None,
            effects: production.effects.clone(),
            productions: production.productions.clone(),
        };
        Self {
            team: owner.placement.team,
            x_q32: owner.x_q32,
            z_q32: owner.z_q32,
            counter: summon.interval_ticks,
            summon,
            origin: mechcore_mcfr::UnitOrigin::Produced {
                cause: mechcore_mcfr::ProductionCause::Production,
                parent_unit_id: owner.placement.unit_id,
            },
            owner: Some(owner.placement.unit_id),
            offsets: line.offsets.clone(),
            appear_ticks: seconds_q32_to_steps(line.appear_q32),
            parent_level: line.parent_level,
            body_frame: line.body_frame,
            comes_out: line.arrival == crate::modifier::Arrival::ComesOut,
            gate: if line.gated { Gate::Open } else { Gate::None },
            max_batch: line.max_batch,
            batches: 0,
            max_alive: line.max_alive,
            made: Vec::new(),
            created: 0,
            updates: 0,
            // A flank-travelling unit has its effects deactivated until
            // arrival, so its production lines are disabled while travelling.
            enabled: !owner.travelling,
            technology: line.technology,
            source_id: Some(line.source_id),
        }
    }
}

impl Simulation {
    /// The summons still appearing, in the order they were made.
    pub(in crate::fight) fn appearing_actors(&self) -> impl Iterator<Item = &Actor> {
        self.support
            .appearing
            .iter()
            .map(|appearing| &appearing.actor)
    }

    /// The tree a solve built holds every appearing summon's agent where it
    /// stands, made before that solve.
    pub(in crate::fight) fn appearing_agents_built(&mut self) {
        for appearing in &mut self.support.appearing {
            appearing.actor.motion.rvo_new_agent = false;
        }
    }

    /// Whether any summon of the side is still in its appear delay.
    pub(in crate::fight) fn appearing_on(&self, team: u32) -> bool {
        self.support
            .appearing
            .iter()
            .any(|appearing| appearing.actor.placement.team == team)
    }

    /// Advances all support creators side by side: persistent production lines
    /// first, then temporary battle-skill creators, each iterated in reverse
    /// order, removing expired creators.
    pub(in crate::fight) fn step_support_units(
        &mut self,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let tick = step + 1;
        for team in [0_u32, 1] {
            self.step_creators(List::Lines, team, tick, events)?;
            self.step_creators(List::Temporary, team, tick, events)?;
        }
        Ok(())
    }

    /// Advances one creator list for a side in reverse order.
    fn step_creators(
        &mut self,
        list: List,
        team: u32,
        tick: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let mut index = self.support.list(list).len();
        while index > 0 {
            index -= 1;
            if self.support.list(list)[index].team != team {
                continue;
            }
            // A skill-locked creator does nothing while locked.
            if self.support.list(list)[index].gate == Gate::Locked {
                continue;
            }
            // Availability requires a living owner before advancing timers.
            if self.support.list(list)[index]
                .owner
                .is_some_and(|owner| !self.actors.get(&owner).is_some_and(Actor::alive))
            {
                continue;
            }
            let alive = Self::creator_alive(&self.support.list(list)[index]);
            let batch = {
                let creator = &mut self.support.list_mut(list)[index];
                // `IsBatchMax` stops it for good, before its life counts.
                if creator.max_batch > 0 && creator.batches >= creator.max_batch {
                    continue;
                }
                creator.updates += 1;
                let mut batch = 0;
                let full = creator.max_alive > 0
                    && alive >= usize::try_from(creator.max_alive).unwrap_or(usize::MAX);
                if !full && creator.created < creator.summon.count {
                    creator.counter += 1;
                    if creator.enabled && creator.counter >= creator.summon.interval_ticks {
                        creator.counter = 0;
                        batch = creator.create_count();
                        creator.created += batch;
                        creator.batches += 1;
                    }
                }
                batch
            };
            let creator = self.support.list(list)[index].clone();
            for _ in 0..batch {
                let unit_id = self.create_summon(&creator, tick, events)?;
                self.support.list_mut(list)[index].made.push(unit_id);
            }
            // Expiration uses tolerant Q32.32 comparison; rounding lifetimes
            // up to whole ticks would run e.g. 1.3 s one update too long.
            if creator.summon.finish_time_q32.is_some_and(|finish| {
                fpoint_greater_or_equal(
                    i64::try_from(creator.updates)
                        .unwrap_or(i64::MAX)
                        .saturating_mul(NATIVE_LOGIC_DELTA_Q32),
                    finish,
                )
            }) {
                self.support.list_mut(list).remove(index);
            }
        }
        Ok(())
    }

    /// Disables or re-enables a unit's production lines owned by a switched
    /// technology. While disabled, timers continue advancing without spawning;
    /// once re-enabled, a line whose interval elapsed spawns on its next tick.
    pub(in crate::fight) fn switch_production(&mut self, owner: u64, on: bool) {
        let switched = self.actors[&owner]
            .placement
            .effects
            .technology_disable
            .sources
            .iter()
            .map(|source| source.technology)
            .collect::<Vec<_>>();
        for creator in &mut self.support.lines {
            if creator.owner == Some(owner)
                && creator.gate == Gate::None
                && creator
                    .technology
                    .is_some_and(|technology| switched.contains(&technology))
            {
                creator.enabled = on;
            }
        }
    }

    /// Re-enables all production lines on a unit when its effects activate
    /// (for example upon flank arrival, allowing intervals elapsed in transit
    /// to spawn on the next update).
    pub(in crate::fight) fn activate_production(&mut self, owner: u64) {
        for creator in &mut self.support.lines {
            if creator.owner == Some(owner) {
                creator.enabled = true;
            }
        }
    }

    /// Disables or re-enables the creator gated by a unit's support skill;
    /// while disabled its timers keep running without spawning.
    pub(in crate::fight) fn switch_support_skill_line(
        &mut self,
        owner: u64,
        technology: i32,
        on: bool,
    ) {
        for creator in &mut self.support.lines {
            if creator.owner == Some(owner)
                && creator.gate != Gate::None
                && creator.technology == Some(technology)
            {
                creator.enabled = on;
            }
        }
    }

    /// Returns the elapsed interval counters of the unit's permanent lines.
    pub(in crate::fight) fn production_line_states(
        &self,
        unit_id: u64,
    ) -> Vec<mechcore_mcfr::ProductionLineState> {
        let mut lines = self
            .support
            .lines
            .iter()
            .filter(|creator| creator.owner == Some(unit_id))
            .map(|creator| mechcore_mcfr::ProductionLineState {
                // A gated line's ISupportDataSource is FightSupportSkill;
                // GetID returns the skill id, not its provider technology id.
                source_id: if creator.gate == Gate::None {
                    creator.source_id.expect("a permanent line has a source")
                } else {
                    self.actors[&unit_id]
                        .skills
                        .extras
                        .iter()
                        .find(|extra| {
                            Some(extra.rules.technology) == creator.technology
                                && extra.skill.kind == SkillKind::Support
                        })
                        .expect("a gated line has its owner's support skill")
                        .rules
                        .skill
                },
                interval_time_counter: i32::try_from(creator.counter)
                    .expect("the fight clock fits a native counter"),
            })
            .collect::<Vec<_>>();
        lines.sort_by_key(|line| line.source_id);
        lines
    }

    /// Releases a dead child's production slot on death notification. Support
    /// creators update before death listeners run, so a child dying this tick
    /// still occupies its slot during this tick's spawn check.
    pub(in crate::fight) fn remove_produced_mech(&mut self, unit_id: u64) {
        for creator in self
            .support
            .lines
            .iter_mut()
            .chain(&mut self.support.creators)
        {
            creator.made.retain(|&made| made != unit_id);
        }
    }

    /// `aliveMechCount`: children registered by `AddMech`, including those
    /// appearing and those waiting for their death callback.
    fn creator_alive(creator: &Creator) -> usize {
        creator.made.len()
    }

    /// Checks whether a unit's support skill can start: requires no active
    /// preemptive skill, a batch due on the next update, and an idle main
    /// skill (locking the creator if a batch is due while the main skill is
    /// busy).
    pub(in crate::fight) fn support_gate(&mut self, actor_id: u64) -> bool {
        let actor = &self.actors[&actor_id];
        if actor.skills.running_preemptive.is_some() || actor.skills.preemptive_active {
            return false;
        }
        let at_rest = self.main_skill_at_rest(actor_id);
        let Some(index) = self
            .support
            .lines
            .iter()
            .position(|creator| creator.owner == Some(actor_id) && creator.gate != Gate::None)
        else {
            return false;
        };
        let creator = &self.support.lines[index];
        let full = creator.max_alive > 0
            && Self::creator_alive(creator)
                >= usize::try_from(creator.max_alive).unwrap_or(usize::MAX);
        let due = (creator.max_batch == 0 || creator.batches < creator.max_batch)
            && !full
            && creator.created < creator.summon.count
            && creator.enabled
            && creator.counter + 1 >= creator.summon.interval_ticks;
        if !due {
            return false;
        }
        self.support.lines[index].gate = if at_rest { Gate::Open } else { Gate::Locked };
        at_rest
    }

    /// Spawns one summoned unit: scatters its position when needed, initializes
    /// its skills' initial intervals, and either joins it immediately or queues
    /// its appear delay.
    #[allow(clippy::too_many_lines)]
    fn create_summon(
        &mut self,
        creator: &Creator,
        tick: u64,
        events: &mut Vec<Event>,
    ) -> Result<u64> {
        // Ownership resolves to the owner's current team even if the creator
        // remains registered under the original team manager.
        let team = creator
            .owner
            .map_or(creator.team, |owner| self.actors[&owner].placement.team);
        let level = match creator.owner {
            Some(owner) if creator.parent_level => self.actors[&owner].placement.level,
            _ => 1,
        };
        let mut current = creator.clone();
        if team != creator.team {
            let source = creator
                .source_id
                .ok_or_else(|| Error::new("a captured production has no source"))?;
            let profile = self
                .support
                .production_profiles
                .get(&(team, source, level))
                .ok_or_else(|| {
                    Error::new(format!(
                        "production source {source} has no profile for team {team} level {level}"
                    ))
                })?
                .as_ref()
                .map_err(|why| Error::new(why.clone()))?;
            current.team = team;
            current.summon.effects = profile.effects.clone();
            current.summon.productions = profile.productions.clone();
        }
        let creator = &current;
        let (x_q32, z_q32, facing, coming_out) = self.made_at(creator)?;
        let rules = creator.summon.rules.clone();
        let unit_id = self.ids.next_unit;
        self.ids.next_unit += 1;
        let placement = summon_placement(creator, team, unit_id, level, (x_q32, z_q32));
        let mut actor = Actor::at_generated_position(placement, rules, x_q32, z_q32);
        if creator.appear_ticks > 0 && coming_out.is_none() {
            // DoCreateMech activates the agent before a delayed AddMech
            // activates effects. ActiveRVOChangeRadius then changes its
            // radius but cannot put the already-active agent in a team.
            actor.motion.rvo_radius_change = super::motion::RvoRadiusChangeState::of(
                actor.placement.effects.single.rvo_radius_change,
                true,
            );
        }
        if let Some(facing) = facing {
            actor.face(facing);
        }
        actor.summoned = true;
        // `CreateMechDelay` locks the agent with nothing handed to it: it
        // reaches its first solve with no speed to take unless entering a
        // state hands it one, as `StopMove` does at once and `Move` only on
        // the update before a solve.
        actor.motion.next_max_speed_q32 = 0;
        // Its agent is made with it, so the first tree built after reads its
        // position as zero, as any new agent's.
        actor.motion.rvo_new_agent = true;
        actor.target_query_alive = false;
        let position = QVec3 {
            x: x_q32,
            y: space_to_q32(unit_height(actor.domain)),
            z: z_q32,
        };
        let source = self.record_joiner(&actor, creator.origin);
        events.push(event(
            Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
            Some(source),
            Some(actor.placement.team),
            None,
            EventPayload::UnitCreated {
                team_id: team,
                unit_type_id: actor.rules.unit_type_id,
                position,
            },
        ));
        // Immediate spawns register their RVO agent on creation; delayed
        // spawns attached to an owner wait until they join.
        if coming_out.is_none() {
            self.rvo.added_units.push(unit_id);
        }
        // Zero-delay summons join immediately rather than entering the delay
        // queue, drawing their initial skill intervals before the next scatter.
        if creator.appear_ticks == 0 {
            self.let_in(actor, creator.summon.drop_damage, events)?;
            // It joins after this tick's updates, as a dying unit's summon
            // does: its clock reads its interval until its first.
            self.actors
                .get_mut(&unit_id)
                .expect("the summon has just joined")
                .skills
                .hold_attack_clocks();
        } else {
            // Insert then remove on the quadtrees for delayed summons so any
            // node splits and element ordering match immediate insertion
            // followed by deactivation.
            for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
                let tree = trees.entry(team).or_insert_with(TargetActorQuadtree::new);
                let candidate = FightActorRef::Unit(unit_id);
                tree.insert(candidate, x_q32, z_q32, actor.rules.collision_radius());
                tree.remove(candidate);
            }
            let timer = self.timers.start(timers::Callback::Summon);
            self.support.appearing.push(Appearing {
                timer,
                actor,
                joins_on: tick + creator.appear_ticks,
                drop_damage: creator.summon.drop_damage,
                coming_out,
            });
        }
        Ok(unit_id)
    }

    /// Where a make is made, which way it faces, and, for one that comes out
    /// of its owner, where it will stand.
    fn made_at(&mut self, creator: &Creator) -> Result<(i64, i64, Option<i64>, Option<ComingOut>)> {
        match creator.owner {
            // Place an owner-adjusted summon initially at the owner's position.
            Some(owner) if creator.comes_out => {
                let owner_actor = &self.actors[&owner];
                let (x, z, facing) = (
                    owner_actor.x_q32,
                    owner_actor.z_q32,
                    owner_actor.body_rotation_q32,
                );
                let coming_out = self.come_out(creator, owner)?;
                Ok((x, z, Some(facing), Some(coming_out)))
            }
            Some(owner) => {
                let (mut x, mut z, facing) = self.production_position(creator, owner)?;
                self.scatter(creator, &mut x, &mut z)?;
                Ok((x, z, Some(facing), None))
            }
            None => {
                let (mut x, mut z) = (creator.x_q32, creator.z_q32);
                self.scatter(creator, &mut x, &mut z)?;
                Ok((x, z, None, None))
            }
        }
    }

    /// Returns the next spawn offset from a shared config-owned cursor,
    /// wrapping and advancing it.
    fn next_production_position(&mut self, creator: &Creator) -> Result<(i64, i64)> {
        if creator.offsets.is_empty() {
            return Ok((0, 0));
        }
        let source = creator
            .source_id
            .ok_or_else(|| Error::new("position data has no source identity"))?;
        let index = self.support.position_indices.entry(source).or_default();
        if *index >= creator.offsets.len() {
            *index = 0;
        }
        let position = creator.offsets[*index];
        *index += 1;
        Ok(position)
    }

    /// Computes an owner-adjusted summon's local offset: the next integer
    /// metre offset plus two hundredth-metre scatter draws (x then z) of up to
    /// one metre each way.
    fn come_out(&mut self, creator: &Creator, owner: u64) -> Result<ComingOut> {
        let (right, forward) = self.next_production_position(creator)?;
        let mut drawn = [0_i64; 2];
        for axis in &mut drawn {
            *axis = hundredths(self.side_random(creator.team)?.next_in_range(100));
        }
        Ok(ComingOut {
            owner,
            right_q32: ((right >> 32) << 32).saturating_add(drawn[0]),
            forward_q32: ((forward >> 32) << 32).saturating_add(drawn[1]),
        })
    }

    /// Applies position scatter for a summon: a single-offset line with
    /// capacity >= 2 scatters by up to 1 m (hundredths, x then z); a creator
    /// with a random range scatters within its integer metres (x then z).
    fn scatter(&mut self, creator: &Creator, x_q32: &mut i64, z_q32: &mut i64) -> Result<()> {
        let team = creator.team;
        // A single-offset line with capacity >= 2 scatters each spawn by up to
        // one metre in hundredth-metre steps, x then z.
        if creator.owner.is_some() && creator.offsets.len() == 1 && creator.max_alive >= 2 {
            for axis in [&mut *x_q32, &mut *z_q32] {
                let draw = self.side_random(team)?.next_in_range(100);
                *axis = axis.saturating_add(hundredths(draw));
            }
        }
        if creator.summon.count >= 2 && creator.summon.range_q32 > 0 {
            let span = i32::try_from((creator.summon.range_q32 >> 32) * 100)
                .map_err(|_| Error::new("a summon's scatter exceeds i32"))?;
            for axis in [&mut *x_q32, &mut *z_q32] {
                let draw = self.side_random(team)?.next_in_range(span);
                *axis = axis.saturating_add(hundredths(draw));
            }
        }
        Ok(())
    }

    /// Computes world position and facing for a production-line spawn by
    /// rotating its local offset around the vertical axis by the owner's
    /// facing and translating from the owner's position.
    fn production_position(&mut self, creator: &Creator, owner: u64) -> Result<(i64, i64, i64)> {
        let (right, forward) = self.next_production_position(creator)?;
        // Availability was checked before this batch; use the living owner's
        // position and facing.
        let Some(owner_actor) = self.actors.get(&owner) else {
            return Err(Error::new(format!(
                "unit {owner}'s production line has no owner in the fight"
            )));
        };
        // A line with no configured offsets spawns at the owner's position.

        let facing = if creator.body_frame {
            owner_actor
                .turret_rotation()
                .unwrap_or(owner_actor.body_rotation_q32)
        } else {
            owner_actor.body_rotation_q32
        };
        let (x, z) = turn_about_vertical(facing, Q32_ONE, right, forward);
        Ok((
            owner_actor.x_q32.saturating_add(x),
            owner_actor.z_q32.saturating_add(z),
            facing,
        ))
    }

    /// Removes a dead unit's production lines when death effects deactivate
    /// its providers; already spawned children remain alive.
    pub(in crate::fight) fn drop_dead_owners_lines(&mut self) {
        let actors = &self.actors;
        self.support.lines.retain(|creator| {
            creator
                .owner
                .is_none_or(|owner| actors.get(&owner).is_some_and(Actor::alive))
        });
    }

    /// Clears team effect modifiers (officers, technologies, tower skills)
    /// from a dying summon, so in-flight projectiles from that summon land
    /// without them. Deployed units keep their modifiers. Runs before
    /// wreckage-recovery listeners so recovery reads the post-clear max life.
    pub(in crate::fight) fn clear_dead_summon(&mut self, unit_id: u64) -> Result<()> {
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("actor identity is stable");
        if actor.summoned && !actor.alive() {
            // Clearing effects removes only this unit's applied data, leaving
            // team sources intact so a rebirth can re-apply them.
            actor.cleared_summon_effects = Some(Box::new(actor.placement.effects.clone()));
            for (channel, entry) in std::mem::take(&mut actor.placement.effects.corrections) {
                // Clearing side effect sources preserves any creator-applied
                // modifier on the summon.
                if entry.source == crate::modifier::MAKE_SOURCE {
                    actor.placement.effects.corrections.push((channel, entry));
                    continue;
                }
                actor.stats.overlays.channel(channel).withdraw(entry.source);
            }
            // Its technologies' providers are gone with the rest: a disable
            // that leaves it later writes nothing back.
            actor.placement.effects.technology_disable.sources.clear();
            actor.stats.refresh(&actor.rules)?;
        }
        Ok(())
    }

    /// Activates delayed summons whose appear timer has expired, in creation
    /// order, applying air-drop damage and inserting each into its side's
    /// spatial quadtrees.
    pub(in crate::fight) fn join_summon(
        &mut self,
        timer: u64,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let Some(index) = self
            .support
            .appearing
            .iter()
            .position(|value| value.timer == timer)
        else {
            return Ok(false);
        };
        if self.support.appearing[index].joins_on > step + 1 {
            return Ok(true);
        }
        let Appearing {
            mut actor,
            drop_damage,
            coming_out,
            ..
        } = self.support.appearing.remove(index);
        if let Some(coming_out) = coming_out {
            self.take_place(&mut actor, coming_out)?;
        }
        let unit_id = actor.placement.unit_id;
        self.let_in(actor, drop_damage, events)?;
        // Fight-over status persists through the team update phase.
        if self.ending.stop_step.is_some() {
            self.actors
                .get_mut(&unit_id)
                .expect("the summon has just joined")
                .skills
                .hold_attack_clocks();
        }
        Ok(false)
    }

    /// Finalizes an owner-adjusted delayed summon upon arrival: registers its
    /// RVO agent, rotates its local offset by the owner's current facing, and
    /// sets its world position and rotation.
    fn take_place(&mut self, actor: &mut Actor, coming_out: ComingOut) -> Result<()> {
        let owner = self
            .actors
            .get(&coming_out.owner)
            .ok_or_else(|| Error::new("a make comes out of a unit that has left the fight"))?;
        let facing = owner.body_rotation_q32;
        let (x, z) = turn_about_vertical(
            facing,
            Q32_ONE,
            coming_out.right_q32,
            coming_out.forward_q32,
        );
        actor.set_position(owner.x_q32.saturating_add(x), owner.z_q32.saturating_add(z));
        actor.face(facing);
        actor.motion.rvo_new_agent = true;
        self.rvo.added_units.push(actor.placement.unit_id);
        Ok(())
    }

    /// Activates a summon on its side, dealing air-drop damage if applicable
    /// and registering it in its side's quadtrees.
    fn let_in(&mut self, actor: Actor, drop_damage: bool, events: &mut Vec<Event>) -> Result<()> {
        let unit_id = actor.placement.unit_id;
        self.join(actor)?;
        if drop_damage && self.actors[&unit_id].domain == UnitDomain::Ground {
            self.drop_damage(unit_id, events)?;
        }
        self.plant(unit_id);
        Ok(())
    }

    /// The summon in the fight and its side's update order, its skills'
    /// first intervals drawn.
    fn join(&mut self, mut actor: Actor) -> Result<()> {
        actor.created = true;
        let unit_id = actor.placement.unit_id;
        // Register any production lines carried by the newly active summon.
        let lines = actor
            .placement
            .productions
            .iter()
            .map(|production| Creator::production(&actor, production))
            .collect::<Vec<_>>();
        self.support.lines.extend(lines);
        self.actors.insert(unit_id, actor);
        self.active_actors.push(FightActorRef::Unit(unit_id));
        // Activate the summon's effects as it joins the battlefield.
        self.active_effect(unit_id)?;
        self.draw_owner_first_intervals(FightActorRef::Unit(unit_id))
    }

    /// The summon in its side's trees.
    pub(in crate::fight) fn plant(&mut self, unit_id: u64) {
        let actor = &self.actors[&unit_id];
        let team = actor.placement.team;
        let (x_q32, z_q32, radius) = (actor.x_q32, actor.z_q32, actor.rules.collision_radius());
        for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
            trees
                .entry(team)
                .or_insert_with(TargetActorQuadtree::new)
                .insert(FightActorRef::Unit(unit_id), x_q32, z_q32, radius);
        }
    }

    /// Triggers death-summon buffs on a dying unit. Parasitic summons and
    /// mismatched domains do not summon. Each qualifying buff spawns
    /// `floor(max(1, (dead_radius / summon_radius)^1.5))` level-1 units
    /// scattered within the dead unit's radius, joining immediately.
    pub(in crate::fight) fn summon_from_the_dead(&mut self, dead_id: u64) -> Result<()> {
        let dead = &self.actors[&dead_id];
        let summons = if dead.parasitic {
            Vec::new()
        } else {
            dead.buffs
                .iter()
                .filter_map(super::tower::RunningBuff::dead_summon)
                .collect::<Vec<_>>()
        };
        let mut after = Vec::new();
        for (summon, source) in summons {
            self.summon_where_dead(dead_id, summon, source, &mut after)?;
        }
        self.support
            .summoned_events
            .entry(dead_id)
            .or_default()
            .1
            .extend(after);
        Ok(())
    }

    /// A summon the layout holds no description of: one of the other side's,
    /// handed by a control, that its new side could not describe, refused
    /// with why; any other was not prepared.
    fn unprepared(&self, team: u32, summoned: &str) -> Error {
        match self.support.taken_summon_refusals.get(&team) {
            Some(why) => Error::new(format!("{summoned}, which a control handed it: {why}")),
            None => Error::new(format!(
                "{summoned}, which that side's layout did not prepare"
            )),
        }
    }

    /// Executes one death-summon buff under the source's side at level 1,
    /// scattered by two draws of that side's RNG stream.
    fn summon_where_dead(
        &mut self,
        dead_id: u64,
        summon: crate::modifier::DeadSummon,
        source: Option<ObjectRef>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(parent) = source
            .filter(|source| source.kind == ObjectKind::Unit)
            .and_then(|source| self.actors.get(&source.id))
        else {
            return Err(Error::new(format!(
                "unit {dead_id} dies under a buff that summons and that no unit added"
            )));
        };
        let type_id = match summon {
            crate::modifier::DeadSummon::SourceType => parent.rules.unit_type_id,
            crate::modifier::DeadSummon::Unit(id) => u32::try_from(id)
                .map_err(|_| Error::new("a buff summons a unit of a negative type"))?,
        };
        let team = parent.placement.team;
        let Some(made) = self.support.death_summons.get(&(team, type_id, 1)).cloned() else {
            return Err(self.unprepared(
                team,
                &format!(
                    "unit {dead_id} dies under a buff that has team {team} summon unit {type_id}"
                ),
            ));
        };
        let dead = &self.actors[&dead_id];
        if made.rules.domain != dead.rules.domain {
            return Ok(());
        }
        let radius_q32 = space_to_q32(dead.rules.collision_radius());
        let ratio = q32_div(radius_q32, space_to_q32(made.rules.collision_radius()));
        let count = (q32_pow(ratio, DEAD_FACTOR) >> 32).max(1);
        self.summon_around(
            dead_id,
            (team, &made),
            count,
            None,
            mechcore_mcfr::UnitOrigin::Produced {
                cause: mechcore_mcfr::ProductionCause::BuffSummon,
                parent_unit_id: parent.placement.unit_id,
            },
            events,
        )
    }

    /// Executes a technology death-summon effect under the dead unit's side,
    /// at level 1 or the dead unit's level, inheriting the dead unit's facing
    /// and scattered within its radius.
    pub(in crate::fight) fn summon_by_technology(
        &mut self,
        dead_id: u64,
        summon: crate::layout::DeadSummonOnDeath,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let dead = &self.actors[&dead_id];
        let team = dead.placement.team;
        let facing = dead.body_rotation_q32;
        let (type_id, count) = (summon.unit_type_id, summon.count);
        let key = (team, type_id, summon.level);
        let Some(made) = self.support.death_summons.get(&key).cloned() else {
            return Err(self.unprepared(team, &format!(
                "unit {dead_id} dies with a technology that has team {team} summon unit {type_id}"
            )));
        };
        self.summon_around(
            dead_id,
            (team, &made),
            i64::from(count),
            Some(facing),
            mechcore_mcfr::UnitOrigin::Produced {
                cause: mechcore_mcfr::ProductionCause::DeathSplit,
                parent_unit_id: dead_id,
            },
            events,
        )
    }

    /// Spawns `count` death summons around a dead unit, scattered within its
    /// integer radius by two RNG draws (x then z) and joining immediately.
    /// Buff-driven summons are marked parasitic and face their side's default
    /// direction; technology-driven summons inherit the dead unit's facing.
    fn summon_around(
        &mut self,
        dead_id: u64,
        (team, made): (u32, &crate::layout::DeathSummon),
        count: i64,
        facing: Option<i64>,
        origin: mechcore_mcfr::UnitOrigin,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let dead = &self.actors[&dead_id];
        let radius_q32 = space_to_q32(dead.rules.collision_radius());
        let (centre_x_q32, centre_z_q32) = (dead.x_q32, dead.z_q32);
        let span = i32::try_from((radius_q32 >> 32) * 100)
            .map_err(|_| Error::new("a dead unit's radius exceeds i32"))?;
        for _ in 0..count {
            let mut position = (centre_x_q32, centre_z_q32);
            for axis in [&mut position.0, &mut position.1] {
                let draw = self.side_random(team)?.next_in_range(span);
                *axis = axis.saturating_add(hundredths(draw));
            }
            let mut actor = self.make_parasite(made, position, origin, events);
            if let Some(facing) = facing {
                actor.parasitic = false;
                actor.face(facing);
            }
            let unit_id = actor.placement.unit_id;
            self.join(actor)?;
            self.plant(unit_id);
            // It joins after this tick's updates: its clock reads its
            // interval until its first.
            self.actors
                .get_mut(&unit_id)
                .expect("the summon has just joined")
                .skills
                .hold_attack_clocks();
        }
        Ok(())
    }

    /// Constructs a parasitic summon's unit placement without a native
    /// formation.
    fn make_parasite(
        &mut self,
        made: &crate::layout::DeathSummon,
        (x_q32, z_q32): (i64, i64),
        origin: mechcore_mcfr::UnitOrigin,
        events: &mut Vec<Event>,
    ) -> Actor {
        let unit_id = self.ids.next_unit;
        self.ids.next_unit += 1;
        let placement = Placement {
            unit_id,
            formation_id: 0,
            record_origin: None,
            world_x: q32_to_space_rounded(x_q32),
            world_z: q32_to_space_rounded(z_q32),
            ..made.placement.clone()
        };
        let mut actor = Actor::at_generated_position(placement, made.rules.clone(), x_q32, z_q32);
        actor.summoned = true;
        actor.parasitic = true;
        self.rvo.added_units.push(unit_id);
        // Register its RVO agent immediately; the next KD-tree build sees its
        // initial position as zero and it remains stationary until its first
        // movement tick preceding an RVO solve assigns velocity.
        actor.motion.rvo_new_agent = true;
        actor.motion.next_max_speed_q32 = 0;
        actor.target_query_alive = false;
        let source = self.record_joiner(&actor, origin);
        events.push(event(
            Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
            Some(source),
            Some(actor.placement.team),
            None,
            EventPayload::UnitCreated {
                team_id: actor.placement.team,
                unit_type_id: actor.rules.unit_type_id,
                position: QVec3 {
                    x: x_q32,
                    y: space_to_q32(unit_height(actor.domain)),
                    z: z_q32,
                },
            },
        ));
        actor
    }

    /// Deals air-drop impact damage equal to the summon's current life to
    /// every unit of either side within its edge, without a source attacker,
    /// then deducts the total damage dealt (capped at current life) directly
    /// from the summon without damage-taken rates.
    fn drop_damage(&mut self, unit_id: u64, events: &mut Vec<Event>) -> Result<()> {
        let actor = &self.actors[&unit_id];
        let team = actor.placement.team;
        let mechcore_mcfr::UnitOrigin::Summon { skill_id } =
            self.manifest.units[usize::try_from(unit_id - 1).expect("unit index")].origin
        else {
            return Err(Error::new(
                "airdrop unit must originate from a battle skill",
            ));
        };
        let cause = Some(ObjectRef::new(ObjectKind::BattleSkill, skill_id));
        let hit = DamageHit {
            cause,
            // `PerformAirDropDamage` turns `IsInterceptByAdvancedEnergyShield`
            // off.
            intercept_shields: false,
            provider: Provider::SupportUnit,
            ..DamageHit::unowned(
                team,
                actor.life,
                (actor.x_q32, actor.z_q32),
                0,
                actor.rules.collision_radius(),
            )
        };
        let struck = self.perform_damage(hit, events)?;
        let total = struck.lost;
        self.record_ends(struck.ends, events);
        if total <= 0 {
            return Ok(());
        }
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("the summon was just let in");
        // Direct self-damage bypasses shields, damage-taken rates, and hit
        // callbacks.
        let lost = total.min(actor.life);
        actor.life -= lost;
        if lost > 0 {
            actor.last_damage_source = Some((cause, team));
        }
        let death = (actor.life == 0).then(|| QVec3 {
            x: actor.x_q32,
            y: space_to_q32(unit_height(actor.domain)),
            z: actor.z_q32,
        });
        if lost > 0 {
            self.on_life_change(unit_id, events)?;
        }
        // A summon killed by its own air drop dies without killer credit.
        let unit = FightActorRef::Unit(unit_id);
        if death.is_some() {
            self.on_actor_dead(unit_id);
        }
        // CalculateHitActorDamage reports the owner's self-hit to ExpSystem
        // as well: a lethal landing shares its experience with the enemy.
        self.count_experience(None, team, unit, death.is_some())?;
        self.count_kill(None, unit, death.is_some())?;
        self.count_self_hit(unit_id, total)?;
        events.push(event(
            None,
            cause,
            Some(team),
            Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
            EventPayload::Damage {
                amount: i32::try_from(lost).map_err(|_| Error::new("damage exceeds i32"))?,
                skill_slot: None,
            },
        ));
        if let Some(position) = death {
            self.record_ends(vec![(unit, position)], events);
        }
        Ok(())
    }
}

/// Rotates `(x, 0, z)` by `angle` around `+Y` (`axis_y = 1`) or `-Y` (`-1`)
/// in Q32.32 fixed-point via half-angle quaternion expansion.
pub(in crate::fight) fn turn_about_vertical(
    angle_q32: i64,
    axis_y: i64,
    x: i64,
    z: i64,
) -> (i64, i64) {
    let half = q32_div(q32_mul(angle_q32, DEG_TO_RAD), 2 << 32);
    let qy = q32_mul(axis_y, q32_sin(half));
    let w = q32_sin(half.saturating_add(QUARTER_TURN));
    let y2 = qy.saturating_mul(2);
    let yy = q32_mul(qy, y2);
    let wy = q32_mul(w, y2);
    let one = 1_i64 << 32;
    (
        q32_mul(x, one - yy) + q32_mul(z, wy),
        q32_mul(x, -wy) + q32_mul(z, one - yy),
    )
}

/// Converts an integer draw in hundredths of a metre to Q32.32 metres via
/// nearest-rounding Q32.32 division (`draw / 100`).
fn hundredths(draw: i32) -> i64 {
    let scaled = i64::from(draw) << 32;
    let half = if scaled < 0 { -50 } else { 50 };
    (scaled + half) / 100
}

/// The placement of a unit a production line makes: its side, its ids, its
/// level and where it stands, and what its line passes on of its loadout.
fn summon_placement(
    creator: &Creator,
    team: u32,
    unit_id: u64,
    level: i64,
    (x_q32, z_q32): (i64, i64),
) -> Placement {
    Placement {
        team,
        unit_id,
        formation_id: 0,
        formation_index: -1,
        type_name: creator.summon.rules.type_name.clone(),
        record_origin: None,
        world_x: q32_to_space_rounded(x_q32),
        world_z: q32_to_space_rounded(z_q32),
        rotation: if team == 0 { 0 } else { 180_000 },
        rotated: false,
        level,
        exp: 0,
        experience_rate: crate::data::ExperienceRate::default(),
        unit_experience_rate: crate::data::ExperienceRate::default(),
        effects: creator.summon.effects.clone(),
        productions: creator.summon.productions.clone(),
        travelling: false,
        surfacing: None,
    }
}
