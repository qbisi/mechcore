# RVO movement avoidance

## Scope

This contract defines fixed-point sampled RVO as the build performs it: the agent inputs, the four-tick pipeline, how a neighbour becomes a velocity
obstacle, and how a velocity is solved. It reproduces the combat movement
behaviour of the native `GRPF.RVO.Sampled.Agent`, `RVOAgentFixed` and
`RVOControllerFixed`. It is not a general RVO library, and nothing here should
be read as the algorithm rather than as this build's version of it.

The implementation is `crates/simulation/src/fight/rvo.rs`, entered from the combat
loop at `crates/simulation/src/fight/motion.rs::step_rvo`. The neighbour index it
queries is [quadtree.md](quadtree.md).

This module is agent-agent avoidance and nothing else. Target selection uses a
different quadtree in `crates/simulation/src/fight/search.rs`, with different data
structures, capacities and traversal rules. The two must not be mixed.

The solver takes two kinds of agent: every live unit, and every live building
with collision enabled. A building participates as a locked, immovable ground
agent that never avoids anything but that neighbours must avoid. A
construction is one only to the other side: it sinks for its own, whose units
still count it among their neighbours and build no velocity obstacle from it.

RVO's private double buffers, neighbour lists and VO lists are inputs to
nothing. They appear in no layout and in no hashed table of a recording, and a
simulator recomputes them from the publicly restorable unit, building and
movement state. The RVO instrument channels observe them
([adapter.md](../adapter/adapter.md#record_replay_round)).

A map's neutral `FightCrystal`s are the map's, not a Training Ground artefact to
be deleted. `layout.map_id` selects the map, and the kernel puts every crystal of
collider priority 2 or more that the [map catalog](../../../catalogs/README.md) lists in the tree as an
immovable agent on its own priority's layer, at its map position floored to
whole metres, with its radius for both radii;
[map.md](../../rules/map.md) states which crystals those are and why.

## Coordinates and numerics

RVO works on the world's horizontal plane:

```text
RVO.x = world.x + 400 m
RVO.y = world.z + 400 m
```

The translation changes no distance. It keeps native RVO coordinates positive.
World height `world.y` takes no part in avoidance here. The build's does in two
places this module does not model: it makes no VO for a neighbour whose
vertical range does not overlap the agent's, and it skips the solve for an
agent under manual control ([Unresolved](#unresolved)).

Position, radius, velocity, time and weight are all signed Q32.32 raw integers.
A metre value from a unit configuration quantises to 1 mm first, then enters
Q32.32. An intermediate value may not be converted to `f32` or `f64` and back,
because every one of these decides tick-by-tick agreement:

- multiplication follows the native raw truncation and wrapping path;
- division rounds to nearest on the absolute value, then restores the sign;
- vector division computes one shared reciprocal, then multiplies each
  component by it;
- `FPoint.op_LessThan` treats values within 43 raw as equal, so at least 44 raw
  of difference is required for true; `op_GreaterThan`, `op_GreaterThanOrEqual`
  and `op_LessThanOrEqual` use the same tolerance, and all four are false
  against the sentinel;
- `FPoint.Min/Max` returns its second argument when the two are equivalent, so
  argument order is part of the behaviour;
- square root, trigonometric and exponential functions use the `Fastest`
  fixed-point approximations that match the target build.

The collision branch's `centerMagnitude < radius` uses the same 43-raw tolerant
comparison (`FPoint.op_LessThan`), so contact within 43 raw takes the
non-colliding tangent path rather than entering the collision branch.

## The four-tick double-buffered pipeline

An ordinary combat logic tick is about `0.05 s`, and RVO solves once every four
of them. One RVO boundary runs in this order:

1. publish the target point and velocity the previous solve produced;
2. update each unit's current velocity from what was published;
3. assemble agent inputs for buildings and live units;
4. build the quadtree from `tree_position` and aggregate each node's maximum
   published speed;
5. switch agents to their current `position`, then query the tree already built;
6. generate velocity obstacles for the neighbours and solve;
7. store the new target point and velocity in the solver buffer, to be published
   at the next four-tick boundary.

Initial unit agents enter the input list in the order
`FightTeam.OnFightStart` activates its sorted mechs: the same
`FightUtility.ActorComparer` order used for their updates, including its
43-raw-unit z comparison tolerance. This order is captured at fight start
and survives later side changes. Later agents append in creation order;
recording IDs never replace either order. `tests/corpus/2477-r4.yaml` pins
an expansion-sensitive tree that distinguishes them.

So a full RVO period separates solving from taking effect. Within a combat logic
tick, a unit's movement consumes the currently published target and velocity
first, and only afterwards may that tick reach an RVO boundary.

What the solve takes in is what `MotionController.Move` handed the agent last,
and `Move` hands it anything only on the update before a boundary, when
`RVOSimulatorFixed`'s counter reads 3: on the other three it returns at once.
So the target point, and the speed `CalculateMoveSpeed` reads from the facing
and the published velocity, are those of the boundary's own tick when the unit
moves on it, and those of four ticks before when it does not, as on a tick it
changes state. `StopMove` is not held back.

### The first tree

A native sampled agent writes its public `Position` at construction but does not
initialise the solver's internal position buffer, and the first `BuildQuadtree`
happens before the first `BufferSwitch`. Every new agent's first
`tree_position` is therefore `(0, 0)`, while the neighbour query that follows
already uses the real `position`.

```text
first boundary: tree_position = (0, 0),          position = real current
later:          tree_position = previous boundary, position = real current
```

The simulator reproduces this explicitly through `rvo_first_tree_pending`. It is
not jitter, and skipping the first solve is not an equivalent substitute.

An agent made during the fight has the same first tree. A travelling unit's
agent is made as it arrives (`RVOControllerFixed.Active` from
`SuperDeploymentController.FinishTranvel`), so the first tree built after it
reads its position as `(0, 0)` while its own query already uses the real one:
a squad that arrives together is solved once with none of its members among
another's neighbours. A summon's agent is made as the summon is, locked while
it appears, and the first tree built after reads it at zero too: Crawlers
an Underground Threat makes are not among the neighbours of the solve that
follows, and are from the next. A unit that rises again has its agent made
again as it enters the fight (`MotionController.EnterFight`), with the same
first tree, and reaches its first solve with no speed, as a summon does. The
simulator marks such an agent with `rvo_new_agent` until its first tree is
built.
Combined with leaf capacity it is observable: at 12 agents the root does not
split and the whole leaf is scanned, while at 29 agents the zero-coordinate tree
splits and a query from a real position may not reach the branch holding the
agents. [quadtree.md](quadtree.md#the-first-tree-at-zero-positions) has the
query semantics.

## Agent input

| Field | Meaning |
| --- | --- |
| `key` | stable identity within the Unit or Building namespace |
| `main_layer` | `Underground=0`, `Ground=1`, `Air=2`; a different main layer is excluded outright |
| `layer` | a single bit derived from collider priority |
| `collides_with` | the candidate layer mask the querying agent accepts |
| `group` | the avoidance group; the kernel fills it with the team ID |
| `team` / `team_radius` | the agent's team, zero for none, and the radius it keeps from an agent of its group and team; the kernel fills them for a unit whose technology loosens its formation, the team with its unit type |
| `locked` | true for an immovable agent, whose neighbours carry all the avoidance; it solves to no speed where it stands, and has no desired velocity |
| `tree_position` | the older internal position this round's tree is built from |
| `position` | the current position used by the query and by every VO |
| `current_velocity` | the velocity implied by the last published target and speed |
| `desired_velocity` | the velocity implied by this tick's target direction and desired speed |
| `desired_target_delta` | the vector from the current position to the original movement target |
| `desired_speed` | the speed requested now |
| `max_speed` | the speed ceiling, used by the tree's reachable range and by the overspeed penalty |
| `published_calculated_speed` | the last published solved speed, aggregated by quadtree nodes |
| `radius_outer` / `radius_inner` | the RVO radii, which are not the MCFR collision radius field |
| `size` | the native ordered enumeration `Xs < S < M < L` |
| `priority` | the Q32.32 weight that splits avoidance responsibility within a group |

A unit's `outer_radius`, `inner_radius`, `size`, `collider_priority` and
`priority` come from the [unit catalog](unit-rules.md) under `units.*.rvo`. A unit's move
ability overrides them while it holds the agent (`fight/underground.rs`): it
locks the agent on collider priority 11 at priority 1 while the unit burrows
or surfaces, which zeroes its current velocity at the next boundary, and puts
it on the underground main layer while the unit is below. The configuration
requires `inner_radius <= outer_radius`, a priority in `0..=1`, and a collider
priority in `1..=10`.

### Collision layers

For priority `p`, a movable agent uses the even bit `2p-2` and accepts its own
layer and every higher bit. An immovable building uses the odd bit `2p-1` and
sets its own `collides_with` to 0. A colliding building uses priority 10,
`size=M`, inner and outer radius both half the building's width, and
`locked=true`. A construction does the same on its row's
`pathfinding_collider_priority` instead of 10 — 5 for a Defensive Wall — and
is marked `passable_by_own_group` when its row answers `IsEnableBlock`, a
`blockWidth` above 0 and a `defaultActorVisibility` below 2, which is what
`RVOControllerFixed.RefreshGroup` sets `ignoreSameGroup` from: a Defensive
Wall's blocks are, a Rapid-Fire Turret, whose `blockWidth` is 0, is not, and
its own side steers round it. A map's crystal does the same on its own
`pathfindingColliderPriority`, with its radius for both radii.

The filter is directional: a candidate becomes a neighbour only when
`query.collides_with & candidate.layer != 0`. A building therefore avoids
nothing itself, while a unit's query can still be matched by a high-priority
building layer. A candidate marked `passable_by_own_group` is still selected by
a query of its own group, and takes one of the twenty places; it is dropped
only when velocity obstacles are built, which is how a wall lets its own side
through. A native RVO capture showed it: a Crawler crossing its own wall lists
three of the wall's blocks among twenty neighbours and builds seventeen
obstacles.

## Neighbour selection

Each agent keeps at most 20 neighbours from the quadtree. Candidates filter in
this order:

1. exclude the agent's own key;
2. exclude a different `main_layer`;
3. exclude a layer the querying agent's collision mask does not accept;
4. require the squared current-coordinate distance to be strictly below the
   squared query range;
5. insert in ascending distance and truncate to 20.

An equidistant candidate is never inserted ahead of an equidistant item already
held, so the quadtree traversal order decides every tie. Input assembly, leaf
list order and branch visit order are all deterministic state, and none of them
may be re-sorted by ID afterwards.

## Velocity obstacles from neighbours

Let `center = other.position - self.position`.

### A different group

A different group uses a short time window:

```text
offset          = (0, 0)
radius          = self.outer + other.inner
inverse_horizon = 100        # 0.01 s
```

The algorithm only compares whether the groups are equal. The kernel happens to
fill `group` with a team ID, and the RVO module does not interpret the value as
an allegiance.

### The same group

The same group first computes the querying agent's share of the avoidance, `s`:

```text
other.locked:              s = 1
otherwise:                 s = other.priority / (self.priority + other.priority)
weights summing to 0 or less: s = 0.5
```

Then it builds the cooperative velocity centre:

```text
other_optimal = Lerp(other.current_velocity,
                     other.desired_velocity,
                     clamp(2s - 1, 0, 1))
offset        = Lerp(self.current_velocity, other_optimal, s)
```

The radius choice is asymmetric: when the querying agent's size is smaller than
the neighbour's, both inner radii are used, and otherwise both outer radii. Two
agents of the same team, the team above zero, use both team radii instead,
whatever their sizes. The time window is fixed at 12 seconds, so `inverse_horizon = 1/12`.

### VO geometry

Each VO's base weight is:

```text
weight_factor = max(1, 1 + 4 * exp(-((|center|^2 / radius^2)^2)))
```

If the current centre distance is strictly below the radius, an
already-colliding separation line is constructed, with a response coefficient of
`0.3` and `inverse_delta_time = 1 / (4 * logic_delta)`. This uses the tolerant
comparison on the approximate magnitude; contact within 43 raw does not
enter the collision branch.

Without a collision, the relative position and radius project into velocity
space as two tangents, a cut-off line and a far arc. Tangent angles use the
fixed-point `Atan2Fastest`, `AcosFastest`, `SinFastest` and `CosFastest`. For a
candidate velocity, a VO returns the gradient that leaves the forbidden region
and the depth of penetration; an effective gradient is then multiplied by
`2 * weight_factor`, and a positive weight gains one further raw `Q32_ONE`.
Every test on the way uses the tolerance comparisons. These are: the colliding
line's distance `>= 0`, the cut-off distance `<= 0`, both tangent distances
`>= 0`, the arc's two dot products `> 0` and `< 0`, the nearer tangent `<`, and
the positive weight `> 0`. A candidate within 43 raw of a boundary falls on its
forbidden side.

The contact tolerance can send a radius just above the approximate distance
down the tangent path. Its cosine then exceeds one: `Acos` and the tangent
vectors become NaN. Preserve those invalid tangents. Their distance comparisons
are false, so this VO contributes no gradient; do not clamp its cosine or
replace it with a separation line.

## Solving for a velocity

The solve first applies a clockwise symmetry bias to the desired velocity, using
only the largest positive penetration across all VOs:

```text
bias = min(0.1, max_penetration / |desired_velocity|)
desired += clockwise_tangent(desired) * bias
target  += clockwise_tangent(target)  * bias
```

A desired velocity with magnitude below `0.001` leaves the vectors unmodified,
while still keeping the question of whether it lies inside a VO.

- If the biased desired velocity lies in no VO, the original target point delta
  and `desired_speed` are kept as they are.
- If it lies inside one, two traces start, one from `current_velocity` and one
  from the biased `desired_velocity`, and the lower-scoring trace wins. On a
  score equal within tolerance the second is chosen.

Each trace runs exactly 50 iterations:

```text
step_size = max(outer_radius, 0x33333333 * desired_speed)
remaining = 1 - Q32(step_index) / Q32(50)
step      = remaining^2 * step_size
point    += normalize(gradient) * step
```

The step-size maximum is native `FPoint.Max`, including its tolerance and
second-operand tie rule. A radius of six metres and one fifth of a thirty
metres-per-second desired speed differ by six raw units, so the speed term
wins even though it is slightly smaller (`tests/avoidance/trace-step-tolerance.yaml`).
An integer maximum changes the trace and the velocity published four ticks later.

The first evaluation becomes the incumbent unconditionally. After that, only a
score lower by at least 44 raw replaces it. The gradient score is the sum of:

- the single highest-weighted gradient across all VOs, never a sum over
  several, a later VO replacing it only when its weight is `>` by tolerance;
- an attraction term toward the biased desired velocity, weight `0.1`;
- a penalty for exceeding maximum speed, weight `3`, when the speed is `>` the
  maximum by tolerance;
- a penalty for exceeding the desired speed, weighted by two separately
  truncated `0.1` terms added together.

The best point becomes the new target point delta directly, and the solved speed
is `FPoint.Min(|point|, max_speed)`, so a length within 43 raw of the maximum
solves to the maximum (`tests/corpus/67262689-r6.yaml`, Fang 158 on tick 212). No further multiplication by a time step happens
here: the target point delta and the speed are two independent outputs of the
native `CalculateVelocity`.

## Determinism invariants

Changing this module must preserve all of these:

- the coordinate translation, and that world height takes no part, until the
  build's two height and manual-control branches are modelled;
- every Q32.32 rule above, including the 43-raw tolerance, `Min/Max` returning
  its second argument, the shared reciprocal in vector division, and the
  `Fastest` approximations;
- the 43-raw tolerant comparison (`FPoint.op_LessThan`) in the collision
  branch, preserving NaN tangents when contact within tolerance takes the
  tangent path;
- the seven-step boundary order, and the full RVO period between solving and
  taking effect;
- the zero `tree_position` on the first tree;
- neighbour ties resolved by traversal order, never re-sorted by ID;
- the asymmetric inner-or-outer radius choice by size;
- exactly 50 trace iterations, and the 44-raw threshold for replacing the
  incumbent;
- scoring from the single highest-weighted gradient rather than a sum.

Three layers of test hold this:

- `rvo.rs` unit tests pin the build's same-group pair solution and VO
  construction at raw values;
- kernel tests cover building collision, Q32.32 distance boundaries, the tree's
  coarse reachable range, and the behaviour at the edge of stopping;
- the native samples, each unit's `vs-*.yaml` under `tests/`, are fight documents
  holding the recording's `result_hash`, over every field of every tick, the
  Steel Ball fight sample included; `verify` holds the simulator to every one
  and needs no game.

```text
cargo test -p mechcore-simulation rvo
cargo run --release -p mechcore -- verify tests/*/vs-*.yaml
```

## Fidelity boundary

This is a reproduction of one build's behaviour, established by tick-for-tick
agreement between several mutually independent native trajectories and the
simulator, with no known counterexample. It is not a derivation from the RVO
algorithm, so agreement inside the recorded corpus is not an argument about
anything outside it.

Covered: ground, airborne and underground Formation Unit movement across the
pinned tests and corpus, including single and multiple neighbours, dense
multi-unit migration, colliding buildings and map crystals, and group
transitions under side change.

Not covered:

- obstacles;
- neighbour truncation and ordering that no recorded scenario has triggered;
- units absent from the corpus, and any other internal condition branch nothing
  has taken.

A claim about any of those is unverified, however natural an extension of a
covered one it looks.

Instrument channels exist for research and for locating a divergence
([mcfr.md](../mcfr/mcfr.md#仪表盘通道)). None substitutes for a full
MCFR fight hash, and none is a layout field.

## Unresolved

**Should `group` mean allegiance?** The module compares group identity and
nothing else, while the kernel fills it with a team ID. Either the field is an
opaque partition that a caller may key however it likes, in which case the
kernel's choice is incidental, or it is the team, in which case the module
should say so and a caller should stop being free to change it.

**Height and manual control.** The build makes no VO for a neighbour whose
vertical range does not overlap the agent's, and skips the solve of an agent
under manual control. Neither is modelled: no pinned fight or corpus round is
known to reach them. The game's `rvo_neighbour` channel names the first
(`other_elevation`) and `rvo_solve` the second (`manual`), so a recording shows
whether a fight does.

**Should a building be an agent or a boundary?** A colliding building is
currently a locked agent with a synthesised priority, size and radius, which
puts it in the neighbour budget of 20. A dense scene can therefore spend
neighbour slots on walls and drop units that matter more. Modelling static
geometry separately would remove that interaction at the cost of a second
avoidance path.
