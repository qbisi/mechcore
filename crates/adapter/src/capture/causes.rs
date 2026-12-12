//! The native call that made an object or applied an effect can finish long
//! before the next snapshot. Keep its scope while forwarding nested calls,
//! and copy the cause at the creation, damage or death boundary.

use super::{
    ACTIVE_DAMAGE_CONTEXT, Api, CaptureState, DamageAttribution, DamageContext, FixedPoint,
    FixedVec3, MethodInfo, NativeHitDamageInfo, NativeTrace, Object, ObjectKind, ObjectRef, QVec3,
    UnitDeathReason, argument, buff_field, capture_state, invoke_object, invoke_value,
    object_ref_from_pointer,
    provenance::{self, Birth, Cause},
    resolve_damage_context, runtime_api, vec3,
};
use mechcore_mcfr::ProductionCause;
use std::{
    cell::Cell,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicPtr, Ordering},
};

#[derive(Clone, Copy)]
pub(super) enum Death {
    Combat(DamageAttribution),
    Suicide(DamageAttribution),
    Dominion(DamageAttribution),
    TeamDefeated,
}

#[derive(Clone, Copy, Default)]
struct Scope {
    birth: Option<Birth>,
    skill: Option<u64>,
    effect: Option<Cause>,
    terrain: Option<Cause>,
    death: Option<Death>,
    team_change: Option<(usize, u32, u32)>,
}

thread_local! {
    static ACTIVE: Cell<Scope> = Cell::default();
}

pub(super) fn birth() -> Result<Birth, String> {
    ACTIVE
        .get()
        .birth
        .ok_or_else(|| "CreateMech outside a captured production, split or skill".into())
}

pub(super) fn active_skill() -> Option<u64> {
    ACTIVE.get().skill
}

pub(super) fn effect() -> Option<Cause> {
    ACTIVE.get().effect
}

/// `ReEnableDisposableEffect` runs before `Buff.Reset`. The same controller
/// charges the initial buff's side on both the first and subsequent hits.
fn current_life_cause(scope: Scope, actor: usize) -> Option<Cause> {
    (actor != 0)
        .then_some(Cause::Pending(actor))
        .or(scope.effect)
}

/// TeamTranslationSystem.ChangeTeam removes old effects before moving
/// the actor and notifying `OnMechChangeTeam` listeners (including Dominion).
pub(super) fn team_changed() {
    let mut scope = ACTIVE.get();
    if let Some((unit, previous_team_id, new_team_id)) = scope.team_change.take() {
        ACTIVE.set(scope);
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.traces.push(NativeTrace::UnitTeamChanged {
            unit,
            previous_team_id,
            new_team_id,
        });
    }
}

fn skill(id: u64) -> Cause {
    Cause::Known(ObjectRef::new(ObjectKind::BattleSkill, id))
}

fn pointer(api: Api, object: *mut Object, name: &str) -> Result<usize, String> {
    Ok(buff_field::<*mut Object>(api, object, name)? as usize)
}

fn native_team(api: Api, controller: *mut Object) -> Result<u32, String> {
    u32::try_from(invoke_value::<i32>(api, controller, "GetTeamIndex")?)
        .map_err(|_| "invalid team".into())
}

pub(super) fn provider(
    api: Api,
    state: &mut CaptureState,
    provider: *mut Object,
) -> Result<Option<Cause>, String> {
    match api.object_class_name(provider).as_str() {
        "CommanderSkillDamageProvider" => {
            let native = pointer(api, provider, "commanderSkill")?;
            let id = *state
                .provenance
                .skills
                .get(&native)
                .ok_or("damage from undeclared battle skill")?;
            Ok(Some(skill(id)))
        }
        "SupportUnitDamageProvider" => {
            let owner = pointer(api, provider, "fightMech")?;
            let Some(&Birth::Summon(id)) = state.provenance.births.get(&owner) else {
                return Err("landing impact has no summon skill".into());
            };
            // SupportUnitCreator.PerformAirDropDamage calls DamagePerformer.Perform
            // before its own CalculateHitActorDamage. Capture the first call
            // before any effect of the impact, including a lethal self-hit.
            if state.provenance.landed.insert(owner) {
                let maximum = invoke_value(api, owner as Obj, "GetMaxLife")?;
                provenance::summon_landed(state, owner, maximum)?;
            }
            Ok(Some(skill(id)))
        }
        _ => Ok(None),
    }
}

