//! Streaming [`AnnotatedFrameSink`] builder projecting canonical [`TickFrame`]s
//! and authoritative [`TickAnnotations`] into a v3 [`Timeline`].
//!
//! Converts per-tick world snapshots, events, authoritative single-tick
//! annotations, optional identity deltas, terminal identities, and settlement
//! into entity-oriented tracks and sparse spans in a single pass without
//! retaining full frame history or reverse-engineering simulation state machines.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::ControlFlow;

use mechcore_document::{CompiledCatalog, Layout};
use mechcore_frame::{
    AbortReason, AnnotatedFrameSink, AnnotatedTick, BuffDataKind, BuffDataRef, BuffState,
    BuildingIdentity, BuildingKind, BuildingState, ControlState, DamageStatistics, Domain, Event,
    EventPayload, FormationIdentity, FormationState, FrameHeader, Identities, IdentityDelta,
    IdentityDeltaTracker, LiveUnitState, MotionState, ObjectKind, ObjectRef, PersonalShieldState,
    Producer, ProductionCause, ProductionLineState, ProjectileState, QVec3, RebirthAction,
    RebirthState, RecorderKind, Settlement, ShieldOrigin, ShieldRoundPolicy, ShieldSourceKind,
    ShieldState, SkillIdentity, TerrainOrigin, TerrainState, TickAnnotations, TransitionEvents,
    UnitIdentity, UnitOrigin, Visibility, WorldSnapshot,
    annotations::{LocomotionAnnotation, LocomotionKind, UnitSkillBinding},
};
use mechcore_modpack::pack_rules::UnitDomain;

use super::deployment::deployments_with;
use super::keys::{BuffKeyTable, production_source_key};
use super::skills::{
    SkillSlotMeta, SweepStroke, UnitSkillTracker, build_skill_slot_metas, collect_emp_buff_ids,
    ensure_observed_slots,
};
use super::{
    BuffSpan, Building, BuildingCategory, ControlSpan, Core, CustomStateSpan, Deployment, Field,
    FollowTargetSpan, FormationTrack, Locomotion, LocomotionTransition, LocomotionTransitionKind,
    MARGIN, PersonalShieldTrack, ProductionLineTrack, Projectile, Rebirth, RebirthSpan, SCHEMA,
    SCHEMA_VERSION, ScoreSource, Shield, StatisticTrack, TICKS_PER_SECOND, TargetSpan, TeamSpan,
    Terrain, TerrainFrame, TerrainShape, TickSpan, Timeline, TimelineEvent, TimelineEventPayload,
    Track, Unit, UnitSpan, WeaponRotationTrack, centimetres, centimetres3, deployment_regions,
    scaled, tenths_of_a_degree, terrain_grid, unit_kind_with,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SinkState {
    Ready,
    Streaming,
    Poisoned,
}

#[derive(Clone, Copy)]
struct TerminalSurvivor {
    unit_id: u64,
    unit_type_id: u32,
    team_id: u32,
    original_team_id: u32,
    rebirth_count: u32,
    position: QVec3,
}

/// Single-pass [`AnnotatedFrameSink`] projecting a live simulation annotated
/// frame stream into a pure `S(0)`-based v3 [`Timeline`].
///
/// `on_start` validates header metadata, `on_tick` accumulates entity tracks,
/// spans, events, and authoritative [`TickAnnotations`] in a single pass,
/// optional `on_identity_delta` eagerly enriches entity metadata, and
/// `on_finish` resolves authoritative terminal identities, deployments,
/// settlement damage, and survivor score attribution.
pub struct TimelineBuilder<'a> {
    catalog: &'a CompiledCatalog,
    warnings: Option<&'a mut Vec<String>>,
    state: SinkState,
    producer: Option<Producer>,
    game_build: Option<String>,
    layout: Option<Layout>,
    last_tick: Option<u32>,
    delta_tracker: IdentityDeltaTracker,
    building_ids: HashMap<u64, BuildingIdentityEntry>,
    missile_ids: HashMap<u64, i32>,
    shield_ids: HashMap<u64, ShieldOrigin>,
    terrain_ids: HashMap<u64, TerrainOrigin>,
    skill_ids: HashMap<u64, SkillIdentity>,
    formation_ids: HashMap<u64, FormationIdentity>,
    units: BTreeMap<u64, UnitBuilder>,
    pending_unit_skills: HashMap<u64, UnitSkillBinding>,
    rebirths: BTreeMap<u64, RebirthBuilder>,
    buildings: BTreeMap<u64, BuildingBuilder>,
    projectiles: BTreeMap<u64, ProjectileBuilder>,
    shields: BTreeMap<u64, ShieldBuilder>,
    terrains: BTreeMap<u64, Terrain>,
    formations: BTreeMap<u64, FormationBuilder>,
    statistics: BTreeMap<(u32, RecorderKind, u64), StatisticBuilder>,
    events: Vec<TimelineEvent>,
    /// Indices in `self.events` for `BattleSkillResolved` events awaiting
    /// authoritative `Identities.skills` resolution in `on_finish`.
    unresolved_skill_events: Vec<usize>,
    reach: (i64, i64),
    /// Each unit's skills' splash radius in centimetres as of the current tick.
    splashes: BTreeMap<(u64, u16), i64>,
    /// Projectile release metadata captured from `ProjectileReleased` events.
    projectile_releases: HashMap<u64, ProjectileReleaseMeta>,
    /// Catalog `BuffDataKind::Buff` IDs whose `disable_technology` flag is true.
    emp_buff_ids: HashSet<u32>,
    /// Catalog lookup table resolving buff/technology IDs to semantic keys.
    buff_keys: BuffKeyTable,
    /// Active live units from the latest tick for terminal survivor score attribution.
    last_survivors: Vec<TerminalSurvivor>,
    /// Formations observed on the latest tick for terminal settlement validation.
    last_formations: Vec<FormationState>,
}

#[derive(Clone)]
struct BuildingIdentityEntry {
    category: BuildingCategory,
    name: String,
    group: Option<i32>,
    recorder_id: Option<u64>,
}

impl BuildingIdentityEntry {
    fn from_identity(b: &BuildingIdentity) -> Self {
        let (category, group, recorder_id) = match b.kind {
            BuildingKind::Tower => (BuildingCategory::Tower, None, None),
            BuildingKind::Construction {
                construction_index,
                recorder_id,
            } => (
                BuildingCategory::Construction,
                Some(construction_index),
                Some(recorder_id),
            ),
            BuildingKind::Interceptor { contraption_index } => {
                (BuildingCategory::Interceptor, Some(contraption_index), None)
            }
        };
        Self {
            category,
            name: b.name.clone(),
            group,
            recorder_id,
        }
    }
}

#[derive(Clone, Copy)]
struct ProjectileReleaseMeta {
    fired_tick: u32,
    skill_slot: Option<u16>,
    weapon_index: Option<i32>,
}

impl<'a> TimelineBuilder<'a> {
    /// Creates an unstarted [`TimelineBuilder`] bound to `catalog` and `layout`.
    #[must_use]
    pub fn new(catalog: &'a CompiledCatalog, layout: Layout) -> Self {
        let emp_buff_ids = collect_emp_buff_ids(catalog);
        let buff_keys = BuffKeyTable::from_catalog(catalog);
        Self {
            catalog,
            warnings: None,
            state: SinkState::Ready,
            producer: None,
            game_build: None,
            layout: Some(layout.normalized()),
            last_tick: None,
            delta_tracker: IdentityDeltaTracker::default(),
            building_ids: HashMap::new(),
            missile_ids: HashMap::new(),
            shield_ids: HashMap::new(),
            terrain_ids: HashMap::new(),
            skill_ids: HashMap::new(),
            formation_ids: HashMap::new(),
            units: BTreeMap::new(),
            pending_unit_skills: HashMap::new(),
            rebirths: BTreeMap::new(),
            buildings: BTreeMap::new(),
            projectiles: BTreeMap::new(),
            shields: BTreeMap::new(),
            terrains: BTreeMap::new(),
            formations: BTreeMap::new(),
            statistics: BTreeMap::new(),
            events: Vec::new(),
            unresolved_skill_events: Vec::new(),
            reach: (0, 0),
            splashes: BTreeMap::new(),
            projectile_releases: HashMap::new(),
            emp_buff_ids,
            buff_keys,
            last_survivors: Vec::new(),
            last_formations: Vec::new(),
        }
    }

    /// Attaches an optional sink for non-fatal timeline attribution warnings
    /// (such as degraded survivor score attribution).
    #[must_use]
    pub const fn with_warnings(mut self, warnings: &'a mut Vec<String>) -> Self {
        self.warnings = Some(warnings);
        self
    }

    fn reach(&mut self, x: i64, z: i64) {
        self.reach = (self.reach.0.max(x.abs()), self.reach.1.max(z.abs()));
    }

    fn apply_identity_delta(&mut self, delta: &IdentityDelta) -> mechcore_frame::Result<()> {
        let catalog = self.catalog;

        for b in &delta.buildings {
            let entry = BuildingIdentityEntry::from_identity(b);
            for &id in &b.members {
                self.building_ids.insert(id, entry.clone());
                if let Some(builder) = self.buildings.get_mut(&id) {
                    builder.apply_identity(&entry);
                }
            }
        }
        let missile_kind = (!delta.missiles.is_empty())
            .then(|| missile_contraption_kind(catalog))
            .flatten();
        for m in &delta.missiles {
            self.missile_ids
                .insert(m.projectile_id, m.contraption_index);
            if let Some(builder) = self.projectiles.get_mut(&m.projectile_id) {
                builder.apply_missile(m.contraption_index, missile_kind.clone());
            }
        }
        for s in &delta.shields {
            self.shield_ids.insert(s.shield_id, s.source);
            if let Some(builder) = self.shields.get_mut(&s.shield_id) {
                builder.apply_origin(s.source);
            }
        }
        for t in &delta.terrains {
            self.terrain_ids.insert(t.terrain_id, t.origin);
            if let Some(terrain) = self.terrains.get_mut(&t.terrain_id) {
                terrain.origin = t.origin;
            }
        }
        for sk in &delta.skills {
            self.skill_ids.insert(sk.skill_id, sk.clone());
        }
        for f in &delta.formations {
            self.formation_ids.insert(f.formation_id, f.clone());
            if let Some(builder) = self.formations.get_mut(&f.formation_id) {
                builder.apply_identity(f);
            }
        }
        for u in &delta.units {
            if let Some(builder) = self.units.get_mut(&u.unit_id) {
                builder.apply_identity(u);
            } else {
                let mut builder = UnitBuilder::from_identity(catalog, u);
                if let Some(binding) = self.pending_unit_skills.remove(&u.unit_id) {
                    let _ = builder.apply_skill_binding(catalog, &binding)?;
                }
                self.units.insert(u.unit_id, builder);
            }
        }
        Ok(())
    }

