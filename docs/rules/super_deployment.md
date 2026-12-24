# Travelling units

A formation deployed onto a flank travels there: it opens the next fight in
travel and arrives during it. Its units stand where their layout put them from
the first tick. They start on part of their life, heal once a second, and all of
a side's travelling units arrive together once the travel time is up. Until then
they can be struck and killed, but do nothing themselves.

## On the field, not in it

A travelling unit is one of its side's units from the start:
`FightTeam.activeMeches` holds it and `FightCoreSystem.TeamUpdate` counts it
alive, so a side whose other units are dead has not lost. A search finds it and a
shot kills it: `FightActor.IsValidTarget` asks only whether it is visible and
alive. What travel withholds is its own update, because `TeamUpdate` skips
`FightMech.Update` for a unit with `FightMech.IsSuperDeployment` set. Its skill
does not search, fire or cool, its motion does not move, and its buffs do not
run.

It has no RVO agent while it travels either: `MotionController.EnterFight`
skips `RVOControllerFixed.Active` for it, so other units walk through where it
stands. The presearch that gives every unit its first lock gives it one too.
The skill's attack target is searched only by the unit's own update, so the
recording names none until the first update after it arrives.

The same skip applies while a decided fight drains its remaining work:
`TeamUpdate` does not run the travelling unit's non-fighting skill update
either. Its presearch lock remains until final fight exit, even if the
target has died. Final `ExitFight` clears that lock and takes the unit out
of travel.
The skip also preserves its sampled attack interval during a temporary
absence of enemies: waiting for summons does not reset a travelling unit's
interval to the unstaggered value.
The travelling unit's clock is held once per tick, so that pause does not
subtract extra elapsed time before arrival.

Its formation stands where a settled one does, turned to face the middle
([`unit-rules.md`](../spec/simulation/unit-rules.md)).

## Life and arrival

`SuperDeploymentController.EnterTravel` sets each unit's life to its maximum
times `superDeploymentLifeRate`, an FPoint product truncated to an integer:
0.4, stored a hair under it, so 4813 starts at 1925.
[`constants.super_deployment`](../../catalogs/README.md) holds the
rate and `superDeploymentTravelTime`, 8 seconds, as
[`extract-super-deployment.py`](../../mechcore-tools/python/mct/pack/extract_super_deployment.py)
reads them from `Config`.

Each side has one `SuperDeploymentController`. `SuperDeploymentSystem` updates
after `InterceptSystem`, and each controller that still holds a travelling
unit runs `SuperDeploymentController.Update`, in this order:

1. It adds the logic delta to its travel time and its recovery time, both
   FPoint seconds starting at zero.
2. When the recovery time reaches a second, it takes a second off and heals
   every travelling unit by its maximum life times one less the rate, divided
   by the travel time.