/// Diffusion can resolve in a later update outside DamagePerformer.Perform.
pub(super) fn performer(performer: *mut Object) -> DamageContext {
    let Some(api) = runtime_api() else {
        return DamageContext::default();
    };
    let provider = buff_field::<*mut Object>(api, performer, "damageProvider").unwrap_or_default();
    resolve_damage_context(provider)
}

pub(super) fn unit_death(
    death: Option<Death>,
    fallback: DamageAttribution,
) -> (UnitDeathReason, DamageAttribution) {
    match death {
        Some(Death::Suicide(source)) => (UnitDeathReason::Suicide, source),
        Some(Death::Dominion(source)) => (UnitDeathReason::DominionCore, source),
        Some(Death::TeamDefeated) => (UnitDeathReason::Combat, DamageAttribution::default()),
        Some(Death::Combat(source)) if source.source.is_some() => (UnitDeathReason::Combat, source),
        _ => (UnitDeathReason::Combat, fallback),
    }
}

fn resolve_skill(
    api: Api,
    state: &mut CaptureState,
    controller: *mut Object,
    mut index: i32,
    interruption: Option<(QVec3, usize)>,
    scope: &mut Scope,
) -> Result<(), String> {
    let commander = invoke_object(api, controller, "GetCommanderSkill")?;
    let skill_id = *state
        .provenance
        .skills
        .get(&(commander as usize))
        .ok_or("unbound battle skill")?;
    let sub_index = u32::try_from(index).map_err(|_| "negative sub-effect index")?;
    let (position, interrupted_by) = match interruption {
        Some(pair) => pair,
        None => (
            vec3(
                api.invoke_value(
                    controller,
                    "GetSubEffectPosition",
                    &mut [argument(&mut index)],
                )
                .map_err(|error| error.to_string())?,
            ),
            0,
        ),
    };
    let radius = invoke_value::<FixedPoint>(api, commander, "GetSubEffectRange")?.raw;
    let index = usize::try_from(skill_id - 1).map_err(|_| "skill index overflow")?;
    let identity = &mut state.provenance.identities.skills[index];
    identity
        .trigger_tick
        .get_or_insert(state.provenance.tick + 1);
    state.traces.push(NativeTrace::BattleSkillResolved {
        skill_id,
        team_id: identity.team_id,
        sub_index,
        position,
        radius,
        interrupted_by,
    });
    scope.skill = Some(skill_id);
    scope.birth = Some(Birth::Summon(skill_id));
    scope.effect = Some(skill(skill_id));
    scope.terrain = scope.effect;
    Ok(())
}

fn damage_source(actor: *mut Object, team: u32) -> DamageAttribution {
    DamageAttribution {
        source: Some(Cause::Pending(actor as usize)),
        source_team_id: Some(team),
    }
}

fn record_death(
    api: Api,
    state: &mut CaptureState,
    hit: NativeHitDamageInfo,
    actor: *mut Object,
    scope: Scope,
) -> Result<(), String> {
    let cause = if let Some(cause) = scope.death {
        cause
    } else if hit.is_suicide {
        let team = native_team(api, invoke_object(api, actor, "GetCurrentTeamController")?)?;
        Death::Suicide(damage_source(actor, team))
    } else {
        let active = ACTIVE_DAMAGE_CONTEXT.get().unwrap_or_default();
        Death::Combat(DamageAttribution {
            source: active.source,
            source_team_id: active.source_team_id,
        })
    };
    state.provenance.deaths.insert(actor as usize, cause);
    Ok(())
}

fn apply_scope(
    label: &str,
    observe: impl FnOnce(Api, &mut CaptureState, &mut Scope) -> Result<(), String>,
    call: impl FnOnce(),
) {
    let previous = ACTIVE.get();
    let mut next = previous;
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(api) = runtime_api() else { return };
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.armed
            && state.in_update
            && state.initialized
            && let Err(error) = observe(api, &mut state, &mut next)
        {
            state.fail(format!("{label}: {error}"));
        }
    }));
    if result.is_err() {
        super::abort(&format!("{label}: observation panicked"));
    }
    ACTIVE.set(next);
    call();
    ACTIVE.set(previous);
}