    fn remap_unit_slots(&mut self, unit_id: u64, remap: &HashMap<u16, u16>) {
        if remap.is_empty() {
            return;
        }
        let map_slot = |slot: u16| remap.get(&slot).copied().unwrap_or(slot);
        let moved_splashes: Vec<(u16, i64)> = self
            .splashes
            .iter()
            .filter_map(|(&(uid, slot), &splash)| (uid == unit_id).then_some((slot, splash)))
            .collect();
        for &(old_slot, _) in &moved_splashes {
            self.splashes.remove(&(unit_id, old_slot));
        }
        for (old_slot, splash) in moved_splashes {
            self.splashes.insert((unit_id, map_slot(old_slot)), splash);
        }
        let unit_ref = Some(ObjectRef::new(ObjectKind::Unit, unit_id));
        for event in &mut self.events {
            if event.source != unit_ref {
                continue;
            }
            match &mut event.payload {
                TimelineEventPayload::Damage { skill_slot, .. }
                | TimelineEventPayload::ProjectileReleased { skill_slot, .. } => {
                    if let Some(slot) = skill_slot.as_mut() {
                        *slot = map_slot(*slot);
                    }
                }
                _ => {}
            }
        }
        for (proj_id, meta) in &mut self.projectile_releases {
            if self
                .projectiles
                .get(proj_id)
                .is_some_and(|proj| proj.owner == unit_ref)
                && let Some(slot) = meta.skill_slot.as_mut()
            {
                *slot = map_slot(*slot);
            }
        }
    }

    fn ingest_annotated_tick(
        &mut self,
        tick: u32,
        state: &WorldSnapshot,
        events: &TransitionEvents,
        annotations: &TickAnnotations,
    ) -> mechcore_frame::Result<()> {
        let tick_event_start = self.events.len();
        let mut alive_units = HashSet::with_capacity(state.live_units.len());

        // Apply authoritative skill bindings BEFORE ingesting live snapshots so
        // deferred-slot renumbering remaps prior skill tracks prior to reading
        // the new flat slot indices in `state.live_units`.
        let catalog = self.catalog;
        for binding in &annotations.unit_skills {
            super::skills::validate_skill_binding(binding)?;
            if let Some(unit) = self.units.get_mut(&binding.unit_id) {
                let remap = unit.apply_skill_binding(catalog, binding)?;
                self.remap_unit_slots(binding.unit_id, &remap);
            } else {
                self.pending_unit_skills
                    .insert(binding.unit_id, binding.clone());
            }
        }

        self.last_formations.clone_from(&state.formations);
        self.last_survivors.clear();
        for unit in &state.live_units {
            if unit.active && unit.life.current > 0 {
                self.last_survivors.push(TerminalSurvivor {
                    unit_id: unit.unit_id,
                    unit_type_id: unit.unit_type_id,
                    team_id: unit.team_id,
                    original_team_id: unit.original_team_id,
                    rebirth_count: unit.rebirth_count,
                    position: unit.position,
                });
            }
        }

        for unit in &state.live_units {
            alive_units.insert(unit.unit_id);
            self.ingest_unit(tick, unit)?;
        }
        for rebirth in &state.rebirths {
            self.ingest_rebirth(tick, rebirth);
        }
        for building in &state.buildings {
            self.ingest_building(tick, building);
        }
        for projectile in &state.projectiles {
            self.ingest_projectile(tick, projectile);
        }
        for shield in &state.shields {
            self.ingest_shield(tick, shield);
        }
        for terrain in &state.terrains {
            self.ingest_terrain(tick, terrain);
        }
        for formation in &state.formations {
            self.ingest_formation(tick, formation);
        }
        for stat in &state.statistics {
            self.ingest_statistic(tick, stat);
        }

        for (ordinal, event) in events.events.iter().enumerate() {
            let ordinal = u32::try_from(ordinal).unwrap_or(u32::MAX);
            self.ingest_event(tick, ordinal, event);
        }

        self.ingest_annotations(tick, tick_event_start, &alive_units, state, annotations)?;

        // Close open skill/buff/control/behavior/locomotion state for units not
        // present in this tick's live snapshot (after events and annotations, so
        // mutual kills, sweeps, and locomotion endings land cleanly first).
        for (&unit_id, builder) in &mut self.units {
            if !alive_units.contains(&unit_id) {
                builder.on_absent(tick);
            }
        }
        Ok(())
    }

    fn ingest_annotations(
        &mut self,
        tick: u32,
        tick_event_start: usize,
        alive_units: &HashSet<u64>,
        state: &WorldSnapshot,
        annotations: &TickAnnotations,
    ) -> mechcore_frame::Result<()> {
        for entry in &annotations.locomotion {
            match *entry {
                LocomotionAnnotation::Started {
                    unit_id,
                    kind,
                    duration_ticks,
                } => {
                    if let Some(unit) = self.units.get_mut(&unit_id) {
                        let mapped = match kind {
                            LocomotionKind::Enter => LocomotionTransitionKind::Enter,
                            LocomotionKind::Exit => LocomotionTransitionKind::Exit,
                        };
                        unit.on_locomotion_started(tick, mapped, duration_ticks);
                    }
                }
                LocomotionAnnotation::DurationUpdated {
                    unit_id,
                    duration_ticks,
                } => {
                    if let Some(unit) = self.units.get_mut(&unit_id) {
                        unit.on_locomotion_duration_updated(duration_ticks);
                    }
                }
                LocomotionAnnotation::Ended { unit_id, .. } => {
                    if let Some(unit) = self.units.get_mut(&unit_id) {
                        unit.on_locomotion_ended(tick);
                    }
                }
            }
        }
        for entry in &annotations.behavior_states {
            if alive_units.contains(&entry.unit_id)
                && let Some(unit) = self.units.get_mut(&entry.unit_id)
            {
                unit.on_behavior_state(tick, &entry.machine, &entry.state, entry.timer_ticks);
            }
        }
        for sweep in &annotations.sweeps {
            if let Some(unit) = self.units.get_mut(&sweep.unit_id) {
                if unit.has_authoritative_binding && usize::from(sweep.slot) >= unit.skills.len() {
                    return Err(mechcore_frame::Error::invalid(format!(
                        "unit {} sweep annotation references slot {} outside authoritative binding of {} slot(s)",
                        sweep.unit_id,
                        sweep.slot,
                        unit.skills.len()
                    )));
                }
                unit.skill_tracker
                    .on_sweep(tick, sweep.slot, SweepStroke::from(sweep));
            }
        }
        for det in &annotations.death_detonations {
            let subject = Some(ObjectRef::new(ObjectKind::Unit, det.unit_id));
            for event in &mut self.events[tick_event_start..] {
                if event.subject == subject
                    && let TimelineEventPayload::UnitDied {
                        explosion_radius, ..
                    } = &mut event.payload
                {
                    *explosion_radius = Some(det.radius_cm);
                }
            }
        }
        for p in &annotations.preemptions {
            if alive_units.contains(&p.unit_id)
                && let Some(unit) = self.units.get_mut(&p.unit_id)
            {
                if unit.has_authoritative_binding && usize::from(p.slot) >= unit.skills.len() {
                    return Err(mechcore_frame::Error::invalid(format!(
                        "unit {} preemption annotation references slot {} outside authoritative binding of {} slot(s)",
                        p.unit_id,
                        p.slot,
                        unit.skills.len()
                    )));
                }
                let live_skills = state
                    .live_units
                    .binary_search_by_key(&p.unit_id, |u| u.unit_id)
                    .ok()
                    .map_or(&[][..], |idx| state.live_units[idx].skills.as_slice());
                let skill_key = unit
                    .skills
                    .iter()
                    .find(|s| s.slot == p.slot)
                    .map_or_else(|| format!("slot_{}", p.slot), |s| s.skill_key.clone());
                unit.skill_tracker.on_preemption(
                    tick,
                    p.slot,
                    skill_key,
                    p.duration_ticks,
                    live_skills,
                );
            }
        }
        Ok(())
    }

    fn ingest_unit(&mut self, tick: u32, state: &LiveUnitState) -> mechcore_frame::Result<()> {
        let position = centimetres3(state.position);
        self.reach(position.0, position.2);
        for skill in &state.skills {
            let splash = skill
                .enabled
                .as_ref()
                .map_or(0, |enabled| centimetres(enabled.splash_range));
            self.splashes
                .insert((state.unit_id, skill.skill_slot), splash);
        }
        let tech_disabled = state
            .buffs
            .iter()
            .any(|b| b.data.kind == BuffDataKind::Buff && self.emp_buff_ids.contains(&b.data.id));
        let catalog = self.catalog;
        let pending = self.pending_unit_skills.remove(&state.unit_id);
        let unit = self
            .units
            .entry(state.unit_id)
            .or_insert_with(|| UnitBuilder::fallback_from_state(catalog, state));
        if let Some(binding) = pending {
            let _ = unit.apply_skill_binding(catalog, &binding)?;
        }
        if unit.has_authoritative_binding {
            for observed in &state.skills {
                if usize::from(observed.skill_slot) >= unit.skills.len() {
                    return Err(mechcore_frame::Error::invalid(format!(
                        "unit {} observed skill slot {} outside authoritative binding of {} slot(s)",
                        state.unit_id,
                        observed.skill_slot,
                        unit.skills.len()
                    )));
                }
            }
        } else {
            ensure_observed_slots(&mut unit.skills, &state.skills);
        }
        unit.push(
            catalog,
            &self.buff_keys,
            tick,
            state,
            position,
            tech_disabled,
        );
        Ok(())
    }

    fn ingest_rebirth(&mut self, tick: u32, state: &RebirthState) {
        let pos = centimetres3(state.position);
        self.reach(pos.0, pos.2);
        let rebirth = self
            .rebirths
            .entry(state.unit_id)
            .or_insert_with(|| RebirthBuilder::new(state.unit_id));
        rebirth.push(tick, state, pos);
    }

    fn ingest_building(&mut self, tick: u32, state: &BuildingState) {
        let pos = centimetres3(state.position);
        self.reach(pos.0, pos.2);
        let identity = self.building_ids.get(&state.building_id);
        let catalog = self.catalog;
        let building = self
            .buildings
            .entry(state.building_id)
            .or_insert_with(|| BuildingBuilder::new(catalog, tick, state, pos, identity));
        building.push(tick, state);
    }

    fn ingest_projectile(&mut self, tick: u32, state: &ProjectileState) {
        let pos = centimetres3(state.position);
        let target_pos = centimetres3(state.cached_target_position);
        let missile_contraption = self.missile_ids.get(&state.projectile_id).copied();
        let missile_kind = missile_contraption.and_then(|_| missile_contraption_kind(self.catalog));
        let projectile = self
            .projectiles
            .entry(state.projectile_id)
            .or_insert_with(|| {
                ProjectileBuilder::new(tick, state, missile_contraption, missile_kind)
            });
        projectile.push(tick, state, pos, target_pos);
    }

    fn ingest_shield(&mut self, tick: u32, state: &ShieldState) {
        let (x, _, z) = centimetres3(state.position);
        let origin = self
            .shield_ids
            .get(&state.shield_id)
            .copied()
            .unwrap_or_else(|| fallback_shield_origin(state));
        let shield = self
            .shields
            .entry(state.shield_id)
            .or_insert_with(|| ShieldBuilder::new(tick, state, origin));
        shield.push(tick, state, x, z);
    }

