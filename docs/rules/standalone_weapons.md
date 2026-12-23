# Standalone weapons

How a unit whose weapons are each a skill of their own fights: the four guns
of the Mountain and of the War Factory. Each [unit's `attack`](../../catalogs/README.md) marks them
`weapons.mode: standalone`, gives each weapon's arc under `weapons.arcs` and
what it turns about under `weapons.mount`, and sets `default_rotation_search`;
the War Factory's also gives its guns' own `weapons.rotation_speed` and sets
`mech_search`. `mechcore-tools/scripts/extract/extract-units.py` writes them all from the
unit's `MechData` and its main skill's weapons.

## A batch of main skills

A unit whose `MechData.weaponMode` is `Standalone` has its main skill made by
`FightSkillFactory.Create` as a `FightSkillBatch` of one `FightSkill` per
weapon, and `FightSkillBatch.Init` makes every one of them a main skill. No
`SkillGroup` holds them together, so none of a group's rules reach them:

- **Each weapon searches, locks and fires on its own.** Two weapons may hold
  two targets, or one; nothing keeps one off what another holds, and none
  waits for another to attack before it starts.
- **Each weapon has its own range.** `FightSkill.GetAttackRange` adds the ten
  metres a grouped skill gets from its parent only to a skill a group
  parents; a standalone weapon's skill reaches as far as the unit's range.
- **Each weapon fires its own shots**, from its own weapon, at a point its own
  target offset draw gives, and measures its attack angle from its own
  weapon's rotation. A burst is each weapon's own: its offsets drawn as it
  begins, its projectiles its interval apart from its own first, its blow
  counted once its last is out.
- **A burst still releasing checks nothing.**
  `ProjectileMultiAttackPerformer.IsEnableCheckTarget` answers
  `performIndex == 0`, so `SkillAttackState.Update` asks no check, and no
  quick switch, until the burst is out: a weapon whose target dies goes on
  firing the burst where it aimed and naming the dead target, and the unit
  holds it, idle, through the update its last projectile leaves.
- **Each weapon's search is a main skill's**: it is prepared as the tick opens
  (`FightCoreSystem.PreCalculate`), on where every unit stood then.

What the batch answers for the unit as a whole is the first of its weapons
that answers: its lock is the first weapon's that holds one
(`FightSkillBatch.GetLockTarget`), and its target is in range when any
weapon's is (`FightSkillBatch.IsAttackTargetInAttackRange`).
`FightSkillBatch.RotateWeaponTo` turns nothing: the motion turns no weapon of
a batch.

## Weapons that turn within an arc

Each gun has a resting angle from what it is mounted on,
`WeaponData.defaultAngle`. A weapon whose `rotateAngleLeft` and
`rotateAngleRight` are both set turns within that arc of its rest, which need
not be as wide on one side as on the other; one with either side negative
turns freely (`FightWeapon.rotateType`). The arc's weapon is a
`RotationLimitFightTransform` whose parent the skill's `weaponMountNode`
names: the mech body, the turret (`FightMech.mechBody`), for `MechBody`, which
the Mountain's guns are, and the unit's root, its chassis, for `Default`,
which the War Factory's are.

- **It turns towards its own skill's lock**, in `FightSkill.Update` after the
  skill's state has updated (`RotationLimitFightTransform.RotateTo`), at the
  skill's own weapon rotation speed where it has one
  (`SkillData.extraWeaponRotateSpeed`, the War Factory's) and the unit's
  otherwise. A weapon whose skill holds no lock, cooling or idle, stays where
  it points.
- **It is then held within its arc**, `FightUtility.ClmapRotation` between
  the rest less the left side and the rest plus the right, the rest being
  the parent's rotation plus the default angle
  (`RotationLimitFightTransform.CalculateRotationRange`). The parent turns
  after the skills, so the arc is the one it made before it turned on that
  tick, and a weapon at its arc's edge is carried with it.
- **A check sees the rotation of the tick before**: the state updates first,
  so whether a weapon faces its target is asked of where the weapon pointed
  before it turned on that tick.
- **The guns enter the fight with the unit's facing.** The fight's first
  search (`PresearchTargetController.SearchTarget`) asks the batch to search,
  which its first gun does, and turns the unit to that gun's lock
  (`FightMech.UpdateRotation`); every gun takes that rotation and is held
  within its arc on its first update.
  This presearch sets no attack target. The first gun checks for a wall in
  its first idle update; a War Factory can replace that lock with a wall
  then, and another wall can replace it only on a later check.

## Searching from the rest

A skill whose data sets `useDefaultRotationSearchTarget` scores its search
candidates from where its weapon rests rather than from where it points
(`FightSkillBase.IsUseDefaultRotationSearchTarget`,
`ScoreRatingTargetSelector.Selector.CalculateRotationData`). A weapon held
to an arc passes over a candidate outside its arc widened by the attack angle
on its side, its left side to the left and its right to the right, as a
candidate out of range is passed over; a weapon that turns freely has no such
window but is still scored from its rest. So the Mountain's first gun,
resting ten degrees off the turret, takes a target to that side of one
straight ahead. Each gun's skill searches so from its own rest, whatever the
others hold: when every gun's check fails on one tick, the last to search
still scores from its own rest and window, and a building inside its window
but out of its range can outscore a unit in range outside it.

## The turret and the motion

The turret turns only in the motion: `MotionAttackState.AttackRotate` and the
move state's turn call `FightMech.RotateBodyTo` towards
`MotionController.CalculateTargetDirection`. What the motion follows depends
on whether the unit searches for itself.

### A unit that searches for itself

A unit whose `MechData.isEnableMechSearchTarget` is set, the War Factory, runs
a `MechSearchTargetController` of its own, and `FightMech.SetMotionAttackerAfterSkill`
makes the unit itself its motion's attacker:

- **Its own search.** `MechSearchTargetController.Update` runs first in the
  unit's update, before its skills. While `FightMech.GetMainSkill`'s
  `FightSkillBase.GetFirstSkill` is in `Attack` state
  (`SkillStateController.IsAttackState`), or while its lock lives and the
  timer has not run out (`SearchTargetController.CanStartSearch`), it only
  counts its timer down (`SearchTargetController.RefreshSearchTargetTime`) and
  keeps its lock; otherwise it searches and waits ten updates: a search
  every eleventh update. It scores from where the unit stands and its root
  points as it updates, over the whole turn. Its normal selector receives
  the opponent's actor list, preserving that list's order when scores tie,
  rather than a spatial-tree query (the unit's `GetMainTransform`
  and `IsUseDefaultRotationSearchTarget`), and falls back on any live enemy,
  a tower among them (`MechSearchTargetController.SearchLockTarget`).
- **No skill hands it a lock.** `FightSkill.ChangeLockTarget` hands the owner
  a main skill's lock only when the owner does not search for itself
  (`ISkillOwner.IsMechSearchTargetEnabled`). The unit's lock is its search's
  alone, whatever its guns lock.
- **The motion goes after the unit's lock.** It is idle without one
  (`FightMech`'s `IsLockTargetAvaliable`), walks on it, and turns the turret
  to it. It attacks once the lock is nearer than the main skill's range less
  a metre (`FightMech`'s `IsActorInAttackRange`), edge to edge where the units
  stand as it updates. This distance check does not test the retained lock's
  visibility: the unit's motion may remain attacking as that lock burrows,
  although its guns cool and drop their own locks. Within that range, a skill locking the same target in
  any state except idle lets the motion attack. Otherwise, when a battlefield
  shield covers the lock, the unit stays moving until its edge distance to
  the shield's fight transform is strictly below its main range
  (`IsAttackTargetInAttackRange`). The transform is the owner's for a carried
  shield, or the placed shield's own transform with zero radius; it is not
  the shield's spherical coverage radius. An attacking motion whose lock is
  out of range changes
  to its move state, and neither turns nor walks until the update after.
  A Move Attack command does not change who supplies that target: a gun
  entering cooling and dropping its lock does not interrupt the turret's
  turn towards the mech's own lock on that update.
- **Each gun starts and fires in its own update**, the first among them: none
  waits for the motion to attack.
- **A won fight goes on after it.** When the other side has no unit left, the
  skills drop their locks but not the unit's, and its motion walks on to the
  tower its search took until the fight's last tick, which clears it. A skill
  leaving the fight on the updates between (`FightSkill.ExitFight`) leaves
  the motion alone too, so the turret turns to that tower from the first
  update after the last enemy dies.

### A unit that does not search for itself

The Mountain's motion follows one of its weapons, the one whose skill is
`MotionController.attacker`:

- **The first weapon holds the motion as the unit is made**
  (`FightMech.SetMotionAttackerAfterSkill` takes the batch's first skill).
- **A weapon takes it when its search ends** (`FightSkill.SearchLockTarget`
  calls `ISkillOwner.SetAttacker`), unless the weapon that holds it is
  another that holds a lock. A weapon taking a fresh lock does not draw the
  motion off one that keeps its own.
- **The motion goes after that weapon's lock**, and is idle while it holds
  none or its lock is dead, whatever the others hold. A gun still releasing
  a burst at a dead target does not stop motion held by another gun with a
  live lock. An attacking motion stays in its attack while the controlling
  weapon's target is in its range. A moving motion enters attack by the same
  weapon's range check, including its shield attack point when a shield
  replaces the actor target; the core's target and range do not decide it.
- **An idle fallback also follows that weapon.** With no attack target,
  `AutoMoveBehaviour` reads its current attacker's idle flag and lock for
  `IsLockTargetInTouchRange`. A side gun switching to a farther alive-only
  fallback makes the body walk towards that lock even while the core's
  fallback stays close enough to stand still.
- **The turret turns to that weapon's lock**
  (`MotionController.CalculateTargetDirection`), even while the weapon is
  idle on a lock its fallback search took and names no target.
- **Every weapon starts in its own skill update.** The first weapon starts
  on its own target once that target is in its range and weapon angle,
  including while the motion still walks towards another weapon's lock.
- **Selecting the same lock does not announce a lock change.** A search
  that retains its target leaves the unit's lock alone unless that weapon
  also takes or retains the motion; taking the motion publishes its lock.

## Evidence

### Recorded

- A War Factory's first gun replaces its presearch unit lock with one wall
  block on its first update, then the nearer block on its next check:
  `tests/search/presearch-defers-wall-replacement.yaml`.

- A War Factory's own search keeps the first of equally scored nearby
  Crawlers while an idle gun searches for another:
  `tests/mech_search/tied-crawlers-use-actor-list.yaml`.

- Mountain enters attack at its controlling side gun's shield range while
  the core stays idle: `tests/mountain/motion-at-sibling-shield.yaml`.
- Mountain leaves idle towards its controlling side gun's new fallback
  while its first guns retain their nearer fallback:
  `tests/mountain/idle-side-gun-movement-lock.yaml`.

- A side gun holds Mountain's motion towards a tower while the first gun
  takes a unit and starts attacking independently, without pulling the body
  towards its own target: `tests/mountain/independent-gun-motion.yaml`.
- A side gun retaining its dead lock leaves the motion idle while the core
  cools on a fresh target; a live side-gun lock keeps it attacking and turning
  while the core releases a burst at a dead target:
  `tests/multi_attack/mountain-dead-motion-lock.yaml`.

- A War Factory keeps moving towards a shield-covered tower while all skills
  locking that tower are idle, then enters attack as one leaves idle:
  `tests/mech_search/covered-tower-motion.yaml`.
- Four weapons hold three targets at once, each turning to its own:
  `tests/mountain/m3-crawler-1787720817.yaml`, ticks 72 to 75.
- A weapon at the edge of its arc is set on it in one tick, further than it
  turns: the second gun, on tick 122 of
  `tests/mountain/m6-formations-1787720817.yaml`.
- The turret stays on the target two weapons fire at while the two others
  turn idle to a fresh lock: `tests/mountain/m6-formations-1787720817.yaml`,
  ticks 122 to 124.
- The turret turns to the lock of the only weapon holding one while the
  others cool: `tests/mountain/m6-formations-4242.yaml`, ticks 105 to
  110.
- While the unit moves, the turret keeps to the first weapon's lock as the
  others take theirs, and turns when the first takes another:
  `tests/mountain/m6-formations-4242.yaml`, ticks 61 to 63.
- The motion stays in its attack with no mech lock while three weapons
  attack and the fourth cools: `tests/mountain/m6-formations-4242.yaml`,
  ticks 94 to 100.
- The motion goes idle as the last weapon to update drops its lock, though
  three hold a lock out of range, and stays idle:
  `tests/mountain/m6-formations-4242.yaml`, ticks 113 to 123.
- The Mountain fights each of the six standard layouts on both seeds:
  `tests/mountain/`.
- The War Factory's guns are held about its chassis: the chassis turns on
  tick 9 and two guns at the edges of their arcs follow it on tick 10 while
  the turret stays: `tests/war_factory/m1-mirror-4242.yaml`.
- The War Factory enters the fight facing its first gun's lock, scored from
  that gun's rest well off its nose; its guns start at that facing, two of
  them set at once on the edges of their arcs, and one turns four and a half
  degrees a tick: `tests/war_factory/m3-crawler-4242.yaml`, ticks 1
  to 3.
- A War Factory's motion remains attacking on its own retained lock when
  that Sandworm burrows; its guns cool and drop their locks:
  `tests/mech_search/hidden-lock-keeps-motion-in-range.yaml`, ticks 20 to 22.
- A War Factory under a Mobile Beacon keeps turning to its mech lock when
  its core gun enters cooling and drops its own lock:
  `tests/mech_search/command-core-cooling-keeps-turret-turn.yaml`.
- The War Factory's own lock stays on its first search's while its guns lock
  others, and changes on its next search, eleven updates on:
  `tests/war_factory/m6-formations-4242.yaml`, ticks 1 and 12.
- Its motion keeps moving and turns its turret to a lock that is in its
  guns' range but not nearer than a metre less, and attacks on the next;
  its first gun starts its attack while the motion moves:
  `tests/war_factory/m6-formations-4242.yaml`, ticks 12 and 13.
- Its attacking motion, its new lock out of range, changes to moving and
  turns only from the next update:
  `tests/war_factory/m6-formations-4242.yaml`, ticks 137 and 138.
- With the Rhino dead, its motion walks on to the tower its search took, and
  the fight's last tick clears the lock:
  `tests/war_factory/m2-rhino-4242.yaml`, ticks 104 and 105.
- A won fight that runs on while a shot is still in flight: its turret turns
  to that tower at its rotate speed from the update after the Rhino dies, while
  its skills leave the fight:
  `tests/production/sledgehammer-production-level-4.yaml`, ticks 288
  to 290.
- The War Factory fights each of the six standard layouts on both seeds:
  `tests/war_factory/`.

- Saturation Bombardment's four weapons each fire a burst of four on their
  own schedules, and go on through the death of the Rhino the third killed,
  naming it through tick 100 and taking the next at 101:
  `tests/multi_attack/mountain-saturation_bombardment.yaml`.

### Read

- Presearch asks for the lock and updates facing without searching the
  attack target: `PresearchTargetController.SearchTarget`,
  `FightSkillBatch.SearchLockTarget`, `FightSkill.SearchLockTarget`,
  `SkillIdleState.TryPerform`.

- Each independent skill starts from its own idle update:
  `SkillIdleState.TryPerform`, `SkillIdleState.TryStartAttack`,
  `FightSkill.CanStartAttack`.
- A burst checks nothing after its first projectile:
  `ProjectileMultiAttackPerformer.IsEnableCheckTarget`, `SkillAttackState.Update`.
- The batch: `FightSkillFactory.Create`, `FightSkillBatch.Init`,
  `FightSkillBatch.GetLockTarget`, `FightSkillBatch.IsAttackTargetInAttackRange`,
  `FightSkillBatch.RotateWeaponTo`, `FightSkill.GetAttackRange`.
- The arcs: `FightWeapon.rotateType`, `SkillData.weaponMountNode`,
  `SkillData.extraWeaponRotateSpeed`, `RotationLimitFightTransform.RotateTo`,
  `RotationLimitFightTransform.CalculateDefaultRotation`,
  `RotationLimitFightTransform.CalculateRotationRange`,
  `FightUtility.ClmapRotation`, `FightSkill.Update`.
- The search: `FightSkillBase.IsUseDefaultRotationSearchTarget`,
  `ScoreRatingTargetSelector.Selector.CalculateRotationData`,
  `FightCoreSystem.PreCalculate`.
- The turret: `MotionAttackState.AttackRotate`, `FightMech.RotateBodyTo`,
  `MotionController.CalculateTargetDirection`.
- The weapon that holds the motion: `FightMech.SetMotionAttackerAfterSkill`,
  `FightSkillBatch.GetSkills`, `FightSkill.SearchLockTarget`,
  `FightMech.SetAttacker`, `MotionController.SetAttacker`,
  `AutoMoveBehaviour.GetTargetPosition`. `FightSkill.ChangeLockTarget`
  returns immediately for an unchanged target; `FightSkill.SearchLockTarget`
  also publishes the lock when it hands the motion to that skill.
- The unit's own search: `MechSearchTargetController.Update`,
  `MechSearchTargetController.SearchLockTarget`,
  `OpponentController.actors`,
  `SearchTargetController.CanStartSearch`, `MechData.isEnableMechSearchTarget`,
  `PresearchTargetController.SearchTarget`, `FightMech.UpdateRotation`,
  `FightMech.ChangeLockTarget`.
- The motion's attacker: `FightMech.SetMotionAttackerAfterSkill`,
  `MotionMoveState.Update`, `MotionAttackState.Update`,
  `MotionController.ChangeToAutoMove`, `AutoMoveBehaviour.IsActive`,
  `AutoMoveBehaviour.IsIdle`, `AutoMoveBehaviour.IsLockTargetInTouchRange`,
  `FightSkill.ChangeLockTarget`,
  `FightSkill.ExitFight`.
- The unit's range checks: `IAttacker.IsActorInAttackRange`,
  `IAttacker.IsAttackTargetInAttackRange`, `FightSkill.GetLockTarget`,
  `SkillStateController.IsIdleState`, `FightCalculator.IsActorInEnergyShield`,
  `FightEnergyShield.GetFightTransform`, `FightTransform.Distance2D`,
  `FightTransform.radius`.

### Not established

- **Which attacker the Mountain's motion asks.**
  `FightMech.SetMotionAttackerAfterSkill` hands the motion of a unit that
  does not search for itself the batch's first skill, which alone would leave
  the motion idle whenever the first gun cools; the recordings show it going
  after the mech's lock and the turret after another gun's. The rules under
  "A unit that does not search for itself" are what the recordings show.
  `FightSkill.SearchLockTarget` hands the motion to a skill that is not the
  main searcher while the main searcher holds no lock (`extra_weapons.md`);
  whether that is what makes the Mountain's is not checked.
- **Whether the unit's own search is prepared.** The War Factory's is scored
  where the units stand as it updates; no recording has told that from where
  they stood as the tick opened.
- **Technology and equipment.** No technology of the Mountain's or the War
  Factory's is read, the War Factory's production among them, nor an
  equipment that changes a weapon's arc or the batch.