// Each method below returns void. The tuple spells the native argument types,
// excluding the receiver and the trailing IL2CPP MethodInfo pointer.
type Obj = *mut Object;
macro_rules! observe {
    ($($slot:ident, $hook:ident, $class:literal, $name:literal,
        ($this:ident $(, $param:ident : $type:ty)*), |$api:ident, $state:ident, $scope:ident| $body:block;)+) => {
        $(
            static $slot: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
            #[allow(clippy::too_many_arguments)]
            unsafe extern "C" fn $hook($this: Obj, $($param: $type,)* method: *const MethodInfo) {
                let trampoline = $slot.load(Ordering::Acquire);
                if trampoline.is_null() { return; }
                // SAFETY: install binds this trampoline to the signature declared below.
                let original: unsafe extern "C" fn(Obj, $($type,)* *const MethodInfo) =
                    unsafe { std::mem::transmute(trampoline) };
                apply_scope(concat!($class, ".", $name), |$api, $state, $scope| $body, || {
                    // SAFETY: forward the receiver, arguments and metadata unchanged.
                    unsafe { original($this, $($param,)* method) };
                });
            }
        )+
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        pub(super) fn install(api: Api) -> Result<(), String> {
            $(
                {
                    let class = api.class("GRFight.dll", "GameRiver.Fight", $class).map_err(|e| e.to_string())?;
                    let arity = 0 $(+ { let _ = stringify!($param); 1 })*;
                    let method = api.method(class, $name, arity).map_err(|e| e.to_string())?;
                    super::install_inline_hook(api, method, $hook as *const c_void, &$slot, concat!($class, ".", $name))?;
                }
            )+
            Ok(())
        }
    };
}