    fn ingest_terrain(&mut self, tick: u32, state: &TerrainState) {
        let (x, _, z) = centimetres3(state.position);
        let radius = centimetres(state.radius);
        self.reach(x.abs() + radius, z.abs() + radius);
        let shape = TerrainShape {
            kind: state.terrain_type,
            x,
            z,
            radius,
            grid: state.grid.as_ref().map(terrain_grid),
        };
        let origin = self.terrain_ids.get(&state.terrain_id).copied().unwrap_or(
            TerrainOrigin::StandingOil {
                layout_ordinal: 0,
                sub_index: 0,
            },
        );
        let terrain = self
            .terrains
            .entry(state.terrain_id)
            .or_insert_with(|| Terrain {
                id: state.terrain_id,
                team: state.team_id,
                origin,
                remaining_rounds: state.remaining_rounds,
                lifetime_ticks: state.logic_lifetime.map(|life| life.limit),
                frames: Vec::new(),
            });
        if terrain.lifetime_ticks.is_none() {
            terrain.lifetime_ticks = state.logic_lifetime.map(|life| life.limit);
        }
        if let Some(last) = terrain.frames.last_mut()
            && last.to + 1 == tick
            && last.shape == shape
        {
            last.to = tick;
        } else {
            terrain.frames.push(TerrainFrame {
                from: tick,
                to: tick,
                shape,
            });
        }
    }

    fn ingest_formation(&mut self, tick: u32, state: &FormationState) {
        let identity = self.formation_ids.get(&state.formation_id);
        let catalog = self.catalog;
        let formation = self
            .formations
            .entry(state.formation_id)
            .or_insert_with(|| FormationBuilder::new(catalog, tick, state, identity, 0));
        formation.push(tick, state);
    }

    fn ingest_statistic(&mut self, tick: u32, state: &DamageStatistics) {
        let key = (state.team_id, state.recorder, state.recorder_id);
        let entry = self
            .statistics
            .entry(key)
            .or_insert_with(|| StatisticBuilder::new(tick, state));
        entry.push(tick, state);
    }

    fn splash(&self, source: Option<ObjectRef>, slot: Option<u16>) -> Option<i64> {
        let source = source.filter(|source| source.kind == ObjectKind::Unit)?;
        let splash = *self.splashes.get(&(source.id, slot?))?;
        (splash > 0).then_some(splash)
    }

    fn ingest_event(&mut self, tick: u32, ordinal: u32, event: &Event) {
        let event_index = self.events.len();
        let payload = self.convert_event_payload(tick, event_index, event);
        self.events.push(TimelineEvent {
            tick,
            ordinal,
            subject: event.subject,
            source: event.source,
            source_team: event.source_team_id,
            target: event.target,
            payload,
        });
    }

    fn convert_event_payload(
        &mut self,
        tick: u32,
        event_index: usize,
        event: &Event,
    ) -> TimelineEventPayload {
        match &event.payload {
            &EventPayload::ProjectileReleased {
                skill_slot,
                weapon_index,
            } => self.on_projectile_released(tick, event, skill_slot, weapon_index),
            &EventPayload::Damage { amount, skill_slot } => {
                self.on_damage(tick, event, amount, skill_slot)
            }
            &EventPayload::BattleSkillResolved {
                position,
                radius,
                sub_index,
                interrupted_by,
            } => {
                let (x, y, z) = centimetres3(position);
                if let Some(skill) = event.subject.and_then(|o| self.skill_ids.get(&o.id)) {
                    TimelineEventPayload::BattleSkillResolved {
                        skill_id: skill.skill_id,
                        team: skill.team_id,
                        layout_ordinal: skill.layout_ordinal,
                        sub_index,
                        x,
                        y,
                        z,
                        radius: centimetres(radius),
                        interrupted_by,
                    }
                } else {
                    self.unresolved_skill_events.push(event_index);
                    TimelineEventPayload::BattleSkillResolved {
                        skill_id: event.subject.map_or(0, |o| o.id),
                        team: event.source_team_id.unwrap_or(0),
                        layout_ordinal: 0,
                        sub_index,
                        x,
                        y,
                        z,
                        radius: centimetres(radius),
                        interrupted_by,
                    }
                }
            }
            other => convert_stateless_event_payload(self.catalog, &self.buff_keys, other),
        }
    }

    fn on_projectile_released(
        &mut self,
        tick: u32,
        event: &Event,
        skill_slot: Option<u16>,
        weapon_index: Option<i32>,
    ) -> TimelineEventPayload {
        if let Some(proj) = event.subject {
            self.projectile_releases.insert(
                proj.id,
                ProjectileReleaseMeta {
                    fired_tick: tick,
                    skill_slot,
                    weapon_index,
                },
            );
        }
        if let (Some(src), Some(slot)) = (event.source, skill_slot)
            && src.kind == ObjectKind::Unit
            && let Some(unit) = self.units.get_mut(&src.id)
        {
            unit.skill_tracker.on_impact(tick, slot);
        }
        TimelineEventPayload::ProjectileReleased {
            skill_slot,
            weapon_index,
            splash: self.splash(event.source, skill_slot),
        }
    }

    fn on_damage(
        &mut self,
        tick: u32,
        event: &Event,
        amount: i32,
        skill_slot: Option<u16>,
    ) -> TimelineEventPayload {
        let is_direct = event.subject.is_none();
        if is_direct
            && let (Some(src), Some(slot)) = (event.source, skill_slot)
            && src.kind == ObjectKind::Unit
            && let Some(unit) = self.units.get_mut(&src.id)
        {
            unit.skill_tracker.on_impact(tick, slot);
        }
        TimelineEventPayload::Damage {
            amount,
            skill_slot,
            splash: is_direct
                .then(|| self.splash(event.source, skill_slot))
                .flatten(),
        }
    }

    fn apply_terminal_unit_identities(
        &mut self,
        identities: &Identities,
    ) -> mechcore_frame::Result<()> {
        let catalog = self.catalog;
        let unit_ids: HashSet<u64> = identities.units.iter().map(|u| u.unit_id).collect();
        for &id in self
            .units
            .keys()
            .chain(self.rebirths.keys())
            .chain(self.pending_unit_skills.keys())
        {
            if !unit_ids.contains(&id) {
                return Err(mechcore_frame::Error::invalid(format!(
                    "terminal identities missing observed unit {id}"
                )));
            }
        }
        for identity in &identities.units {
            if let Some(unit) = self.units.get_mut(&identity.unit_id) {
                unit.apply_identity(identity);
            } else {
                let mut builder = UnitBuilder::from_identity(catalog, identity);
                if let Some(binding) = self.pending_unit_skills.remove(&identity.unit_id) {
                    let _ = builder.apply_skill_binding(catalog, &binding)?;
                }
                self.units.insert(identity.unit_id, builder);
            }
        }
        Ok(())
    }