3. When the travel time reaches `TravelTime()`, `FinishTranvel` brings every
   travelling unit in: in the list's order, it activates each unit's movement
   where it stands and takes it out of travel. Activating makes the unit's RVO
   agent, and the first tree built after reads a new agent's position as zero
   ([rvo.md](../spec/simulation/rvo.md#the-first-tree)), so in the first solve
   after the arrival no arriving unit is another's neighbour.

Both comparisons are `FPoint.op_GreaterThanOrEqual`, which counts a value within
43 raw below as equal. Twenty logic deltas are a second less 16 raw, so the
first two heals land on ticks 20 and 40, and the third on 61, once the
remainder has run out. The eighth heal and the arrival share tick 161.

`TravelTime()` is the travel time times one plus the side's
`FightTeam.superDeploymentTimeChangeRate`. Quick Teleport's `-0.5` sets that
rate through `FightTeam.SetSuperDeploymentTimeChangeRate` and halves the
travel. Quick Teleport is the one officer that sets it, and the pool deals it
once, so a side has at most one rate to set; the setter does not add, and a
layout cannot hold Quick Teleport twice
([layout.md](../spec/document/layout.md#军官officers)).

A unit that dies while travelling leaves the list through
`SuperDeploymentController.OnMechDead`, after the travel update of that tick.
Recovery checks `FightActor.IsAlive`, but arrival processes the whole retained
list: a unit struck to zero life on its arrival tick still exits travel before
its `FightMech.OnDead` callback. A side whose travelling units all
died stops counting. Nothing waits for travel to finish: a fight can end with
units still travelling.

For an ordinary unit, `DeadEffectSystem.Update` deactivates its effects after
`FightMech.OnDead` and its listeners return. The travel death listener can
therefore exit travel and restore effects before that final deactivation.
Summons instead deactivate their effects within `FightMech.OnDead`, before
its listeners.

## Corrections

Officers, technologies, equipment and Energy Tower skills write onto a
travelling unit as they write onto any other, when the fight is built:
`EffectProvider.AddEffect` calls each data source's `AddData` without asking
about travel. So a travelling unit starts on its share of its corrected life
and heals by its corrected maximum. What travel holds back is
`EffectProvider.ActiveCheck`; corrections owned by activation wait with it.

**A search-target provider's ranges and preference wait for arrival.**
Deactivating the provider removes its domain-specific range and search-offset
entries and returns the selector to `Normal`
(`SearchTargetSpecificProvider.DoDeactive`). Presearch therefore uses the
shorter range without that domain preference while the unit travels.
Arrival's `DoActive` writes those entries back and changes the selector to
`DistanceIntensify`.

**Fight exit ends travel.**
If the fight exits before arrival, `SuperDeploymentController.OnExitFight`
calls `ExitTravel` for every remaining unit and clears the travel list. This
activates its effects and takes it out of travel without the movement
activation that normal `FinishTranvel` performs. Providers read the owner's
current side, including a unit turned while travelling.

**Whether a travelling unit's extra weapons are on does not change the fight.**
A unit placed on a flank has its effects switched off
(`BattleSystem.OnEnterSuperDeployment`, `FightEffectSystem.DeactiveEffect`),
the skills an extra weapon technology adds with them
(`ExtraSkillProvider.DisableSkill`), and all are switched on as it arrives
(`SuperDeploymentController.ExitTravel`, `FightEffectSystem.ActiveEffect`). So
the order a match placed the unit and researched its technologies decides
whether its extra weapons are on through the travel: a technology researched
after the unit's last deployment action stays on. A layout states neither
order, and the game fights every travelling unit of a layout with its extra
weapons off. It makes no difference: a travelling unit does not update, and
from its arrival it is the same unit either way. Blue's two Fire Badgers of
replay `2324_20260925--134259672`, bought onto the two flanks in round 3 with
Scorching Charge researched after both, the one a commander skill, an item and
an upgrade then passed off and the other on, fight that round as its layout
does from tick 161 on, every tick before differing only in that charge. A
recording therefore reads no skill of a travelling unit
([mcfr.md](../spec/mcfr/mcfr.md#武器技能skills)).

**A production line makes nothing on the way.** Switching a travelling unit's
effects off disables its lines (`SupportUnitProvider.Deactive`,
`SupportUnitSystem.Disable`), which count their interval on and make nothing,
and arriving enables them (`SupportUnitProvider.Active`). The interval has run
out by then, so a line makes its first batch on its first update after the
arrival, tick 161, and its next ones every interval from there.

**A Barrier rises as its unit arrives.** Switching the effects off
deactivates the shield a unit carries (`AdvancedEnergyShieldProvider.
DoDeactive`, `AdvancedEnergyShieldSystem.DeactiveEnergyShield`): it stands
from the first tick, inactive and empty. Arriving activates it with a reset
(`DoActive`, `ActiveEnergyShield`), full, after every other active shield of
its side. If EMP holds the arriving unit's technologies off, activation
still fills its Barrier: the effect manager then disables it and saves that
energy. The battlefield shield remains inactive and empty until EMP ends,
when enabling the controller restores the saved energy. The source lock
checked by `EffectProvider.ActiveCheck` is its unit-state lock, not EMP.

**A unit's own shield and its repair wait for the arrival too.** The shield
closes with the effects (`EnergyShieldProvider.DoDeactive`) and stands empty
on the way; arriving opens it full (`DoActive`). The repair leaves its side's
(`AutoRecoveryEffectProvider.DoDeactive`, `AutoRecoverySystem.RemoveMech`),
so the travel's heals are a travelling unit's only ones, and arriving adds it
back reset (`DoActive`, `AutoRecoverySystem.AddMech`): its start clock runs
from the arrival.

## Evidence

### Recorded

- A travelling Void Eye struck to zero life on its arrival tick enables its
  aerial mode before its death callback samples the death position:
  `tests/super_deployment/lethal-hit-on-flight-arrival.yaml`.

- A travelling Fortress retains its sampled interval of 35 while the enemy
  side is empty on ticks 75–77 before more summons arrive. It still reads
  35 when travel ends on tick 161:
  `tests/super_deployment/paused-fight-keeps-sampled-interval.yaml`.

- A Hacker turned while travelling exits travel on the fight's last tick,
  activating its extra skills and Barrier on its current side:
  `tests/shield/captured-traveller-at-fight-end.yaml`.

- A travelling unit wearing Photon Coating activates its buff controller
  on arrival, and an existing EMP does not disable that equipment source:
  `tests/equipment_buff/photon-coating-arrives-with-disabled-tech.yaml`.

- A travelling unit stands where its layout put it and starts on 0.4 of its
  life. It heals on ticks 20, 40, 61 and every twenty ticks after, arrives on
  161, and names no attack target until it has updated:
  `tests/super_deployment/arrives.yaml`.
- Travelling units can be struck and killed, both sides travel at once, and
  the survivors arrive together:
  `tests/super_deployment/struck-while-travelling.yaml`.
- Officers, equipment, technologies and Energy Tower skills correct a
  travelling unit from the first tick:
  `tests/super_deployment/officers-and-equipment.yaml`,
  `tests/super_deployment/technologies.yaml`,
  `tests/super_deployment/energy-tower-skills.yaml`.
- Travelling units with extra weapons, on either flank of either side, fight
  from their arrival as units that did not travel: `tests/super_deployment/extra-weapons.yaml`.
- A travelling Phantom Ray presearches without Ground Targeting's range
  increase and retains that first lock; the domain range returns on arrival:
  `tests/super_deployment/domain-range-waits-for-arrival.yaml`.
- Travelling Wasps with Aerial Specialization presearch a tower without
  their domain preference, which returns on arrival:
  `tests/super_deployment/search-preference-waits.yaml`.
- Whether a travelling unit's extra weapon is on changes nothing but that
  weapon's own state before its arrival: recorded from their replays, these
  two rounds differed from their layouts' fights on ticks 1 to 160 in that
  state alone, `tests/corpus/134259672-r3.yaml`,
  `tests/corpus/201370830-r7.yaml`.
- Quick Teleport halves the travel, with four heals of a quarter of 0.6:
  `tests/super_deployment/quick-teleport.yaml`.
- A travelling Raiden's Tank Production Line makes its first Tanks on tick
  161, as the Raiden arrives, and every 260 ticks after:
  `tests/super_deployment/production-waits-for-arrival.yaml`.
- A travelling Tarantula's Spider Mine, a support skill's line, lays its first
  two mines on tick 161, as the Tarantula arrives, and two each 300 ticks
  after: `tests/super_deployment/support-skill-lays-on-arrival.yaml`.
- A travelling Fortress's Barrier stands inactive and empty until tick 161
  and rises full as the Fortress arrives:
  `tests/super_deployment/barrier-rises-on-arrival.yaml`.
- A travelling Fortress arriving under EMP saves its full Barrier energy
  while keeping the battlefield shield inactive, then restores it when EMP
  ends: `tests/super_deployment/barrier-restores-after-arrival-under-emp.yaml`.
- Two travelling Phoenixes' own shields stand empty until tick 161 and open
  full then, and their Nano Repair Kit repairs nothing on the way and first
  on tick 181: `tests/super_deployment/own-shield-and-repair-wait.yaml`.
- A squad that arrives together is solved once with none of its members among
  another's RVO neighbours, and walks off where a squad whose members saw each
  other would stand blocked: `tests/corpus/134270595-r2.yaml`.

### Read

- Fight exit takes every remaining unit out of travel without activating
  movement: `SuperDeploymentSystem.OnExitFight`,
  `SuperDeploymentController.OnExitFight`,
  `SuperDeploymentController.ExitTravel`. Normal arrival activates movement
  first: `SuperDeploymentController.FinishTranvel`.

- A travelling unit is counted alive and not updated:
  `FightCoreSystem.TeamUpdate`, `FightMech.IsSuperDeployment`.
- It has no RVO agent until it arrives: `MotionController.EnterFight`,
  `RVOControllerFixed.Active`.
- Its life and the controller's update: `SuperDeploymentController.EnterTravel`,
  `SuperDeploymentController.Update`, `SuperDeploymentController.TravelTime`,
  `SuperDeploymentController.FinishTranvel`.
- A unit that dies leaves the travel: `SuperDeploymentController.OnMechDead`.
- Ordinary units deactivate effects after their death listeners; summons
  deactivate within their own callback: `DeadEffectSystem.Update`,
  `FightMech.OnDead`, `FightMech.IsSummonMech`.
- The order of the systems: `FightController.AddModules`.
- Corrections are written without regard to travel: `EffectProvider.AddEffect`,
  `EffectProvider.ActiveCheck`.
- Domain-specific range and search-offset entries are removed during
  travel and restored on arrival with the selector's preference:
  `SearchTargetSpecificProvider.DoDeactive`,
  `SearchTargetSpecificProvider.DoActive`, `FightSkill.ChangeSearchTargetType`.
- Placing a unit on a flank switches its effects off and arriving switches
  them on: `BattleSystem.OnEnterSuperDeployment`,
  `FightEffectSystem.DeactiveEffect`, `SuperDeploymentController.ExitTravel`,
  `FightEffectSystem.ActiveEffect`, `ExtraSkillProvider.DisableSkill`.
- A production line is disabled with its unit's effects and enabled with
  them: `SupportUnitProvider.Deactive`, `SupportUnitProvider.Active`,
  `SupportUnitSystem.Disable`, `SupportUnitSystem.Enable`.
- A carried shield is deactivated with its unit's effects and activated,
  refilled, with them: `AdvancedEnergyShieldProvider.DoDeactive`,
  `AdvancedEnergyShieldProvider.DoActive`,
  `AdvancedEnergyShieldSystem.ActiveEnergyShield`,
  `EffectProvider.ActiveCheck`, `EffectProvider.IsLockedEffect`.
- Activation precedes the disabling modifiers, so EMP saves a newly active
  Barrier's energy for restoration: `FightEffectMananger.ActiveEffect`,
  `FightEffectMananger.RefreshOtherEffect`,
  `AdvancedEnergyShieldProvider.DisableEffect`,
  `AdvancedEnergyShieldProvider.EnableEffect`,
  `AdvancedEnergyShieldController.Disable`,
  `AdvancedEnergyShieldController.Enable`.
- A unit's own shield closes and opens with its effects, and its repair
  leaves and rejoins its side's: `EnergyShieldProvider.DoDeactive`,
  `EnergyShieldProvider.DoActive`, `AutoRecoveryEffectProvider.DoDeactive`,
  `AutoRecoveryEffectProvider.DoActive`, `AutoRecoverySystem.RemoveMech`,
  `AutoRecoverySystem.AddMech`.

### Not established


- **The order of two sides' travelling units in the list**, beyond the
  identity order the recordings agree with.
- **A travelling unit's generic effect providers beyond those recorded
  above.** Travel's `ActiveCheck` gates their activation on arrival; the
  buff-controller and production-line cases have recordings, but those
  do not establish every other provider.