observe! {
    PERFORM, perform, "CSRC_Common", "PerformSubEffect", (controller, index: i32), |api, state, scope| {
        resolve_skill(api, state, controller, index, None, scope)
    };
    INTERRUPT, interrupt, "CSRC_Common", "InterruptSubEffect",
    (controller, index: i32, position: FixedVec3, shield: Obj), |api, state, scope| {
        resolve_skill(api, state, controller, index, Some((vec3(position), shield as usize)), scope)
    };
    CREATE, create, "SupportUnitCreator", "CreateMech", (creator), |api, state, scope| {
        let data = invoke_object(api, creator, "GetDataSource")?;
        let support = invoke_object(api, data, "GetSupportDataSource")? as usize;
        if let Some(id) = state.provenance.skills.get(&support) {
            scope.birth = Some(Birth::Summon(*id));
        } else if scope.skill.is_none() {
            let parent = invoke_object(api, data, "GetParent")? as usize;
            scope.birth = Some(Birth::Produced { parent, cause: ProductionCause::Production });
        }
        Ok(())
    };
    SPLIT, split, "DeadSummonController", "PerformDeadEffect", (controller, mech: Obj, data: Obj), |_api, _state, scope| {
        scope.birth = Some(Birth::Produced { parent: mech as usize, cause: ProductionCause::DeathSplit });
        Ok(())
    };
    COPY, copy, "IBEC_DeadSummon", "OnMechDead", (controller), |api, _state, scope| {
        let buff = buff_field(api, controller, "buff")?;
        let parent = pointer(api, buff, "source")?;
        scope.birth = Some(Birth::Produced { parent, cause: ProductionCause::BuffSummon });
        Ok(())
    };
    FIRE, fire, "GroundFireController", "PerformItemEffect", (controller, item: Obj, actor: Obj), |_api, state, scope| {
        scope.effect = Some(terrain_cause(state, item));
        Ok(())
    };
    APPLY, apply, "BuffItemController", "PerformItemEffect", (controller, item: Obj, actor: Obj), |_api, state, scope| {
        scope.effect = Some(terrain_cause(state, item));
        Ok(())
    };
    // Both Enter and ReEnableDisposableEffect call Perform before the
    // buff_applied boundary. The hit itself carries only the buff's team.
    CURRENT_LIFE, current_life, "IBEC_ChangeCurrentLife", "Perform", (controller), |api, _state, scope| {
        let buff = pointer(api, controller, "buff")?;
        scope.effect = current_life_cause(*scope, pointer(api, buff as Obj, "source")?);
        Ok(())
    };
    PERIODIC, periodic, "IBEC_ChangeLIfe", "Update", (controller), |api, state, scope| {
        let buff = pointer(api, controller, "buff")?;
        scope.effect = if let Some(&effect) = state.provenance.buff_effects.get(&buff) {
            Some(effect)
        } else {
            // Ignite and other actor-applied life changes keep Buff.source
            // even though the periodic hit carries no skill owner.
            let actor = pointer(api, buff as Obj, "source")?;
            (actor != 0).then_some(Cause::Pending(actor))
        };
        Ok(())
    };
    // OnExitFight clears addEnergyTick and recoverTick with a single
    // 64-bit store before the final snapshot. Preserve the updated timer.
    BARRIER_EXIT, barrier_exit, "AdvancedEnergyShieldController", "OnExitFight", (controller), |api, state, _scope| {
        if let Some(tick) = provenance::shield_recovery(api, controller)? {
            let shield = pointer(api, controller, "advancedEnergyShield")?;
            if shield != 0 {
                state.provenance.exit_recovery.insert(shield, tick);
            }
        }
        Ok(())
    };
    DEATH, death, "DeadEffectSystem", "OnActorDead", (system, hit: NativeHitDamageInfo, actor: Obj), |api, state, scope| {
        record_death(api, state, hit, actor, *scope)
    };
    DOMINION, dominion, "DeadEffectSystem", "TryProcessDeadImportantUnit", (system, mech: Obj), |api, _state, scope| {
        let team = native_team(api, invoke_object(api, mech, "GetCurrentTeamController")?)?;
        scope.death = Some(Death::Dominion(damage_source(mech, team)));
        Ok(())
    };
    LEAVING, leaving, "DeadEffectSystem", "OnMechChangeTeam", (system, mech: Obj, old: Obj, new: Obj), |api, _state, scope| {
        scope.death = Some(Death::Dominion(damage_source(mech, native_team(api, old)?)));
        Ok(())
    };
    COLLAPSE, collapse, "FightCoreSystem", "TryDstroyTower", (system), |_api, _state, scope| {
        scope.death = Some(Death::TeamDefeated);
        Ok(())
    };
    // Only Update uses the three-argument overload. OnMechDead and
    // OnFightEnd call the two-argument overload directly.
    TRANSLATE, translate, "TeamTranslationSystem", "ChangeTeam",
    (system, mech: Obj, recovery: FixedPoint, team: Obj), |api, _state, scope| {
        let previous_team_id = native_team(api, invoke_object(api, mech, "GetCurrentTeamController")?)?;
        let new_team_id = native_team(api, team)?;
        if previous_team_id != new_team_id {
            scope.team_change = Some((mech as usize, previous_team_id, new_team_id));
        }
        Ok(())
    };
    BURNING, burning, "RangeItemSystem", "CheckInteractableItems", (system, kind: i32, item: Obj, index: i32), |_api, state, scope| {
        if kind == 0 {
            scope.terrain = Some(terrain_cause(state, item));
        }
        Ok(())
    };
    OIL, oil, "RangeItemSystem", "CheckInteractableItems", (system, kind: i32, item: Obj, team: Obj, index: i32), |api, state, scope| {
        if kind == 1 {
            scope.terrain = first_fire(api, state, system, item)?;
        }
        Ok(())
    };
    ADD, add, "RangeItemSystem", "OnAddRangeItem", (system, item: Obj), |api, state, scope| {
        let source = scope.terrain.or_else(|| ACTIVE_DAMAGE_CONTEXT.get().and_then(|context| context.source));
        provenance::terrain_birth(api, state, item, source)
    };
    RANGE, range, "RangeItemEffect", "Perform", (effect, skill: Obj, count: i32), |api, _state, scope| {
        scope.terrain = Some(Cause::Pending(invoke_object(api, skill, "GetOwner")? as usize));
        Ok(())
    };
    EXPLOSION, explosion, "DeadExplosiveController", "PerformDeadEffect", (controller, mech: Obj, data: Obj), |_api, _state, scope| {
        scope.terrain = Some(Cause::Pending(mech as usize));
        Ok(())
    };
    ACID, acid, "DeadAcidRangeItemController", "PerformDeadEffect", (controller, mech: Obj, data: Obj), |_api, _state, scope| {
        scope.terrain = Some(Cause::Pending(mech as usize));
        Ok(())
    };
    MOVE, moving, "MoveAbilityRangeItemSystem", "EnableEffect", (system, mech: Obj, data: Obj), |_api, _state, scope| {
        scope.terrain = Some(Cause::Pending(mech as usize));
        Ok(())
    };
    REMAINS, remains, "IBEC_LeavingRangeItem", "OnMechDead", (controller), |api, _state, scope| {
        let buff = buff_field(api, controller, "buff")?;
        scope.terrain = Some(Cause::Pending(pointer(api, buff, "owner")?));
        Ok(())
    };
    HIT, hit, "BuffCycleController", "TriggerBuffOrBuffRangeItemFromHit",
    (controller, data: Obj, skill: Obj, targets: Obj, source: Obj, position: FixedVec3), |_api, _state, scope| {
        scope.terrain = Some(Cause::Pending(source as usize));
        Ok(())
    };
    SELECTOR, selector, "BuffCycleController", "TriggerBuffOrBuffRangeItemFromSelector",
    (controller, data: Obj, target: Obj, source: Obj), |_api, _state, scope| {
        scope.terrain = Some(Cause::Pending(source as usize));
        Ok(())
    };
}