    fn apply_terminal_identities(
        &mut self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<()> {
        let catalog = self.catalog;
        self.apply_terminal_unit_identities(identities)?;

        let mut building_ids = HashMap::new();
        for b in &identities.buildings {
            let entry = BuildingIdentityEntry::from_identity(b);
            for &id in &b.members {
                building_ids.insert(id, entry.clone());
            }
        }
        for (&id, building) in &mut self.buildings {
            let entry = building_ids.get(&id).ok_or_else(|| {
                mechcore_frame::Error::invalid(format!(
                    "terminal identities missing observed building {id}"
                ))
            })?;
            building.apply_identity(entry);
        }

        let missile_ids: HashMap<u64, i32> = identities
            .missiles
            .iter()
            .map(|m| (m.projectile_id, m.contraption_index))
            .collect();
        let missile_kind = (!missile_ids.is_empty())
            .then(|| missile_contraption_kind(catalog))
            .flatten();
        for (&id, projectile) in &mut self.projectiles {
            if let Some(&contraption_index) = missile_ids.get(&id) {
                projectile.apply_missile(contraption_index, missile_kind.clone());
            }
        }

        let shield_ids: HashMap<u64, ShieldOrigin> = identities
            .shields
            .iter()
            .map(|s| (s.shield_id, s.source))
            .collect();
        for (&id, shield) in &mut self.shields {
            let &origin = shield_ids.get(&id).ok_or_else(|| {
                mechcore_frame::Error::invalid(format!(
                    "terminal identities missing observed shield {id}"
                ))
            })?;
            shield.apply_origin(origin);
        }

        let terrain_ids: HashMap<u64, TerrainOrigin> = identities
            .terrains
            .iter()
            .map(|t| (t.terrain_id, t.origin))
            .collect();
        for (&id, terrain) in &mut self.terrains {
            let &origin = terrain_ids.get(&id).ok_or_else(|| {
                mechcore_frame::Error::invalid(format!(
                    "terminal identities missing observed terrain {id}"
                ))
            })?;
            terrain.origin = origin;
        }

        let settled_exp: HashMap<u64, i64> = settlement
            .formations
            .iter()
            .map(|f| (f.formation_id, settled_whole_exp(f.experience)))
            .collect();
        let formation_ids: HashMap<u64, &FormationIdentity> = identities
            .formations
            .iter()
            .map(|f| (f.formation_id, f))
            .collect();
        for (&id, formation) in &mut self.formations {
            let identity = formation_ids.get(&id).copied().ok_or_else(|| {
                mechcore_frame::Error::invalid(format!(
                    "terminal identities missing observed formation {id}"
                ))
            })?;
            formation.apply_identity(identity);
            if let Some(&settled) = settled_exp.get(&id) {
                formation.set_settled_experience(settled);
            }
        }
        Ok(())
    }

    fn resolve_skills_and_deployments(
        &mut self,
        identities: &Identities,
    ) -> mechcore_frame::Result<Vec<Deployment>> {
        let catalog = self.catalog;
        let layout = self
            .layout
            .as_ref()
            .ok_or_else(|| mechcore_frame::Error::invalid("timeline builder layout missing"))?;

        let skill_ids: HashMap<u64, &SkillIdentity> =
            identities.skills.iter().map(|s| (s.skill_id, s)).collect();
        for idx in std::mem::take(&mut self.unresolved_skill_events) {
            let event = &mut self.events[idx];
            let skill = event
                .subject
                .and_then(|o| skill_ids.get(&o.id).copied())
                .ok_or_else(|| mechcore_frame::Error::invalid("unidentified battle skill"))?;
            if let TimelineEventPayload::BattleSkillResolved {
                skill_id,
                team,
                layout_ordinal,
                ..
            } = &mut event.payload
            {
                *skill_id = skill.skill_id;
                *team = skill.team_id;
                *layout_ordinal = skill.layout_ordinal;
            }
        }

        let by_ordinal: HashMap<(u32, usize), &SkillIdentity> = identities
            .skills
            .iter()
            .filter_map(|s| {
                usize::try_from(s.layout_ordinal)
                    .ok()
                    .map(|ord| ((s.team_id, ord), s))
            })
            .collect();
        let mut deployments = Vec::new();
        for mut deployment in deployments_with(catalog, Some(layout)) {
            if let Some(skill) = by_ordinal.get(&(deployment.team, deployment.ordinal)) {
                deployment.skill_id = Some(skill.skill_id);
                deployment.trigger_tick = skill.trigger_tick;
            }
            self.reach = (
                self.reach
                    .0
                    .max((deployment.x0.abs() + deployment.radius).abs())
                    .max((deployment.x1.abs() + deployment.radius).abs()),
                self.reach
                    .1
                    .max((deployment.z0.abs() + deployment.radius).abs())
                    .max((deployment.z1.abs() + deployment.radius).abs()),
            );
            deployments.push(deployment);
        }
        deployments.sort_by_key(|d| (d.team, d.ordinal));
        Ok(deployments)
    }

    fn attribute_score_sources(
        &mut self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> Vec<ScoreSource> {
        match compute_score_sources(self.catalog, &self.last_survivors, identities, settlement) {
            Ok(sources) => sources,
            Err(reason) => {
                if let Some(warnings) = self.warnings.as_deref_mut() {
                    warnings.push(format!(
                        "cannot attribute settlement to survivors; showing team totals: {reason}"
                    ));
                }
                Vec::new()
            }
        }
    }

    fn resolve_identities_and_finish(
        mut self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<Timeline> {
        let catalog = self.catalog;
        let producer = self
            .producer
            .ok_or_else(|| mechcore_frame::Error::invalid("timeline builder producer missing"))?;
        let game_build = self
            .game_build
            .as_ref()
            .ok_or_else(|| mechcore_frame::Error::invalid("timeline builder game_build missing"))?
            .clone();

        self.apply_terminal_identities(identities, settlement)?;
        let deployments = self.resolve_skills_and_deployments(identities)?;

        let (layout_map, layout_slots, round) = {
            let layout_ref = self.layout.as_ref().expect("checked above");
            (
                layout_ref.map.clone(),
                layout_ref.team_slots().ok(),
                layout_ref.round,
            )
        };
        let active_map = catalog
            .resolve_1v1_physical_map(layout_map.as_deref(), layout_slots.as_ref())
            .map_err(mechcore_frame::Error::invalid)?;
        let regions = deployment_regions(&active_map);
        for region in &regions {
            self.reach = (
                self.reach.0.max(region.x0.abs()).max(region.x1.abs()),
                self.reach.1.max(region.z0.abs()).max(region.z1.abs()),
            );
        }

        let score_sources = self.attribute_score_sources(identities, settlement);
        let last_tick = self.last_tick.unwrap_or(0);
        let releases = &self.projectile_releases;

        let units: Vec<Unit> = self
            .units
            .into_values()
            .map(|u| u.finish(catalog, last_tick))
            .collect();

        let cores = [
            Core {
                seat: crate::Side::Blue,
                damage: settlement.teams[1].score,
            },
            Core {
                seat: crate::Side::Red,
                damage: settlement.teams[0].score,
            },
        ];

        Ok(Timeline {
            schema: SCHEMA,
            schema_version: SCHEMA_VERSION,
            game_build,
            producer: producer.as_str(),
            round,
            ticks: last_tick,
            ticks_per_second: TICKS_PER_SECOND,
            cores,
            score_sources,
            field: Field {
                half_width: self.reach.0 + MARGIN,
                half_depth: self.reach.1 + MARGIN,
            },
            regions,
            units,
            rebirths: self
                .rebirths
                .into_values()
                .map(RebirthBuilder::finish)
                .collect(),
            buildings: self
                .buildings
                .into_values()
                .map(BuildingBuilder::finish)
                .collect(),
            projectiles: self
                .projectiles
                .into_values()
                .map(|p| {
                    let release = releases.get(&p.id).copied();
                    p.finish(release)
                })
                .collect(),
            shields: self
                .shields
                .into_values()
                .map(ShieldBuilder::finish)
                .collect(),
            terrains: self.terrains.into_values().collect(),
            deployments,
            formations: self
                .formations
                .into_values()
                .map(FormationBuilder::finish)
                .collect(),
            statistics: self
                .statistics
                .into_values()
                .map(StatisticBuilder::finish)
                .collect(),
            events: self.events,
        })
    }
}

impl AnnotatedFrameSink for TimelineBuilder<'_> {
    type Output = Timeline;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        if self.state != SinkState::Ready {
            self.state = SinkState::Poisoned;
            return Err(mechcore_frame::Error::invalid(
                "AnnotatedFrameSink::on_start called on a started or poisoned TimelineBuilder",
            ));
        }
        self.state = SinkState::Poisoned;
        header.validate()?;
        self.catalog
            .require_build(Some(&header.game_build))
            .map_err(mechcore_frame::Error::invalid)?;
        if let Some(ref fingerprint) = header.pack_fingerprint
            && fingerprint != &self.catalog.fingerprint
        {
            return Err(mechcore_frame::Error::invalid(format!(
                "frame header pack fingerprint {fingerprint} does not match catalog fingerprint {}",
                self.catalog.fingerprint
            )));
        }
        self.producer = Some(header.producer);
        self.game_build = Some(header.game_build.clone());
        if let Some(layout) = self.layout.as_mut() {
            if layout.game_build != header.game_build {
                return Err(mechcore_frame::Error::invalid(format!(
                    "layout game_build {} does not match frame header game_build {}",
                    layout.game_build, header.game_build
                )));
            }
            if u32::try_from(layout.round).ok() != Some(header.context.combat_round) {
                return Err(mechcore_frame::Error::invalid(format!(
                    "layout round {} does not match frame header combat_round {}",
                    layout.round, header.context.combat_round
                )));
            }
            layout.seed = Some(header.context.match_seed);
        }
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_identity_delta(
        &mut self,
        tick: u32,
        delta: &IdentityDelta,
    ) -> mechcore_frame::Result<()> {
        if self.state != SinkState::Streaming {
            self.state = SinkState::Poisoned;
            return Err(mechcore_frame::Error::invalid(
                "TimelineBuilder::on_identity_delta requires streaming state",
            ));
        }
        self.state = SinkState::Poisoned;
        self.delta_tracker
            .record(tick, self.last_tick.unwrap_or(0), delta)?;
        self.apply_identity_delta(delta)?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_tick(&mut self, tick: AnnotatedTick<'_>) -> mechcore_frame::Result<ControlFlow<()>> {
        if self.state != SinkState::Streaming {
            self.state = SinkState::Poisoned;
            return Err(mechcore_frame::Error::invalid(
                "TimelineBuilder::on_tick requires streaming state",
            ));
        }
        self.state = SinkState::Poisoned;
        let expected = match self.last_tick {
            None => 0,
            Some(last) => last
                .checked_add(1)
                .ok_or_else(|| mechcore_frame::Error::invalid("tick count overflow"))?,
        };
        mechcore_frame::validate_tick_frame(tick.frame, expected)?;
        self.ingest_annotated_tick(
            tick.frame.tick,
            &tick.frame.state,
            &tick.frame.events,
            tick.annotations,
        )?;
        self.last_tick = Some(tick.frame.tick);
        self.state = SinkState::Streaming;
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<Timeline> {
        if self.state != SinkState::Streaming {
            return Err(mechcore_frame::Error::invalid(
                "TimelineBuilder::on_finish requires a streaming, unpoisoned sink",
            ));
        }
        if self.last_tick.is_none_or(|tick| tick < 1) {
            return Err(mechcore_frame::Error::invalid(
                "TimelineBuilder requires T(0) and at least T(1) before finish",
            ));
        }
        mechcore_frame::validate_settlement_formations(&self.last_formations, settlement)?;
        self.delta_tracker.verify_subset_of(identities)?;
        self.resolve_identities_and_finish(identities, settlement)
    }

    fn on_abort(mut self, _reason: AbortReason) {
        self.state = SinkState::Poisoned;
        self.units.clear();
        self.events.clear();
    }
}

fn compute_score_sources(
    catalog: &CompiledCatalog,
    survivors: &[TerminalSurvivor],
    identities: &Identities,
    settlement: &Settlement,
) -> Result<Vec<ScoreSource>, String> {
    use mechcore_document::reactor_damage::Survivor;

    let levels: BTreeMap<u64, Option<i32>> = identities
        .units
        .iter()
        .filter(|u| matches!(u.origin, UnitOrigin::Deployed { .. }))
        .map(|u| {
            i32::try_from(u.level)
                .map(|level| (u.unit_id, Some(level)))
                .map_err(|_| "deployment level out of range".to_owned())
        })
        .collect::<Result<_, _>>()?;

    let mut sources = Vec::new();
    for unit in survivors {
        let level = levels.get(&unit.unit_id);
        let value = catalog.reactor_damage_score(Survivor {
            unit_type: unit.unit_type_id,
            level: level.copied().flatten(),
            support: level.is_none(),
            reborn: unit.rebirth_count > 0,
            team_changed: unit.team_id != unit.original_team_id,
        })?;
        if value > 0 {
            let cm = |v: i64| i64::try_from((i128::from(v) * 100 + (1 << 31)) >> 32).unwrap_or(0);
            sources.push(ScoreSource {
                unit: unit.unit_id,
                team: unit.team_id,
                score: value,
                x: cm(unit.position.x),
                y: cm(unit.position.y),
                z: cm(unit.position.z),
            });
        }
    }
    for team in [0, 1] {
        let total: i64 = sources
            .iter()
            .filter(|s| s.team == team)
            .map(|s| s.score)
            .sum();
        let recorded = i64::from(settlement.teams[team as usize].score);
        if total != recorded {
            return Err(format!(
                "team {team} survivor scores total {total}, settlement records {recorded}"
            ));
        }
    }
    sources.sort_by_key(|s| s.unit);
    Ok(sources)
}

#[derive(Clone, Copy)]
struct OpenLocomotion {
    kind: LocomotionTransitionKind,
    from: u32,
    duration: u32,
}

struct OpenBehaviorState {
    state: String,
    from: u32,
    to: u32,
    duration: Option<u32>,
}

struct UnitBuilder {
    id: u64,
    kind: String,
    level: u32,
    original_team: u32,
    origin: UnitOrigin,
    formation: Option<u64>,
    air: bool,
    saw_snapshot: bool,
    radius: i64,
    max_life: i32,
    has_authoritative_binding: bool,
    skills: Vec<SkillSlotMeta>,
    spans: Vec<UnitSpanBuilder>,
    teams: Vec<TeamSpan>,
    lock_targets: Vec<TargetSpan>,
    tech_disabled: Vec<TickSpan>,
    open_buffs: HashMap<BuffKey, OpenBuff>,
    buffs: Vec<BuffSpan>,
    controls: Vec<ControlSpan>,
    open_production: HashMap<i32, ProductionLineTrack>,
    production_lines: Vec<ProductionLineTrack>,
    skill_tracker: UnitSkillTracker,
    open_locomotion: Option<OpenLocomotion>,
    locomotion_transitions: Vec<LocomotionTransition>,
    open_behaviors: BTreeMap<String, OpenBehaviorState>,
    custom_states: Vec<CustomStateSpan>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BuffKey {
    kind: BuffDataKind,
    id: u32,
    source: Option<ObjectRef>,
    source_team: u32,
    occurrence: u32,
}

struct OpenBuff {
    key: Option<String>,
    data: BuffDataRef,
    source: Option<ObjectRef>,
    source_team: u32,
    from: u32,
    to: u32,
    duration: i32,
    stacks: Track,
}

impl UnitBuilder {
    fn from_identity(catalog: &CompiledCatalog, identity: &UnitIdentity) -> Self {
        let kind = unit_kind_with(catalog, identity.unit_type_id);
        let profile = catalog.unit_timeline_profile(&kind);
        let air = profile.is_some_and(|p| p.domain == UnitDomain::Air);
        #[allow(
            clippy::cast_possible_truncation,
            reason = "collision radius in cm stays well inside i64"
        )]
        let radius = profile.map_or(0, |p| (p.collision_radius * 100.0).round() as i64);
        let formation = match identity.origin {
            UnitOrigin::Deployed { formation_id } => Some(formation_id),
            UnitOrigin::Summon { .. } | UnitOrigin::Produced { .. } => None,
        };
        Self {
            id: identity.unit_id,
            kind,
            level: identity.level,
            original_team: identity.original_team_id,
            origin: identity.origin,
            formation,
            air,
            saw_snapshot: false,
            radius,
            max_life: identity.initial_max_life.unwrap_or(0),
            has_authoritative_binding: false,
            skills: Vec::new(),
            spans: Vec::new(),
            teams: Vec::new(),
            lock_targets: Vec::new(),
            tech_disabled: Vec::new(),
            open_buffs: HashMap::new(),
            buffs: Vec::new(),
            controls: Vec::new(),
            open_production: HashMap::new(),
            production_lines: Vec::new(),
            skill_tracker: UnitSkillTracker::default(),
            open_locomotion: None,
            locomotion_transitions: Vec::new(),
            open_behaviors: BTreeMap::new(),
            custom_states: Vec::new(),
        }
    }

    fn fallback_from_state(catalog: &CompiledCatalog, state: &LiveUnitState) -> Self {
        let kind = unit_kind_with(catalog, state.unit_type_id);
        let origin = state.formation_id.map_or(
            UnitOrigin::Produced {
                cause: ProductionCause::Production,
                parent_unit_id: 0,
            },
            |formation_id| UnitOrigin::Deployed { formation_id },
        );
        Self {
            id: state.unit_id,
            kind,
            level: 1,
            original_team: state.original_team_id,
            origin,
            formation: state.formation_id,
            air: state.domain == Domain::Air,
            saw_snapshot: true,
            radius: centimetres(state.collision_radius),
            max_life: state.life.maximum,
            has_authoritative_binding: false,
            skills: Vec::new(),
            spans: Vec::new(),
            teams: Vec::new(),
            lock_targets: Vec::new(),
            tech_disabled: Vec::new(),
            open_buffs: HashMap::new(),
            buffs: Vec::new(),
            controls: Vec::new(),
            open_production: HashMap::new(),
            production_lines: Vec::new(),
            skill_tracker: UnitSkillTracker::default(),
            open_locomotion: None,
            locomotion_transitions: Vec::new(),
            open_behaviors: BTreeMap::new(),
            custom_states: Vec::new(),
        }
    }

    fn apply_identity(&mut self, identity: &UnitIdentity) {
        self.level = identity.level;
        self.origin = identity.origin;
        self.formation = match identity.origin {
            UnitOrigin::Deployed { formation_id } => Some(formation_id),
            UnitOrigin::Summon { .. } | UnitOrigin::Produced { .. } => None,
        };
        if !self.saw_snapshot {
            self.max_life = identity.initial_max_life.unwrap_or(0);
        }
    }

    fn apply_skill_binding(
        &mut self,
        catalog: &CompiledCatalog,
        binding: &UnitSkillBinding,
    ) -> mechcore_frame::Result<HashMap<u16, u16>> {
        let new_skills = build_skill_slot_metas(catalog, &self.kind, binding)?;
        let mut remap = HashMap::new();
        if self.has_authoritative_binding && !self.skills.is_empty() {
            let new_by_id: HashMap<(&str, u16), u16> = new_skills
                .iter()
                .map(|meta| ((meta.slot_id.as_str(), meta.subslot_index), meta.slot))
                .collect();
            for old in &self.skills {
                let Some(&new_slot) = new_by_id.get(&(old.slot_id.as_str(), old.subslot_index))
                else {
                    return Err(mechcore_frame::Error::invalid(format!(
                        "unit {} skill rebinding omitted previously bound slot ({:?}, {})",
                        self.id, old.slot_id, old.subslot_index
                    )));
                };
                if old.slot != new_slot {
                    remap.insert(old.slot, new_slot);
                }
            }
            if !remap.is_empty() {
                self.skill_tracker.remap_slots(&remap);
                for span in &mut self.spans {
                    span.weapon_rotations = std::mem::take(&mut span.weapon_rotations)
                        .into_iter()
                        .map(|((slot, weapon_idx), track)| {
                            let new_slot = remap.get(&slot).copied().unwrap_or(slot);
                            ((new_slot, weapon_idx), track)
                        })
                        .collect();
                }
            }
        }
        self.skills = new_skills;
        self.has_authoritative_binding = true;
        Ok(remap)
    }

    fn on_locomotion_started(
        &mut self,
        tick: u32,
        kind: LocomotionTransitionKind,
        duration_ticks: u32,
    ) {
        if let Some(prev) = self.open_locomotion.take()
            && tick > prev.from
        {
            self.locomotion_transitions.push(LocomotionTransition {
                kind: prev.kind,
                from: prev.from,
                to: tick,
                duration: prev.duration,
            });
        }
        self.open_locomotion = Some(OpenLocomotion {
            kind,
            from: tick,
            duration: duration_ticks,
        });
    }

    const fn on_locomotion_duration_updated(&mut self, duration_ticks: u32) {
        if let Some(open) = self.open_locomotion.as_mut() {
            open.duration = duration_ticks;
        }
    }

    fn on_locomotion_ended(&mut self, tick: u32) {
        if let Some(open) = self.open_locomotion.take()
            && tick > open.from
        {
            self.locomotion_transitions.push(LocomotionTransition {
                kind: open.kind,
                from: open.from,
                to: tick,
                duration: open.duration,
            });
        }
    }

    fn on_behavior_state(
        &mut self,
        tick: u32,
        machine: &str,
        state: &str,
        timer_ticks: Option<u32>,
    ) {
        if let Some(open) = self.open_behaviors.get_mut(machine) {
            if open.state == state && open.duration == timer_ticks {
                open.to = tick;
                return;
            }
            if let Some(prev) = self.open_behaviors.remove(machine)
                && tick > prev.from
            {
                self.custom_states.push(CustomStateSpan {
                    machine: machine.to_owned(),
                    state: prev.state,
                    from: prev.from,
                    to: tick - 1,
                    duration: prev.duration,
                });
            }
        }
        self.open_behaviors.insert(
            machine.to_owned(),
            OpenBehaviorState {
                state: state.to_owned(),
                from: tick,
                to: tick,
                duration: timer_ticks,
            },
        );
    }

    fn push(
        &mut self,
        catalog: &CompiledCatalog,
        buff_keys: &BuffKeyTable,
        tick: u32,
        state: &LiveUnitState,
        position: (i64, i64, i64),
        tech_disabled: bool,
    ) {
        if !self.saw_snapshot {
            self.air = state.domain == Domain::Air;
            self.saw_snapshot = true;
        }
        self.radius = centimetres(state.collision_radius);
        self.max_life = self.max_life.max(state.life.maximum);

        let continues_span = self
            .spans
            .last()
            .is_some_and(|s| s.to + 1 == tick && s.rebirth_count == state.rebirth_count);
        if !continues_span {
            self.on_absent(tick);
            self.spans.push(UnitSpanBuilder::new(
                tick,
                state.rebirth_count,
                state.turret_rotation.is_some(),
            ));
        }
        let span = self.spans.last_mut().expect("span present");
        span.push(tick, state, position, self.air);

        for open in self.open_behaviors.values_mut() {
            open.to = tick;
        }

        // Team segments
        if let Some(last) = self.teams.last_mut()
            && last.to + 1 == tick
            && last.team == state.team_id
        {
            last.to = tick;
        } else {
            self.teams.push(TeamSpan {
                from: tick,
                to: tick,
                team: state.team_id,
            });
        }

        // Chassis lock targets
        if let Some(target) = state.mech_lock_target {
            if let Some(last) = self.lock_targets.last_mut()
                && last.to + 1 == tick
                && last.target == target
            {
                last.to = tick;
            } else {
                self.lock_targets.push(TargetSpan {
                    from: tick,
                    to: tick,
                    target,
                });
            }
        }

        // EMP technology-disabled intervals
        if tech_disabled {
            if let Some(last) = self.tech_disabled.last_mut()
                && last.to + 1 == tick
            {
                last.to = tick;
            } else {
                self.tech_disabled.push(TickSpan {
                    from: tick,
                    to: tick,
                });
            }
        }

        self.push_buffs(buff_keys, tick, &state.buffs);
        self.push_control(tick, state.control.as_ref());
        self.push_production_lines(catalog, tick, &state.production_lines);
        self.skill_tracker.on_tick(tick, &state.skills);
    }

    fn push_buffs(&mut self, buff_keys: &BuffKeyTable, tick: u32, buffs: &[BuffState]) {
        let mut counts: HashMap<(BuffDataKind, u32, Option<ObjectRef>, u32), u32> = HashMap::new();
        let mut seen = HashSet::with_capacity(buffs.len());
        for buff in buffs {
            let base = (buff.data.kind, buff.data.id, buff.source, buff.source_team);
            let occurrence = *counts.entry(base).and_modify(|c| *c += 1).or_insert(0);
            let key = BuffKey {
                kind: buff.data.kind,
                id: buff.data.id,
                source: buff.source,
                source_team: buff.source_team,
                occurrence,
            };
            seen.insert(key);
            if let Some(open) = self.open_buffs.get_mut(&key)
                && open.to + 1 == tick
            {
                open.to = tick;
                open.duration = open.duration.max(buff.duration);
                open.stacks.push(i64::from(buff.stacks));
            } else {
                if let Some(prev) = self.open_buffs.remove(&key) {
                    self.buffs.push(prev.finish());
                }
                let mut stacks = Track::default();
                stacks.push(i64::from(buff.stacks));
                self.open_buffs.insert(
                    key,
                    OpenBuff {
                        key: buff_keys.resolve_ref(buff.data),
                        data: buff.data,
                        source: buff.source,
                        source_team: buff.source_team,
                        from: tick,
                        to: tick,
                        duration: buff.duration,
                        stacks,
                    },
                );
            }
        }
        let ended: Vec<BuffKey> = self
            .open_buffs
            .keys()
            .copied()
            .filter(|key| !seen.contains(key))
            .collect();
        for key in ended {
            if let Some(open) = self.open_buffs.remove(&key) {
                self.buffs.push(open.finish());
            }
        }
    }

    fn push_control(&mut self, tick: u32, control: Option<&ControlState>) {
        let Some(control) = control else {
            return;
        };
        if let Some(last) = self.controls.last_mut()
            && last.to + 1 == tick
            && last.sources == control.sources
        {
            last.to = tick;
            last.progress.push(i64::from(control.progress));
        } else {
            let mut progress = Track::default();
            progress.push(i64::from(control.progress));
            self.controls.push(ControlSpan {
                from: tick,
                to: tick,
                progress,
                sources: control.sources.clone(),
            });
        }
    }

    fn push_production_lines(
        &mut self,
        catalog: &CompiledCatalog,
        tick: u32,
        lines: &[ProductionLineState],
    ) {
        let mut seen = HashSet::with_capacity(lines.len());
        for line in lines {
            seen.insert(line.source_id);
            if let Some(open) = self.open_production.get_mut(&line.source_id)
                && open.to + 1 == tick
            {
                open.to = tick;
                open.counter.push(i64::from(line.interval_time_counter));
            } else {
                if let Some(prev) = self.open_production.remove(&line.source_id) {
                    self.production_lines.push(prev);
                }
                let mut counter = Track::default();
                counter.push(i64::from(line.interval_time_counter));
                self.open_production.insert(
                    line.source_id,
                    ProductionLineTrack {
                        source_key: production_source_key(catalog, &self.kind, line.source_id),
                        from: tick,
                        to: tick,
                        counter,
                    },
                );
            }
        }
        let ended: Vec<i32> = self
            .open_production
            .keys()
            .copied()
            .filter(|id| !seen.contains(id))
            .collect();
        for id in ended {
            if let Some(open) = self.open_production.remove(&id) {
                self.production_lines.push(open);
            }
        }
    }

    fn on_absent(&mut self, tick: u32) {
        self.skill_tracker.close_all();
        for (_, open) in self.open_buffs.drain() {
            self.buffs.push(open.finish());
        }
        for (_, open) in self.open_production.drain() {
            self.production_lines.push(open);
        }
        for (machine, open) in std::mem::take(&mut self.open_behaviors) {
            self.custom_states.push(CustomStateSpan {
                machine,
                state: open.state,
                from: open.from,
                to: open.to,
                duration: open.duration,
            });
        }
        if let Some(open) = self.open_locomotion.take()
            && tick > open.from
        {
            self.locomotion_transitions.push(LocomotionTransition {
                kind: open.kind,
                from: open.from,
                to: tick,
                duration: open.duration,
            });
        }
    }

    fn finish(mut self, catalog: &CompiledCatalog, last_tick: u32) -> Unit {
        self.on_absent(last_tick.saturating_add(1));
        let tracked = self.skill_tracker.finish();
        let spans: Vec<UnitSpan> = self
            .spans
            .into_iter()
            .map(UnitSpanBuilder::finish)
            .collect();
        self.buffs.sort_by_key(|b| {
            (
                b.from,
                b.data.kind,
                b.data.id,
                b.source_team,
                b.source.map(object_ref_sort_key),
            )
        });
        self.production_lines.sort_by(|a, b| {
            a.source_key
                .cmp(&b.source_key)
                .then_with(|| a.from.cmp(&b.from))
        });
        self.custom_states.sort_by(|a, b| {
            a.machine
                .cmp(&b.machine)
                .then_with(|| a.from.cmp(&b.from))
                .then_with(|| a.state.cmp(&b.state))
        });
        let locomotion = if catalog.resolved_unit_locomotion(&self.kind).is_some()
            || !self.locomotion_transitions.is_empty()
        {
            Some(Locomotion {
                transitions: self.locomotion_transitions,
            })
        } else {
            None
        };
        Unit {
            id: self.id,
            kind: self.kind,
            level: self.level,
            original_team: self.original_team,
            origin: self.origin,
            formation: self.formation,
            air: self.air,
            radius: self.radius,
            max_life: self.max_life,
            skills: self.skills,
            spans,
            teams: self.teams,
            attack_cycles: tracked.attack_cycles,
            skill_states: tracked.skill_states,
            skill_targets: tracked.skill_targets,
            skill_lock_targets: tracked.skill_lock_targets,
            lock_targets: self.lock_targets,
            preemptive: tracked.preemptive,
            tech_disabled: self.tech_disabled,
            buffs: self.buffs,
            controls: self.controls,
            production_lines: self.production_lines,
            locomotion,
            custom_states: self.custom_states,
        }
    }
}

impl OpenBuff {
    fn finish(self) -> BuffSpan {
        BuffSpan {
            key: self.key,
            data: self.data,
            source: self.source,
            source_team: self.source_team,
            from: self.from,
            to: self.to,
            duration: self.duration,
            stacks: self.stacks,
        }
    }
}

struct UnitSpanBuilder {
    from: u32,
    to: u32,
    rebirth_count: u32,
    x: Track,
    y: Track,
    z: Track,
    vx: Track,
    vz: Track,
    body: Track,
    turret: Option<Track>,
    weapon_rotations: BTreeMap<(u16, i32), Track>,
    life: Track,
    max_life: Track,
    personal_shield: Option<PersonalShieldTrack>,
    motion: Track,
    move_speed: Track,
    domain: Option<Track>,
    visibility: Option<Track>,
    active: Option<Track>,
    targetable: Option<Track>,
}

impl UnitSpanBuilder {
    fn new(tick: u32, rebirth_count: u32, has_turret: bool) -> Self {
        Self {
            from: tick,
            to: tick,
            rebirth_count,
            x: Track::default(),
            y: Track::default(),
            z: Track::default(),
            vx: Track::default(),
            vz: Track::default(),
            body: Track::default(),
            turret: has_turret.then(Track::default),
            weapon_rotations: BTreeMap::new(),
            life: Track::default(),
            max_life: Track::default(),
            personal_shield: None,
            motion: Track::default(),
            move_speed: Track::default(),
            domain: None,
            visibility: None,
            active: None,
            targetable: None,
        }
    }

    fn push(
        &mut self,
        tick: u32,
        state: &LiveUnitState,
        position: (i64, i64, i64),
        unit_air: bool,
    ) {
        let prior_len = self.life.len();
        self.to = tick;
        self.x.push(position.0);
        self.y.push(position.1);
        self.z.push(position.2);
        self.vx.push(centimetres(state.velocity.x));
        self.vz.push(centimetres(state.velocity.z));
        let body_rot = tenths_of_a_degree(state.body_rotation);
        self.body.push(body_rot);

        if let Some(turret_raw) = state.turret_rotation {
            let turret_rot = tenths_of_a_degree(turret_raw);
            let track = self.turret.get_or_insert_with(|| {
                let mut t = Track::default();
                for _ in 0..prior_len {
                    t.push(turret_rot);
                }
                t
            });
            track.push(turret_rot);
        } else if let Some(track) = &mut self.turret {
            let last = track.last().unwrap_or(body_rot);
            track.push(last);
        }

        self.push_weapon_rotations(state, prior_len, body_rot);
        self.life.push(i64::from(state.life.current));
        self.max_life.push(i64::from(state.life.maximum));
        self.push_personal_shield(state.personal_shield, prior_len);
        self.motion.push(motion_tag(state.motion_state));
        self.move_speed.push(centimetres(state.move_speed));
        self.push_optional_flags(state, prior_len, unit_air);
    }

    fn push_weapon_rotations(&mut self, state: &LiveUnitState, prior_len: usize, body_rot: i64) {
        let mut seen_weapons: HashMap<(u16, i32), i64> = HashMap::new();
        for skill in &state.skills {
            if let Some(enabled) = &skill.enabled {
                for weapon in &enabled.weapons {
                    if let Some(pose) = weapon.pose {
                        seen_weapons.insert(
                            (skill.skill_slot, weapon.weapon_index),
                            tenths_of_a_degree(pose.rotation),
                        );
                    }
                }
            }
        }
        for (&key, &rot) in &seen_weapons {
            let track = self.weapon_rotations.entry(key).or_insert_with(|| {
                let mut t = Track::default();
                for _ in 0..prior_len {
                    t.push(rot);
                }
                t
            });
            track.push(rot);
        }
        for (key, track) in &mut self.weapon_rotations {
            if !seen_weapons.contains_key(key) {
                let last = track.last().unwrap_or(body_rot);
                track.push(last);
            }
        }
    }

    fn push_personal_shield(&mut self, ps: PersonalShieldState, prior_len: usize) {
        if ps.active || ps.energy.maximum > 0 || ps.energy.current > 0 {
            self.personal_shield.get_or_insert_with(|| {
                let mut energy = Track::default();
                let mut max_energy = Track::default();
                let mut active = Track::default();
                let mut enabled = Track::default();
                for _ in 0..prior_len {
                    energy.push(0);
                    max_energy.push(0);
                    active.push(0);
                    enabled.push(1);
                }
                PersonalShieldTrack {
                    energy,
                    max_energy,
                    active,
                    enabled,
                }
            });
        }
        if let Some(track) = &mut self.personal_shield {
            track.energy.push(i64::from(ps.energy.current.max(0)));
            track.max_energy.push(i64::from(ps.energy.maximum.max(0)));
            track.active.push(i64::from(ps.active));
            track.enabled.push(i64::from(ps.enabled));
        }
    }

    fn push_optional_flags(&mut self, state: &LiveUnitState, prior_len: usize, unit_air: bool) {
        let dom = i64::from(state.domain == Domain::Air);
        let default_dom = i64::from(unit_air);
        if dom != default_dom {
            ensure_const_track(&mut self.domain, prior_len, default_dom);
        }
        if let Some(track) = &mut self.domain {
            track.push(dom);
        }

        let vis = visibility_tag(state.visibility);
        if vis != 0 {
            ensure_const_track(&mut self.visibility, prior_len, 0);
        }
        if let Some(track) = &mut self.visibility {
            track.push(vis);
        }

        if !state.active {
            ensure_const_track(&mut self.active, prior_len, 1);
        }
        if let Some(track) = &mut self.active {
            track.push(i64::from(state.active));
        }

        if !state.targetable {
            ensure_const_track(&mut self.targetable, prior_len, 1);
        }
        if let Some(track) = &mut self.targetable {
            track.push(i64::from(state.targetable));
        }
    }

    fn finish(self) -> UnitSpan {
        let weapon_rotations = self
            .weapon_rotations
            .into_iter()
            .map(|((slot, weapon_index), rotation)| WeaponRotationTrack {
                slot,
                weapon_index,
                rotation,
            })
            .collect();
        UnitSpan {
            from: self.from,
            to: self.to,
            rebirth_count: self.rebirth_count,
            x: self.x,
            y: self.y,
            z: self.z,
            vx: self.vx,
            vz: self.vz,
            body: self.body,
            turret: self.turret,
            weapon_rotations,
            life: self.life,
            max_life: self.max_life,
            personal_shield: self.personal_shield,
            motion: self.motion,
            move_speed: self.move_speed,
            domain: self.domain,
            visibility: self.visibility,
            active: self.active,
            targetable: self.targetable,
        }
    }
}

struct RebirthBuilder {
    unit_id: u64,
    spans: Vec<RebirthSpan>,
}

impl RebirthBuilder {
    const fn new(unit_id: u64) -> Self {
        Self {
            unit_id,
            spans: Vec::new(),
        }
    }

    fn push(&mut self, tick: u32, state: &RebirthState, pos: (i64, i64, i64)) {
        let continues = self.spans.last().is_some_and(|s| {
            s.to + 1 == tick
                && s.team == state.team_id
                && s.duration == state.duration
                && s.elapsed
                    .last()
                    .is_none_or(|prev| i64::from(state.elapsed) >= prev)
        });
        if !continues {
            self.spans.push(RebirthSpan {
                from: tick,
                to: tick,
                team: state.team_id,
                duration: state.duration,
                x: Track::default(),
                y: Track::default(),
                z: Track::default(),
                action: Track::default(),
                elapsed: Track::default(),
                follow_targets: Vec::new(),
            });
        }
        let span = self.spans.last_mut().expect("span present");
        span.to = tick;
        span.x.push(pos.0);
        span.y.push(pos.1);
        span.z.push(pos.2);
        span.action.push(rebirth_action_tag(state.action));
        span.elapsed.push(i64::from(state.elapsed));
        if let Some(target_id) = state.follow_target {
            if let Some(last) = span.follow_targets.last_mut()
                && last.to + 1 == tick
                && last.unit_id == target_id
            {
                last.to = tick;
            } else {
                span.follow_targets.push(FollowTargetSpan {
                    from: tick,
                    to: tick,
                    unit_id: target_id,
                });
            }
        }
    }

    fn finish(self) -> Rebirth {
        Rebirth {
            unit_id: self.unit_id,
            spans: self.spans,
        }
    }
}

struct BuildingBuilder {
    id: u64,
    team: u32,
    category: BuildingCategory,
    kind: String,
    group: Option<i32>,
    recorder_id: Option<u64>,
    x: i64,
    y: i64,
    z: i64,
    width: i64,
    depth: i64,
    max_life: i32,
    from: u32,
    to: u32,
    life: Track,
    available: Option<Track>,
    targetable: Option<Track>,
    weapon_rotations: BTreeMap<i32, Track>,
    lock_targets: Vec<TargetSpan>,
}

fn fallback_building_identity(
    catalog: &CompiledCatalog,
    building_type_id: u32,
) -> (BuildingCategory, String, Option<i32>, Option<u64>) {
    if let Some((slug, _)) = catalog
        .ids
        .towers
        .iter()
        .find(|(_, id)| **id == building_type_id)
    {
        return (BuildingCategory::Tower, slug.clone(), None, None);
    }
    (
        BuildingCategory::Construction,
        format!("building_{building_type_id}"),
        None,
        None,
    )
}

fn missile_contraption_kind(catalog: &CompiledCatalog) -> Option<String> {
    catalog.missile_contraption_slug().map(str::to_owned)
}

impl BuildingBuilder {
    fn new(
        catalog: &CompiledCatalog,
        tick: u32,
        state: &BuildingState,
        pos: (i64, i64, i64),
        identity: Option<&BuildingIdentityEntry>,
    ) -> Self {
        let (category, kind, group, recorder_id) = match identity {
            Some(entry) => (
                entry.category,
                entry.name.clone(),
                entry.group,
                entry.recorder_id,
            ),
            None => fallback_building_identity(catalog, state.building_type_id),
        };
        Self {
            id: state.building_id,
            team: state.team_id,
            category,
            kind,
            group,
            recorder_id,
            x: pos.0,
            y: pos.1,
            z: pos.2,
            width: centimetres(state.bounds_width),
            depth: centimetres(state.bounds_height),
            max_life: state.life.maximum,
            from: tick,
            to: tick,
            life: Track::default(),
            available: None,
            targetable: None,
            weapon_rotations: BTreeMap::new(),
            lock_targets: Vec::new(),
        }
    }

    fn apply_identity(&mut self, entry: &BuildingIdentityEntry) {
        self.category = entry.category;
        self.kind.clone_from(&entry.name);
        self.group = entry.group;
        self.recorder_id = entry.recorder_id;
    }

    fn push(&mut self, tick: u32, state: &BuildingState) {
        while self.to + 1 < tick {
            self.to += 1;
            self.repeat_last();
        }
        let prior_len = self.life.len();
        self.to = tick;
        self.max_life = self.max_life.max(state.life.maximum);
        self.life.push(i64::from(state.life.current));

        if !state.available {
            ensure_const_track(&mut self.available, prior_len, 1);
        }
        if let Some(track) = &mut self.available {
            track.push(i64::from(state.available));
        }
        if !state.targetable {
            ensure_const_track(&mut self.targetable, prior_len, 1);
        }
        if let Some(track) = &mut self.targetable {
            track.push(i64::from(state.targetable));
        }

        let mut seen_weapons = HashMap::new();
        if let Some(skill) = &state.skill {
            if let Some(target) = skill.lock_target {
                if let Some(last) = self.lock_targets.last_mut()
                    && last.to + 1 == tick
                    && last.target == target
                {
                    last.to = tick;
                } else {
                    self.lock_targets.push(TargetSpan {
                        from: tick,
                        to: tick,
                        target,
                    });
                }
            }
            for weapon in &skill.weapons {
                seen_weapons.insert(weapon.weapon_index, tenths_of_a_degree(weapon.rotation));
            }
        }
        for (&idx, &rot) in &seen_weapons {
            let track = self.weapon_rotations.entry(idx).or_insert_with(|| {
                let mut t = Track::default();
                for _ in 0..prior_len {
                    t.push(rot);
                }
                t
            });
            track.push(rot);
        }
        for (idx, track) in &mut self.weapon_rotations {
            if !seen_weapons.contains_key(idx) {
                let last = track.last().unwrap_or(0);
                track.push(last);
            }
        }
    }

    fn repeat_last(&mut self) {
        let last = self.life.last().unwrap_or(0);
        self.life.push(last);
        if let Some(track) = &mut self.available {
            let v = track.last().unwrap_or(1);
            track.push(v);
        }
        if let Some(track) = &mut self.targetable {
            let v = track.last().unwrap_or(1);
            track.push(v);
        }
        for track in self.weapon_rotations.values_mut() {
            let v = track.last().unwrap_or(0);
            track.push(v);
        }
    }

    fn finish(self) -> Building {
        let weapon_rotations = self
            .weapon_rotations
            .into_iter()
            .map(|(weapon_index, rotation)| WeaponRotationTrack {
                slot: 0,
                weapon_index,
                rotation,
            })
            .collect();
        Building {
            id: self.id,
            team: self.team,
            category: self.category,
            kind: self.kind,
            group: self.group,
            recorder_id: self.recorder_id,
            x: self.x,
            y: self.y,
            z: self.z,
            width: self.width,
            depth: self.depth,
            max_life: self.max_life,
            from: self.from,
            to: self.to,
            life: self.life,
            available: self.available,
            targetable: self.targetable,
            weapon_rotations,
            lock_targets: self.lock_targets,
        }
    }
}

struct ProjectileBuilder {
    id: u64,
    team: u32,
    owner: Option<ObjectRef>,
    target: Option<ObjectRef>,
    kind: Option<String>,
    contraption_index: Option<i32>,
    from: u32,
    to: u32,
    move_range: i64,
    max_life: i32,
    x: Track,
    y: Track,
    z: Track,
    life: Option<Track>,
    target_x: Track,
    target_y: Track,
    target_z: Track,
}

impl ProjectileBuilder {
    fn new(
        tick: u32,
        state: &ProjectileState,
        missile_contraption: Option<i32>,
        missile_kind: Option<String>,
    ) -> Self {
        Self {
            id: state.projectile_id,
            team: state.team_id,
            owner: state.owner,
            target: state.target,
            kind: missile_kind,
            contraption_index: missile_contraption,
            from: tick,
            to: tick,
            move_range: centimetres(state.move_range),
            max_life: state.life.maximum,
            x: Track::default(),
            y: Track::default(),
            z: Track::default(),
            life: (state.life.maximum > 0).then(Track::default),
            target_x: Track::default(),
            target_y: Track::default(),
            target_z: Track::default(),
        }
    }

    fn apply_missile(&mut self, contraption_index: i32, kind: Option<String>) {
        self.contraption_index = Some(contraption_index);
        self.kind = kind;
    }

    fn push(
        &mut self,
        tick: u32,
        state: &ProjectileState,
        pos: (i64, i64, i64),
        target_pos: (i64, i64, i64),
    ) {
        while self.to + 1 < tick {
            self.to += 1;
            for track in [
                &mut self.x,
                &mut self.y,
                &mut self.z,
                &mut self.target_x,
                &mut self.target_y,
                &mut self.target_z,
            ] {
                let last = track.last().unwrap_or(0);
                track.push(last);
            }
            if let Some(life) = &mut self.life {
                let last = life.last().unwrap_or(0);
                life.push(last);
            }
        }
        let prior_len = self.x.len();
        self.to = tick;
        self.max_life = self.max_life.max(state.life.maximum);
        self.x.push(pos.0);
        self.y.push(pos.1);
        self.z.push(pos.2);
        self.target_x.push(target_pos.0);
        self.target_y.push(target_pos.1);
        self.target_z.push(target_pos.2);
        if self.max_life > 0 {
            ensure_const_track(&mut self.life, prior_len, 0);
        }
        if let Some(life) = &mut self.life {
            life.push(i64::from(state.life.current));
        }
    }

    fn finish(self, release: Option<ProjectileReleaseMeta>) -> Projectile {
        Projectile {
            id: self.id,
            team: self.team,
            owner: self.owner,
            target: self.target,
            skill_slot: release.and_then(|r| r.skill_slot),
            weapon_index: release.and_then(|r| r.weapon_index),
            kind: self.kind,
            contraption_index: self.contraption_index,
            fired_tick: release.map_or(self.from, |r| r.fired_tick),
            from: self.from,
            to: self.to,
            move_range: self.move_range,
            max_life: self.max_life,
            x: self.x,
            y: self.y,
            z: self.z,
            life: self.life,
            target_x: self.target_x,
            target_y: self.target_y,
            target_z: self.target_z,
        }
    }
}

struct ShieldBuilder {
    id: u64,
    team: u32,
    source: ShieldSourceKind,
    origin: ShieldOrigin,
    owner: Option<ObjectRef>,
    round_policy: ShieldRoundPolicy,
    from: u32,
    to: u32,
    x: Track,
    z: Track,
    radius: Track,
    energy: Track,
    max_energy: Track,
    active: Track,
    enabled: Option<Track>,
    recover_due_tick: Option<Track>,
}

impl ShieldBuilder {
    fn new(tick: u32, state: &ShieldState, origin: ShieldOrigin) -> Self {
        Self {
            id: state.shield_id,
            team: state.team_id,
            source: state.source_kind,
            origin,
            owner: state.owner,
            round_policy: state.round_policy,
            from: tick,
            to: tick,
            x: Track::default(),
            z: Track::default(),
            radius: Track::default(),
            energy: Track::default(),
            max_energy: Track::default(),
            active: Track::default(),
            enabled: state.controller.map(|_| Track::default()),
            recover_due_tick: None,
        }
    }

    const fn apply_origin(&mut self, origin: ShieldOrigin) {
        self.origin = origin;
    }

    fn push(&mut self, tick: u32, state: &ShieldState, x: i64, z: i64) {
        while self.to + 1 < tick {
            self.to += 1;
            for track in [
                &mut self.x,
                &mut self.z,
                &mut self.radius,
                &mut self.energy,
                &mut self.max_energy,
                &mut self.active,
            ] {
                let last = track.last().unwrap_or(0);
                track.push(last);
            }
            if let Some(track) = &mut self.enabled {
                let last = track.last().unwrap_or(1);
                track.push(last);
            }
            if let Some(track) = &mut self.recover_due_tick {
                let last = track.last().unwrap_or(0);
                track.push(last);
            }
        }
        let prior_len = self.x.len();
        self.to = tick;
        self.x.push(x);
        self.z.push(z);
        self.radius.push(centimetres(state.radius));
        self.energy.push(i64::from(state.energy.current));
        self.max_energy.push(i64::from(state.energy.maximum));
        self.active.push(i64::from(state.active));
        if let Some(controller) = state.controller {
            ensure_const_track(&mut self.enabled, prior_len, 1);
            if let Some(track) = &mut self.enabled {
                track.push(i64::from(controller.enabled));
            }
            if let Some(due) = controller.recover_due_tick {
                ensure_const_track(&mut self.recover_due_tick, prior_len, 0);
                if let Some(track) = &mut self.recover_due_tick {
                    track.push(i64::from(due));
                }
            } else if let Some(track) = &mut self.recover_due_tick {
                track.push(0);
            }
        } else {
            if let Some(track) = &mut self.enabled {
                track.push(1);
            }
            if let Some(track) = &mut self.recover_due_tick {
                track.push(0);
            }
        }
    }

    fn finish(self) -> Shield {
        Shield {
            id: self.id,
            team: self.team,
            source: self.source,
            origin: self.origin,
            owner: self.owner,
            round_policy: self.round_policy,
            from: self.from,
            to: self.to,
            x: self.x,
            z: self.z,
            radius: self.radius,
            energy: self.energy,
            max_energy: self.max_energy,
            active: self.active,
            enabled: self.enabled,
            recover_due_tick: self.recover_due_tick,
        }
    }
}

struct FormationBuilder {
    formation_id: u64,
    team: u32,
    placement_index: i32,
    kind: String,
    level: u32,
    members: Vec<u64>,
    from: u32,
    to: u32,
    experience: Track,
    max_experience: i64,
    settled_experience: i64,
}

impl FormationBuilder {
    fn new(
        catalog: &CompiledCatalog,
        tick: u32,
        state: &FormationState,
        identity: Option<&FormationIdentity>,
        settled_experience: i64,
    ) -> Self {
        let (placement_index, kind, level, members) = match identity {
            Some(id) => (
                id.placement_index,
                id.name.clone(),
                id.level,
                id.members.clone(),
            ),
            None => (0, unit_kind_with(catalog, 0), 1, Vec::new()),
        };
        Self {
            formation_id: state.formation_id,
            team: state.team_id,
            placement_index,
            kind,
            level,
            members,
            from: tick,
            to: tick,
            experience: Track::default(),
            max_experience: centi_exp(state.max_experience),
            settled_experience,
        }
    }

    fn apply_identity(&mut self, identity: &FormationIdentity) {
        self.placement_index = identity.placement_index;
        self.kind.clone_from(&identity.name);
        self.level = identity.level;
        self.members.clone_from(&identity.members);
    }

    const fn set_settled_experience(&mut self, settled_experience: i64) {
        self.settled_experience = settled_experience;
    }

    fn push(&mut self, tick: u32, state: &FormationState) {
        while self.to + 1 < tick {
            self.to += 1;
            let last = self.experience.last().unwrap_or(0);
            self.experience.push(last);
        }
        self.to = tick;
        self.max_experience = centi_exp(state.max_experience);
        self.experience.push(centi_exp(state.experience));
    }

    fn finish(self) -> FormationTrack {
        FormationTrack {
            formation_id: self.formation_id,
            team: self.team,
            placement_index: self.placement_index,
            kind: self.kind,
            level: self.level,
            members: self.members,
            from: self.from,
            to: self.to,
            experience: self.experience,
            max_experience: self.max_experience,
            settled_experience: self.settled_experience,
        }
    }
}

struct StatisticBuilder {
    team: u32,
    recorder: RecorderKind,
    recorder_id: u64,
    from: u32,
    to: u32,
    damage: Track,
    damage_real: Track,
    kills: Track,
    damage_taken: Track,
}

impl StatisticBuilder {
    fn new(tick: u32, state: &DamageStatistics) -> Self {
        Self {
            team: state.team_id,
            recorder: state.recorder,
            recorder_id: state.recorder_id,
            from: tick,
            to: tick,
            damage: Track::default(),
            damage_real: Track::default(),
            kills: Track::default(),
            damage_taken: Track::default(),
        }
    }

    fn push(&mut self, tick: u32, state: &DamageStatistics) {
        while self.to + 1 < tick {
            self.to += 1;
            for track in [
                &mut self.damage,
                &mut self.damage_real,
                &mut self.kills,
                &mut self.damage_taken,
            ] {
                let last = track.last().unwrap_or(0);
                track.push(last);
            }
        }
        self.to = tick;
        self.damage.push(i64::from(state.damage));
        self.damage_real.push(i64::from(state.damage_real));
        self.kills.push(i64::from(state.kills));
        self.damage_taken.push(i64::from(state.damage_taken));
    }

    fn finish(self) -> StatisticTrack {
        StatisticTrack {
            team: self.team,
            recorder: self.recorder,
            recorder_id: self.recorder_id,
            from: self.from,
            to: self.to,
            damage: self.damage,
            damage_real: self.damage_real,
            kills: self.kills,
            damage_taken: self.damage_taken,
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "1:1 stateless event payload conversion across 15 variants"
)]
fn convert_stateless_event_payload(
    catalog: &CompiledCatalog,
    buff_keys: &BuffKeyTable,
    payload: &EventPayload,
) -> TimelineEventPayload {
    match *payload {
        EventPayload::ProjectileRemoved {
            position,
            intercepted,
            absorbed_by,
        } => {
            let (x, y, z) = centimetres3(position);
            TimelineEventPayload::ProjectileRemoved {
                x,
                y,
                z,
                intercepted,
                absorbed_by,
            }
        }
        EventPayload::Healing { amount } => TimelineEventPayload::Healing { amount },
        EventPayload::UnitCreated {
            position,
            team_id,
            unit_type_id,
        } => {
            let (x, y, z) = centimetres3(position);
            TimelineEventPayload::UnitCreated {
                x,
                y,
                z,
                team: team_id,
                unit_key: unit_kind_with(catalog, unit_type_id),
            }
        }
        EventPayload::UnitDied { position, reason } => {
            let (x, y, z) = centimetres3(position);
            TimelineEventPayload::UnitDied {
                x,
                y,
                z,
                reason,
                explosion_radius: None,
            }
        }
        EventPayload::BuildingDestroyed { position, reason } => {
            let (x, y, z) = centimetres3(position);
            TimelineEventPayload::BuildingDestroyed { x, y, z, reason }
        }
        EventPayload::UnitTeamChanged {
            previous_team_id,
            new_team_id,
        } => TimelineEventPayload::UnitTeamChanged {
            previous_team: previous_team_id,
            new_team: new_team_id,
        },
        EventPayload::ShieldCreated {
            position,
            team_id,
            source_kind,
        } => {
            let (x, y, z) = centimetres3(position);
            TimelineEventPayload::ShieldCreated {
                x,
                y,
                z,
                team: team_id,
                source_kind,
            }
        }
        EventPayload::ShieldDestroyed { position, reason } => {
            let (x, y, z) = centimetres3(position);
            TimelineEventPayload::ShieldDestroyed { x, y, z, reason }
        }
        EventPayload::TerrainCreated {
            position,
            radius,
            team_id,
            terrain_type,
        } => {
            let (x, y, z) = centimetres3(position);
            TimelineEventPayload::TerrainCreated {
                x,
                y,
                z,
                radius: centimetres(radius),
                team: team_id,
                terrain_type,
            }
        }
        EventPayload::TerrainRemoved { position, reason } => {
            let (x, y, z) = centimetres3(position);
            TimelineEventPayload::TerrainRemoved { x, y, z, reason }
        }
        EventPayload::BuffApplied { buff_id, duration } => TimelineEventPayload::BuffApplied {
            buff_key: buff_keys.resolve_event_id(buff_id),
            buff_id,
            duration,
        },
        EventPayload::BuffRemoved { buff_id, reason } => TimelineEventPayload::BuffRemoved {
            buff_key: buff_keys.resolve_event_id(buff_id),
            buff_id,
            reason,
        },
        EventPayload::ProjectileReleased { .. }
        | EventPayload::Damage { .. }
        | EventPayload::BattleSkillResolved { .. } => {
            unreachable!("handled by stateful event builder")
        }
    }
}

fn ensure_const_track(slot: &mut Option<Track>, prior_len: usize, value: i64) {
    if slot.is_none() {
        let mut track = Track::default();
        for _ in 0..prior_len {
            track.push(value);
        }
        *slot = Some(track);
    }
}

fn fallback_shield_origin(state: &ShieldState) -> ShieldOrigin {
    match state.source_kind {
        ShieldSourceKind::Contraption => ShieldOrigin::Contraption {
            contraption_index: 0,
        },
        ShieldSourceKind::CommanderSkill => ShieldOrigin::CommanderSkill {
            skill_id: None,
            layout_ordinal: None,
        },
        ShieldSourceKind::OwnerAdvanced => ShieldOrigin::OwnerAdvanced {
            owner: state
                .owner
                .unwrap_or_else(|| ObjectRef::new(ObjectKind::Unit, 1)),
        },
        ShieldSourceKind::SpawnedTemporary => ShieldOrigin::SpawnedTemporary {
            owner: state
                .owner
                .unwrap_or_else(|| ObjectRef::new(ObjectKind::Unit, 1)),
        },
    }
}

fn centi_exp(raw_q32: i64) -> i64 {
    if raw_q32 <= 0 {
        0
    } else {
        scaled(raw_q32, 100)
    }
}

const fn settled_whole_exp(raw_q32: i64) -> i64 {
    if raw_q32 <= 0 { 0 } else { raw_q32 >> 32 }
}

const fn motion_tag(state: MotionState) -> i64 {
    match state {
        MotionState::Idle => 0,
        MotionState::Moving => 1,
        MotionState::Attacking => 2,
        MotionState::Stopped => 3,
        MotionState::Transitioning => 4,
    }
}

const fn visibility_tag(state: Visibility) -> i64 {
    match state {
        Visibility::Normal => 0,
        Visibility::Disappear => 1,
        Visibility::Stealth => 2,
        Visibility::Hide => 3,
    }
}

const fn rebirth_action_tag(action: RebirthAction) -> i64 {
    match action {
        RebirthAction::Standing => 0,
        RebirthAction::Following => 1,
        RebirthAction::Rebirthing => 2,
    }
}

const fn object_ref_sort_key(r: ObjectRef) -> (u8, u64) {
    let kind = match r.kind {
        ObjectKind::Unit => 0,
        ObjectKind::Projectile => 1,
        ObjectKind::Building => 2,
        ObjectKind::Shield => 3,
        ObjectKind::Terrain => 4,
        ObjectKind::BattleSkill => 5,
    };
    (kind, r.id)
}

#[cfg(test)]
#[path = "builder_tests.rs"]
mod tests;