/// `IsInteractable` only reports a boolean. Ask the same native quadtree
/// and overlap test for the first fire that reaches the new oil circle.
/// Use a private result list to avoid disturbing the controller's own list.
fn first_fire(
    api: Api,
    state: &CaptureState,
    system: Obj,
    oil: Obj,
) -> Result<Option<Cause>, String> {
    let controller = api
        .invoke(system, "GetGroundFireController", &mut [])
        .map_err(|e| e.to_string())?;
    if controller.is_null() {
        return Ok(None);
    }
    let items = invoke_object(api, controller, "GetItems")?;
    if super::list_count(api, items, 10_000)? == 0 {
        return Ok(None);
    }
    let class = api
        .object_class(items)
        .ok_or("native fire list has no class")?;
    let mut results = api.new_object(class).map_err(|e| e.to_string())?;
    // CircleRange consists of an FVector2 center and an FPoint radius.
    let mut circle = invoke_value::<[i64; 3]>(api, oil, "GetCircleRange")?;
    let method = api
        .method_with_parameter_types(
            controller,
            "GetItems",
            &[
                "GameRiver.Fight.CircleRange",
                "System.Collections.Generic.List<GameRiver.Fight.RangeItem>&",
            ],
        )
        .map_err(|e| e.to_string())?;
    api.invoke_raw(
        method,
        controller.cast(),
        &mut [argument(&mut circle), argument(&mut results)],
    )
    .map_err(|e| e.to_string())?;
    if super::list_count(api, results, 10_000)? == 0 {
        Ok(None)
    } else {
        Ok(Some(terrain_cause(
            state,
            super::list_item(api, results, 0)?,
        )))
    }
}

fn terrain_cause(state: &CaptureState, item: Obj) -> Cause {
    object_ref_from_pointer(item as usize, state)
        .map_or(Cause::Pending(item as usize), Cause::Known)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_life_effect_with_no_actor_keeps_its_enclosing_source() {
        let terrain = Cause::Known(ObjectRef::new(ObjectKind::Terrain, 3));
        let scope = Scope {
            effect: Some(terrain),
            ..Scope::default()
        };
        assert_eq!(current_life_cause(scope, 0), Some(terrain));
        assert_eq!(current_life_cause(scope, 11), Some(Cause::Pending(11)));
    }
}
