//! Deterministic Q32.32 fixed-point sampled reciprocal velocity obstacle (RVO)
//! steering solver with a spatial quadtree. Consumes only ordinary simulation
//! state with no external buffers.

#[cfg(all(test, feature = "mechabellum-tests"))]
use std::collections::BTreeMap;

use mechcore_document::fixed::q32_raw_mul as q32_mul;

use super::{
    Q32_ONE, fpoint_greater_or_equal, fpoint_greater_than, fpoint_less_or_equal, fpoint_less_than,
    fpoint_max, fpoint_min, q32_acos, q32_atan2, q32_cos, q32_div, q32_exp, q32_sin, q32_sqrt,
};

// Maximum neighbours retained per agent for velocity obstacle generation.
const MAX_NEIGHBOURS: usize = 20;
const TRACE_ITERATIONS: i64 = 50;
const DESIRED_VELOCITY_WEIGHT: i64 = Q32_ONE / 10;
const MAX_SPEED_WEIGHT: i64 = Q32_ONE * 3;
// Trace speed penalty constant (0.2 in Q32.32 rounded to nearest raw unit).
const TRACE_SPEED_WEIGHT: i64 = 0x3333_3333;
// Gradient speed penalty uses 2 * floor(Q32_ONE / 10), preserving the exact
// 1-raw difference against TRACE_SPEED_WEIGHT.
const GRADIENT_SPEED_WEIGHT: i64 = (Q32_ONE / 10) * 2;
const VO_SCALE: i64 = Q32_ONE * 2;
const COLLISION_RESPONSE: i64 = Q32_ONE * 3 / 10;
// Inverse time horizon (100 / s) for agents in different RVO avoidance groups.
const DIFFERENT_GROUP_INVERSE_HORIZON: i64 = Q32_ONE * 100;
const EPSILON: i64 = Q32_ONE / 1_000;
const NORMALIZE_EPSILON: i64 = Q32_ONE / 10_000;
const VECTOR_NORMALIZE_EPSILON: i64 = Q32_ONE / 100_000;
const DEFAULT_SYMMETRY_BIAS: i64 = Q32_ONE / 10;
// Default agent avoidance time horizon (12 seconds in Q32.32).
const DEFAULT_AGENT_TIME_HORIZON: i64 = Q32_ONE * 12;
const DEFAULT_INVERSE_HORIZON: i64 = q32_div(Q32_ONE, DEFAULT_AGENT_TIME_HORIZON);
const QUADTREE_LEAF_SIZE: u8 = 15;
const QUADTREE_MAX_DEPTH: u8 = 11;

// Precomputed trace step-size schedule: `(1 - i / 50)^2` in Q32.32 for `i in 0..50`.
#[allow(
    clippy::cast_possible_wrap,
    reason = "TRACE_ITERATIONS is 50, well within i64"
)]
const TRACE_STEP_WEIGHTS: [i64; 50] = {
    let mut table = [0_i64; 50];
    let mut i = 0_usize;
    while i < 50 {
        let elapsed = q32_div(
            (i as i64).saturating_mul(Q32_ONE),
            TRACE_ITERATIONS.saturating_mul(Q32_ONE),
        );
        let remaining = Q32_ONE.saturating_sub(elapsed);
        table[i] = q32_mul(remaining, remaining);
        i += 1;
    }
    table
};

/// RVO agent size class ordering: for same-group pairs, a smaller observer
/// uses inner radii while an equal-or-larger observer uses outer radii.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AgentSizeType {
    Xs,
    S,
    M,
    L,
    Xl,
    Xxl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AgentKey {
    Unit(u64),
    Building(u64),
    /// A neutral crystal of the map, by its place in the map's buildings.
    MapBuilding(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct FixedVec2 {
    pub(crate) x: i64,
    pub(crate) y: i64,
}

impl FixedVec2 {
    pub(crate) const ZERO: Self = Self { x: 0, y: 0 };
    const NAN: Self = Self {
        x: i64::MIN + 1,
        y: i64::MIN + 1,
    };

    fn within(self, limit: u64) -> bool {
        self.x.unsigned_abs() <= limit && self.y.unsigned_abs() <= limit
    }

    pub(crate) fn add(self, other: Self) -> Self {
        Self {
            x: self.x.saturating_add(other.x),
            y: self.y.saturating_add(other.y),
        }
    }

    pub(crate) fn sub(self, other: Self) -> Self {
        Self {
            x: self.x.saturating_sub(other.x),
            y: self.y.saturating_sub(other.y),
        }
    }

    pub(crate) fn mul(self, scalar: i64) -> Self {
        Self {
            x: q32_mul(self.x, scalar),
            y: q32_mul(self.y, scalar),
        }
    }

    pub(crate) fn div(self, scalar: i64) -> Self {
        // Compute one shared reciprocal and multiply both components to
        // preserve Q32.32 rounding in RVO normalization and gradients.
        self.mul(q32_div(Q32_ONE, scalar))
    }

    pub(crate) fn dot(self, other: Self) -> i64 {
        q32_mul(self.x, other.x).saturating_add(q32_mul(self.y, other.y))
    }

    pub(crate) fn sqr_magnitude(self) -> i64 {
        self.dot(self)
    }

    fn magnitude(self) -> i64 {
        q32_sqrt(q32_mul(self.x, self.x).saturating_add(q32_mul(self.y, self.y)))
    }

    #[inline]
    pub(crate) fn normalized(self) -> Self {
        self.normalized_with_magnitude(self.magnitude())
    }

    #[inline]
    fn normalized_with_magnitude(self, magnitude: i64) -> Self {
        // Return zero only when strictly below the normalization threshold.
        if normalization_divides(magnitude) {
            self.div(magnitude)
        } else {
            Self::ZERO
        }
    }

    fn clockwise_tangent(self) -> Self {
        Self {
            x: self.y,
            y: self.x.saturating_neg(),
        }
    }

    fn counter_clockwise_tangent(self) -> Self {
        Self {
            x: self.y.saturating_neg(),
            y: self.x,
        }
    }
}

fn normalization_divides(magnitude: i64) -> bool {
    magnitude >= VECTOR_NORMALIZE_EPSILON
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AgentInput {
    pub(crate) key: AgentKey,
    /// Synchronized avoidance layer (`Ground = 1`, `Air = 2`, `Underground = 0`).
    /// Neighbour insertion rejects candidates with a differing layer before distance checks.
    pub(crate) main_layer: i32,
    /// RVO collision layer bit for this agent.
    pub(crate) layer: u32,
    /// Native collision mask. Ordinary movable agents collide with their own
    /// collider-priority layer and all higher-priority layers.
    pub(crate) collides_with: u32,
    pub(crate) group: i32,
    /// Optional unit-type team-radius group ID (0 when disabled) and the
    /// separation radius kept from agents sharing the same group and team ID.
    pub(crate) team: i32,
    pub(crate) team_radius: i64,
    /// Whether an agent of the same group passes through this one rather than
    /// avoiding it. A construction sinks for its own side: it is still among
    /// that side's neighbours, and yields them no velocity obstacle.
    pub(crate) passable_by_own_group: bool,
    /// Native sampled-agent lock. Immovable towers set this bit, which
    /// makes a movable neighbour take the full avoidance responsibility.
    pub(crate) locked: bool,
    /// Previous-buffer position used to build the double-buffered quadtree
    /// before switching agents to `position` for neighbour queries.
    pub(crate) tree_position: FixedVec2,
    pub(crate) position: FixedVec2,
    pub(crate) current_velocity: FixedVec2,
    pub(crate) desired_velocity: FixedVec2,
    pub(crate) desired_target_delta: FixedVec2,
    pub(crate) desired_speed: i64,
    pub(crate) max_speed: i64,
    /// Previously published calculated speed aggregated into quadtree nodes
    /// for branch reachability bounds.
    pub(crate) published_calculated_speed: i64,
    pub(crate) radius_outer: i64,
    pub(crate) radius_inner: i64,
    pub(crate) size: AgentSizeType,
    pub(crate) priority: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AgentSolution {
    /// Offset from the solve-time position to the solved steering target.
    pub(crate) target_delta: FixedVec2,
    /// Native `CalculatedSpeed`, independent from the target-point distance.
    pub(crate) speed: i64,
}

#[derive(Debug, Clone, Copy)]
struct QuadtreeRect {
    min: FixedVec2,
    max: FixedVec2,
}

impl QuadtreeRect {
    fn center(self) -> FixedVec2 {
        // Compute min + (max - min) / 2 to preserve odd-width rounding.
        FixedVec2 {
            x: self
                .min
                .x
                .saturating_add(q32_mul(self.max.x.saturating_sub(self.min.x), Q32_ONE / 2)),
            y: self
                .min
                .y
                .saturating_add(q32_mul(self.max.y.saturating_sub(self.min.y), Q32_ONE / 2)),
        }
    }

    fn child(self, quadrant: usize) -> Self {
        let center = self.center();
        match quadrant {
            0 => Self {
                min: self.min,
                max: center,
            },
            1 => Self {
                min: FixedVec2 {
                    x: self.min.x,
                    y: center.y,
                },
                max: FixedVec2 {
                    x: center.x,
                    y: self.max.y,
                },
            },
            2 => Self {
                min: FixedVec2 {
                    x: center.x,
                    y: self.min.y,
                },
                max: FixedVec2 {
                    x: self.max.x,
                    y: center.y,
                },
            },
            3 => Self {
                min: center,
                max: self.max,
            },
            _ => unreachable!("quadtree quadrant is in 0..4"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct QuadtreeNode {
    child00: usize,
    head: Option<usize>,
    count: u8,
    max_speed: i64,
}

/// Persisted quadtree node array capacity (starts at 16 and doubles on growth)
/// preserved across ticks for deterministic split behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct QuadtreeCapacity(usize);

impl Default for QuadtreeCapacity {
    fn default() -> Self {
        Self(16)
    }
}

/// Reusable scratch buffers for `solve_agents_into`, avoiding per-solve
/// `BTreeMap` and `Vec` heap allocations while preserving exact native
/// quadtree sizing semantics.
#[derive(Default)]
pub(crate) struct RvoWorkspace {
    quadtree_capacity: QuadtreeCapacity,
    nodes: Vec<QuadtreeNode>,
    next: Vec<Option<usize>>,
    solutions: Vec<AgentSolution>,
}

impl RvoWorkspace {
    pub(crate) fn solutions(&self) -> &[AgentSolution] {
        &self.solutions
    }
}

struct NativeQuadtree<'a, 'w> {
    inputs: &'a [AgentInput],
    /// The node array, as long as the native one.
    nodes: &'w mut Vec<QuadtreeNode>,
    /// Native `filledNodes`: the nodes in use are the first ones.
    filled: usize,
    next: &'w mut Vec<Option<usize>>,
    bounds: QuadtreeRect,
}

impl<'a, 'w> NativeQuadtree<'a, 'w> {
    fn build_in_place(
        inputs: &'a [AgentInput],
        capacity: QuadtreeCapacity,
        nodes: &'w mut Vec<QuadtreeNode>,
        next: &'w mut Vec<Option<usize>>,
    ) -> Option<Self> {
        let first = inputs.first()?;
        let mut bounds = QuadtreeRect {
            min: first.tree_position,
            max: first.tree_position,
        };
        for input in &inputs[1..] {
            bounds.min.x = fpoint_min(bounds.min.x, input.tree_position.x);
            bounds.min.y = fpoint_min(bounds.min.y, input.tree_position.y);
            bounds.max.x = fpoint_max(bounds.max.x, input.tree_position.x);
            bounds.max.y = fpoint_max(bounds.max.y, input.tree_position.y);
        }

        nodes.clear();
        nodes.resize(capacity.0, QuadtreeNode::default());
        next.clear();
        next.resize(inputs.len(), None);

        let mut tree = Self {
            inputs,
            nodes,
            filled: 1,
            next,
            bounds,
        };
        for index in 0..inputs.len() {
            tree.insert(index);
        }
        tree.calculate_max_speed(0);
        Some(tree)
    }

    fn capacity(&self) -> QuadtreeCapacity {
        QuadtreeCapacity(self.nodes.len())
    }

    fn insert(&mut self, agent_index: usize) {
        let mut node_index = 0usize;
        let mut rect = self.bounds;
        let mut depth = 0u8;
        loop {
            depth = depth.saturating_add(1);
            if self.nodes[node_index].child00 == node_index {
                if self.nodes[node_index].count < QUADTREE_LEAF_SIZE || depth >= QUADTREE_MAX_DEPTH
                {
                    self.prepend(node_index, agent_index);
                    return;
                }
                // `nodes[i].child00 = GetNodeIndex()` stores into the array it
                // read before the call. When the call grows the array, the
                // store lands in the old one: the node stays a leaf, its list
                // is distributed over the nodes after it, and the agent comes
                // back to it one level deeper.
                let (child00, grown) = self.node_index();
                if !grown {
                    self.nodes[node_index].child00 = child00;
                }
                self.distribute(node_index, rect);
                if self.nodes[node_index].child00 == node_index {
                    continue;
                }
            }

            let quadrant = Self::quadrant(self.inputs[agent_index].tree_position, rect);
            node_index = self.nodes[node_index].child00 + quadrant;
            rect = rect.child(quadrant);
        }
    }

    /// Allocates four new child leaf slots, doubling the backing array when
    /// fewer than five slots remain, and returns `(first_index, grew)`.
    fn node_index(&mut self) -> (usize, bool) {
        let grown = self.filled + 4 >= self.nodes.len();
        if grown {
            self.nodes
                .resize(self.nodes.len() * 2, QuadtreeNode::default());
        }
        let child00 = self.filled;
        for (index, node) in self.nodes.iter_mut().enumerate().skip(child00).take(4) {
            *node = QuadtreeNode {
                child00: index,
                ..QuadtreeNode::default()
            };
        }
        self.filled += 4;
        (child00, grown)
    }

    fn quadrant(position: FixedVec2, rect: QuadtreeRect) -> usize {
        let center = rect.center();
        usize::from(fpoint_less_than(center.x, position.x)) * 2
            + usize::from(fpoint_less_than(center.y, position.y))
    }

    fn prepend(&mut self, node_index: usize, agent_index: usize) {
        self.next[agent_index] = self.nodes[node_index].head;
        self.nodes[node_index].head = Some(agent_index);
        self.nodes[node_index].count = self.nodes[node_index].count.saturating_add(1);
    }

    /// Distributes a leaf node's linked list of agents into its four quadrant
    /// children, matching exact pointer-unlinking behavior.
    fn distribute(&mut self, node_index: usize, rect: QuadtreeRect) {
        let child00 = self.nodes[node_index].child00;
        while let Some(agent_index) = self.nodes[node_index].head {
            let old_next = self.next[agent_index];
            let quadrant = Self::quadrant(self.inputs[agent_index].tree_position, rect);
            let child_index = child00 + quadrant;
            self.next[agent_index] = self.nodes[child_index].head;
            self.nodes[child_index].head = Some(agent_index);
            self.nodes[node_index].head = old_next;
        }
        self.nodes[node_index].count = 0;
    }

    fn calculate_max_speed(&mut self, node_index: usize) -> i64 {
        let child00 = self.nodes[node_index].child00;
        let max_speed = if child00 == node_index {
            let mut current = self.nodes[node_index].head;
            let mut max_speed = 0;
            while let Some(agent_index) = current {
                max_speed = fpoint_max(
                    max_speed,
                    self.inputs[agent_index].published_calculated_speed,
                );
                current = self.next[agent_index];
            }
            max_speed
        } else {
            let child0 = self.calculate_max_speed(child00);
            (1..4).fold(child0, |current, quadrant| {
                fpoint_max(current, self.calculate_max_speed(child00 + quadrant))
            })
        };
        self.nodes[node_index].max_speed = max_speed;
        max_speed
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    fn query(&self, agent: &AgentInput) -> Vec<&'a AgentInput> {
        let (neighbours, count) = self.query_neighbours(agent);
        neighbours[..count]
            .iter()
            .map(|&(index, _)| &self.inputs[index])
            .collect()
    }

    fn query_neighbours(&self, agent: &AgentInput) -> ([(usize, i64); MAX_NEIGHBOURS], usize) {
        let mut state = QuadtreeQueryState {
            agent,
            neighbours: [(0, 0); MAX_NEIGHBOURS],
            neighbour_count: 0,
            max_radius: None,
            max_radius_sq: 0,
        };
        self.query_rec(0, self.bounds, &mut state);
        (state.neighbours, state.neighbour_count)
    }

    fn query_rec(&self, node_index: usize, rect: QuadtreeRect, state: &mut QuadtreeQueryState<'_>) {
        let node = self.nodes[node_index];
        let reachable = fpoint_max(
            q32_mul(
                node.max_speed.saturating_add(state.agent.max_speed),
                DEFAULT_AGENT_TIME_HORIZON,
            ),
            state.agent.radius_outer,
        )
        .saturating_add(state.agent.radius_outer);
        let mut distance = state
            .max_radius
            .map_or(reachable, |max_radius| fpoint_min(reachable, max_radius));
        if node.child00 == node_index {
            let leaf_range_sq = q32_mul(distance, distance);
            let mut current = node.head;
            let mut prev_returned_range_sq: Option<i64> = None;
            while let Some(candidate_index) = current {
                let returned_range_sq = insert_neighbour(
                    state.agent,
                    self.inputs,
                    candidate_index,
                    leaf_range_sq,
                    &mut state.neighbours,
                    &mut state.neighbour_count,
                );
                if prev_returned_range_sq != Some(returned_range_sq) {
                    prev_returned_range_sq = Some(returned_range_sq);
                    let narrows_range = state.max_radius.is_none()
                        || fpoint_less_than(returned_range_sq, state.max_radius_sq);
                    if narrows_range {
                        let radius = q32_sqrt(returned_range_sq);
                        state.max_radius = Some(radius);
                        state.max_radius_sq = q32_mul(radius, radius);
                    }
                }
                current = self.next[candidate_index];
            }
            return;
        }

        let center = rect.center();
        if fpoint_less_than(state.agent.position.x.saturating_sub(distance), center.x) {
            if fpoint_less_than(state.agent.position.y.saturating_sub(distance), center.y) {
                distance = self.visit_child(node, rect, 0, distance, state);
            }
            if fpoint_less_than(center.y, state.agent.position.y.saturating_add(distance)) {
                distance = self.visit_child(node, rect, 1, distance, state);
            }
        }
        if fpoint_less_than(center.x, state.agent.position.x.saturating_add(distance)) {
            if fpoint_less_than(state.agent.position.y.saturating_sub(distance), center.y) {
                distance = self.visit_child(node, rect, 2, distance, state);
            }
            if fpoint_less_than(center.y, state.agent.position.y.saturating_add(distance)) {
                self.visit_child(node, rect, 3, distance, state);
            }
        }
    }

    fn visit_child(
        &self,
        node: QuadtreeNode,
        rect: QuadtreeRect,
        quadrant: usize,
        distance: i64,
        state: &mut QuadtreeQueryState<'_>,
    ) -> i64 {
        self.query_rec(node.child00 + quadrant, rect.child(quadrant), state);
        state
            .max_radius
            .map_or(distance, |max_radius| fpoint_min(distance, max_radius))
    }
}

struct QuadtreeQueryState<'a> {
    agent: &'a AgentInput,
    neighbours: [(usize, i64); MAX_NEIGHBOURS],
    neighbour_count: usize,
    max_radius: Option<i64>,
    max_radius_sq: i64,
}

fn insert_neighbour(
    agent: &AgentInput,
    inputs: &[AgentInput],
    candidate_index: usize,
    range_sq: i64,
    neighbours: &mut [(usize, i64); MAX_NEIGHBOURS],
    neighbour_count: &mut usize,
) -> i64 {
    let candidate = &inputs[candidate_index];
    if candidate.key == agent.key
        || candidate.main_layer != agent.main_layer
        || agent.collides_with & candidate.layer == 0
    {
        return range_sq;
    }
    let distance = candidate.position.sub(agent.position).sqr_magnitude();
    if !fpoint_less_than(distance, range_sq) {
        return range_sq;
    }

    let len = *neighbour_count;
    let insertion = neighbours[..len]
        .iter()
        .position(|(_, current)| fpoint_less_than(distance, *current))
        .unwrap_or(len);
    if insertion < MAX_NEIGHBOURS {
        let new_len = (len + 1).min(MAX_NEIGHBOURS);
        if insertion + 1 < new_len {
            neighbours.copy_within(insertion..new_len - 1, insertion + 1);
        }
        neighbours[insertion] = (candidate_index, distance);
        *neighbour_count = new_len;
    }
    if *neighbour_count == MAX_NEIGHBOURS {
        neighbours[MAX_NEIGHBOURS - 1].1
    } else {
        range_sq
    }
}

const FPOINT_NAN: i64 = i64::MIN + 1;

#[inline]
const fn vec_has_nan(v: FixedVec2) -> bool {
    v.x == FPOINT_NAN || v.y == FPOINT_NAN
}

#[derive(Debug, Clone, Copy, Default)]
struct VelocityObstacle {
    // Hot align-8 rejection fields grouped together for cache locality in `obstacle_gradient`.
    cutoff_line: FixedVec2,
    cutoff_dir: FixedVec2,
    line1: FixedVec2,
    dir1: FixedVec2,
    line2: FixedVec2,
    dir2: FixedVec2,
    normal1: FixedVec2,
    normal2: FixedVec2,
    scaled_normal1: FixedVec2,
    scaled_normal2: FixedVec2,
    circle_center: FixedVec2,
    radius: i64,
    scale: i64,
    #[cfg(all(test, feature = "mechabellum-tests"))]
    weight_factor: i64,
    colliding: bool,
    has_nan: bool,
}

// With point and line components strictly below 2^60 in magnitude,
// their differences are below 2^61. For directions up to 2.0 in Q32,
// each product then has magnitude below 2^62. Subtracting the products
// cannot saturate or reach either of the two lowest sentinel values.
const TRACE_COORDINATE_LIMIT: u64 = (1 << 60) - 1;
const TRACE_DIRECTION_LIMIT: u64 = 2 << 32;

impl VelocityObstacle {
    #[allow(
        clippy::too_many_lines,
        reason = "precomputes colliding and non-colliding VO geometry and scaled normals in one constructor"
    )]
    fn new(
        center: FixedVec2,
        offset: FixedVec2,
        radius: i64,
        inverse_horizon: i64,
        inverse_delta_time: i64,
    ) -> Self {
        let scaled_center = center.mul(inverse_horizon);
        let circle_center = scaled_center.add(offset);
        let center_sqr_magnitude = center.sqr_magnitude();
        let center_magnitude = q32_sqrt(center_sqr_magnitude);
        let radius_sq = q32_mul(radius, radius);
        let ratio = if radius_sq > 0 {
            // Preserve both squaring stages (`sqr_magnitude / radius_sq`, then
            // squared) for exact velocity-obstacle weighting.
            q32_div(center_sqr_magnitude, radius_sq)
        } else {
            i64::MAX
        };
        let exponent = q32_mul(ratio, ratio).saturating_neg();
        let weight_factor = Q32_ONE
            .saturating_add(q32_mul(Q32_ONE * 4, q32_exp(exponent)))
            .max(Q32_ONE);
        let scale = q32_mul(VO_SCALE, weight_factor);
        // Strict tolerant less-than enters the colliding branch; exact contact
        // takes the non-colliding tangent branch.
        if fpoint_less_than(center_magnitude, radius) {
            let line1 = center
                .normalized_with_magnitude(center_magnitude)
                .mul(
                    center_magnitude
                        .saturating_sub(radius)
                        .saturating_sub(EPSILON),
                )
                .mul(COLLISION_RESPONSE)
                .mul(inverse_delta_time)
                .add(offset);
            let dir1 = line1.sub(offset).clockwise_tangent().normalized();
            let normal1 = dir1.counter_clockwise_tangent();
            let has_nan = vec_has_nan(line1) || vec_has_nan(dir1);
            return Self {
                line1,
                line2: FixedVec2::ZERO,
                dir1,
                dir2: FixedVec2::ZERO,
                normal1,
                normal2: FixedVec2::ZERO,
                scaled_normal1: normal1.mul(scale),
                scaled_normal2: FixedVec2::ZERO,
                cutoff_line: FixedVec2::ZERO,
                cutoff_dir: FixedVec2::ZERO,
                circle_center,
                radius: 0,
                scale,
                #[cfg(all(test, feature = "mechabellum-tests"))]
                weight_factor,
                colliding: true,
                has_nan,
            };
        }

        let scaled_radius = q32_mul(radius, inverse_horizon);
        let scaled_magnitude = scaled_center.magnitude();
        let cutoff_distance = scaled_magnitude
            .saturating_sub(scaled_radius)
            .saturating_add(EPSILON);
        let cutoff_relative = scaled_center
            .normalized_with_magnitude(scaled_magnitude)
            .mul(cutoff_distance);
        let cutoff_line = cutoff_relative.add(offset);
        let cutoff_dir = cutoff_relative.counter_clockwise_tangent().normalized();

        // Use the fast Q32.32 atan2 and acos approximations directly.
        let center_angle = q32_atan2(center.y.saturating_neg(), center.x.saturating_neg());
        let cosine = q32_div(radius, center_magnitude);
        // The tolerant contact comparison can admit a radius just larger
        // than the approximate magnitude. Acos then returns NaN, propagated
        // by the build's angle and vector arithmetic into both tangents.
        if !(-Q32_ONE..=Q32_ONE).contains(&cosine) {
            return Self {
                line1: FixedVec2::NAN,
                line2: FixedVec2::NAN,
                dir1: FixedVec2::NAN,
                dir2: FixedVec2::NAN,
                normal1: FixedVec2::ZERO,
                normal2: FixedVec2::ZERO,
                scaled_normal1: FixedVec2::ZERO,
                scaled_normal2: FixedVec2::ZERO,
                cutoff_line,
                cutoff_dir,
                circle_center,
                radius: scaled_radius,
                scale,
                #[cfg(all(test, feature = "mechabellum-tests"))]
                weight_factor,
                colliding: false,
                has_nan: true,
            };
        }
        let tangent_delta = q32_acos(cosine).abs();
        let first_angle = center_angle.saturating_add(tangent_delta);
        let second_angle = center_angle.saturating_sub(tangent_delta);
        let circle_dir1 = FixedVec2 {
            x: q32_cos(first_angle),
            y: q32_sin(first_angle),
        };
        let circle_dir2 = FixedVec2 {
            x: q32_cos(second_angle),
            y: q32_sin(second_angle),
        };
        let line1 = circle_dir1.mul(scaled_radius).add(circle_center);
        let line2 = circle_dir2.mul(scaled_radius).add(circle_center);
        let dir1 = circle_dir1.clockwise_tangent();
        let dir2 = circle_dir2.clockwise_tangent();
        let normal1 = dir1.counter_clockwise_tangent();
        let normal2 = dir2.counter_clockwise_tangent();
        let has_nan = vec_has_nan(cutoff_line)
            || vec_has_nan(cutoff_dir)
            || vec_has_nan(line1)
            || vec_has_nan(dir1)
            || vec_has_nan(line2)
            || vec_has_nan(dir2);
        Self {
            line1,
            line2,
            dir1,
            dir2,
            normal1,
            normal2,
            scaled_normal1: normal1.mul(scale),
            scaled_normal2: normal2.mul(scale),
            cutoff_line,
            cutoff_dir,
            circle_center,
            radius: scaled_radius,
            scale,
            #[cfg(all(test, feature = "mechabellum-tests"))]
            weight_factor,
            colliding: false,
            has_nan,
        }
    }

    #[inline]
    fn signed_distance_finite<const BOUNDED: bool>(
        relative: FixedVec2,
        direction: FixedVec2,
    ) -> i64 {
        let x = q32_mul(relative.x, direction.y);
        let y = q32_mul(direction.x, relative.y);
        if BOUNDED { x - y } else { x.saturating_sub(y) }
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    #[inline]
    fn gradient(&self, point: FixedVec2) -> (FixedVec2, i64) {
        if self.has_nan || vec_has_nan(point) {
            return (FixedVec2::ZERO, 0);
        }
        if self.colliding {
            let distance = Self::signed_distance_finite::<false>(point.sub(self.line1), self.dir1);
            return if fpoint_greater_or_equal(distance, 0) {
                (self.normal1, distance)
            } else {
                (FixedVec2::ZERO, 0)
            };
        }
        let cutoff_distance =
            Self::signed_distance_finite::<false>(point.sub(self.cutoff_line), self.cutoff_dir);
        if fpoint_less_or_equal(cutoff_distance, 0) {
            return (FixedVec2::ZERO, 0);
        }
        let rel1 = point.sub(self.line1);
        let distance1 = Self::signed_distance_finite::<false>(rel1, self.dir1);
        if !fpoint_greater_or_equal(distance1, 0) {
            return (FixedVec2::ZERO, 0);
        }
        let rel2 = point.sub(self.line2);
        let distance2 = Self::signed_distance_finite::<false>(rel2, self.dir2);
        if !fpoint_greater_or_equal(distance2, 0) {
            return (FixedVec2::ZERO, 0);
        }
        if fpoint_greater_than(rel1.dot(self.dir1), 0) && fpoint_less_than(rel2.dot(self.dir2), 0) {
            let from_center = point.sub(self.circle_center);
            let distance = from_center.magnitude();
            return (
                from_center.normalized_with_magnitude(distance),
                self.radius.saturating_sub(distance),
            );
        }
        if fpoint_less_than(distance1, distance2) {
            (self.normal1, distance1)
        } else {
            (self.normal2, distance2)
        }
    }

    #[inline]
    fn gradient_weight(&self, point: FixedVec2, point_is_nan: bool) -> i64 {
        if self.has_nan || point_is_nan {
            return 0;
        }
        if self.colliding {
            let distance = Self::signed_distance_finite::<false>(point.sub(self.line1), self.dir1);
            return if fpoint_greater_or_equal(distance, 0) {
                distance
            } else {
                0
            };
        }
        let cutoff_distance =
            Self::signed_distance_finite::<false>(point.sub(self.cutoff_line), self.cutoff_dir);
        if fpoint_less_or_equal(cutoff_distance, 0) {
            return 0;
        }
        let rel1 = point.sub(self.line1);
        let distance1 = Self::signed_distance_finite::<false>(rel1, self.dir1);
        if !fpoint_greater_or_equal(distance1, 0) {
            return 0;
        }
        let rel2 = point.sub(self.line2);
        let distance2 = Self::signed_distance_finite::<false>(rel2, self.dir2);
        if !fpoint_greater_or_equal(distance2, 0) {
            return 0;
        }
        if fpoint_greater_than(rel1.dot(self.dir1), 0) && fpoint_less_than(rel2.dot(self.dir2), 0) {
            let distance = point.sub(self.circle_center).magnitude();
            return self.radius.saturating_sub(distance);
        }
        if fpoint_less_than(distance1, distance2) {
            distance1
        } else {
            distance2
        }
    }

    fn bounded(&self) -> bool {
        !self.has_nan
            && self.line1.within(TRACE_COORDINATE_LIMIT)
            && self.line2.within(TRACE_COORDINATE_LIMIT)
            && self.cutoff_line.within(TRACE_COORDINATE_LIMIT)
            && self.dir1.within(TRACE_DIRECTION_LIMIT)
            && self.dir2.within(TRACE_DIRECTION_LIMIT)
            && self.cutoff_dir.within(TRACE_DIRECTION_LIMIT)
    }

    #[inline]
    fn scaled_gradient_if_greater<const BOUNDED: bool>(
        &self,
        point: FixedVec2,
        point_is_nan: bool,
        min_value: i64,
    ) -> Option<(FixedVec2, i64)> {
        if !BOUNDED && (self.has_nan || point_is_nan) {
            return None;
        }
        let relative = |line: FixedVec2| {
            if BOUNDED {
                FixedVec2 {
                    x: point.x - line.x,
                    y: point.y - line.y,
                }
            } else {
                point.sub(line)
            }
        };
        let distance_to = Self::signed_distance_finite::<BOUNDED>;
        let ge_zero = |d: i64| {
            if BOUNDED {
                d >= -43
            } else {
                fpoint_greater_or_equal(d, 0)
            }
        };
        let gt_zero = |d: i64| {
            if BOUNDED {
                d > 43
            } else {
                fpoint_greater_than(d, 0)
            }
        };
        if self.colliding {
            let distance = distance_to(relative(self.line1), self.dir1);
            if !ge_zero(distance) {
                return None;
            }
            let (grad, weight) = if gt_zero(distance) {
                (
                    self.scaled_normal1,
                    q32_mul(distance, self.scale).saturating_add(Q32_ONE),
                )
            } else {
                (self.normal1, distance)
            };
            return fpoint_greater_than(weight, min_value).then_some((grad, weight));
        }
        let cutoff_distance = distance_to(relative(self.cutoff_line), self.cutoff_dir);
        let outside = if BOUNDED {
            cutoff_distance <= 43
        } else {
            fpoint_less_or_equal(cutoff_distance, 0)
        };
        if outside {
            return None;
        }
        let rel1 = relative(self.line1);
        let distance1 = distance_to(rel1, self.dir1);
        if !ge_zero(distance1) {
            return None;
        }
        let rel2 = relative(self.line2);
        let distance2 = distance_to(rel2, self.dir2);
        if !ge_zero(distance2) {
            return None;
        }
        if fpoint_greater_than(rel1.dot(self.dir1), 0) && fpoint_less_than(rel2.dot(self.dir2), 0) {
            let from_center = point.sub(self.circle_center);
            let distance = from_center.magnitude();
            let weight = self.radius.saturating_sub(distance);
            let positive = fpoint_greater_than(weight, 0);
            let scaled_weight = if positive {
                q32_mul(weight, self.scale).saturating_add(Q32_ONE)
            } else {
                weight
            };
            if !fpoint_greater_than(scaled_weight, min_value) {
                return None;
            }
            let grad = from_center.normalized_with_magnitude(distance);
            return Some((
                if positive { grad.mul(self.scale) } else { grad },
                scaled_weight,
            ));
        }
        let (grad, weight) = if fpoint_less_than(distance1, distance2) {
            if gt_zero(distance1) {
                (
                    self.scaled_normal1,
                    q32_mul(distance1, self.scale).saturating_add(Q32_ONE),
                )
            } else {
                (self.normal1, distance1)
            }
        } else if gt_zero(distance2) {
            (
                self.scaled_normal2,
                q32_mul(distance2, self.scale).saturating_add(Q32_ONE),
            )
        } else {
            (self.normal2, distance2)
        };
        fpoint_greater_than(weight, min_value).then_some((grad, weight))
    }
}

#[cfg(feature = "parallel")]
const RVO_PARALLEL_MIN_MOVABLE: usize = 64;
#[cfg(feature = "parallel")]
const RVO_PARALLEL_MIN_LEN: usize = 16;

fn solve_single_agent(
    inputs: &[AgentInput],
    tree: &NativeQuadtree<'_, '_>,
    agent: &AgentInput,
    inverse_delta_time: i64,
) -> AgentSolution {
    // Locked agents stay in place at zero speed.
    if agent.locked {
        return AgentSolution {
            target_delta: FixedVec2::ZERO,
            speed: 0,
        };
    }
    let (neighbours, neighbour_count) = tree.query_neighbours(agent);
    // A friendly construction still counts toward the 20-neighbour slot cap
    // while contributing no velocity obstacle.
    let mut obstacles = [VelocityObstacle::default(); MAX_NEIGHBOURS];
    let mut obstacle_count = 0usize;
    for &(index, _) in &neighbours[..neighbour_count] {
        let other = &inputs[index];
        if !(other.passable_by_own_group && other.group == agent.group) {
            obstacles[obstacle_count] = neighbour_obstacle(agent, other, inverse_delta_time);
            obstacle_count += 1;
        }
    }
    solve_agent(agent, &obstacles[..obstacle_count])
}

pub(crate) fn solve_agents_into(
    inputs: &[AgentInput],
    inverse_delta_time: i64,
    workspace: &mut RvoWorkspace,
    parallelism: &crate::Parallelism,
) {
    workspace.solutions.clear();
    let Some(tree) = NativeQuadtree::build_in_place(
        inputs,
        workspace.quadtree_capacity,
        &mut workspace.nodes,
        &mut workspace.next,
    ) else {
        return;
    };
    workspace.quadtree_capacity = tree.capacity();
    workspace.solutions.resize(
        inputs.len(),
        AgentSolution {
            target_delta: FixedVec2::ZERO,
            speed: 0,
        },
    );
    let movable_count = inputs.iter().filter(|agent| !agent.locked).count();
    #[cfg(feature = "parallel")]
    if parallelism.should_parallelize(movable_count, RVO_PARALLEL_MIN_MOVABLE) {
        use rayon::prelude::*;
        inputs
            .par_iter()
            .zip(workspace.solutions.par_iter_mut())
            .with_min_len(RVO_PARALLEL_MIN_LEN)
            .for_each(|(agent, slot)| {
                *slot = solve_single_agent(inputs, &tree, agent, inverse_delta_time);
            });
        return;
    }
    #[cfg(not(feature = "parallel"))]
    let _ = (parallelism, movable_count);
    for (agent, slot) in inputs.iter().zip(workspace.solutions.iter_mut()) {
        *slot = solve_single_agent(inputs, &tree, agent, inverse_delta_time);
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(crate) fn solve_agents(
    inputs: &[AgentInput],
    inverse_delta_time: i64,
    capacity: &mut QuadtreeCapacity,
) -> BTreeMap<AgentKey, AgentSolution> {
    let mut workspace = RvoWorkspace {
        quadtree_capacity: *capacity,
        ..RvoWorkspace::default()
    };
    solve_agents_into(
        inputs,
        inverse_delta_time,
        &mut workspace,
        &crate::Parallelism::Serial,
    );
    *capacity = workspace.quadtree_capacity;
    inputs
        .iter()
        .zip(workspace.solutions)
        .map(|(agent, solution)| (agent.key, solution))
        .collect()
}

fn neighbour_obstacle(
    agent: &AgentInput,
    other: &AgentInput,
    inverse_delta_time: i64,
) -> VelocityObstacle {
    let center = other.position.sub(agent.position);
    if agent.group != other.group {
        // Different RVO avoidance groups use observer outer + target inner
        // radius with a fixed 0.01 s horizon.
        return VelocityObstacle::new(
            center,
            FixedVec2::ZERO,
            agent.radius_outer.saturating_add(other.radius_inner),
            DIFFERENT_GROUP_INVERSE_HORIZON,
            inverse_delta_time,
        );
    }
    let avoidance_strength = if other.locked {
        Q32_ONE
    } else {
        let priority_sum = agent.priority.saturating_add(other.priority);
        if priority_sum > 0 {
            q32_div(other.priority, priority_sum)
        } else {
            Q32_ONE / 2
        }
    };
    let other_optimal = lerp(
        other.current_velocity,
        other.desired_velocity,
        avoidance_strength.saturating_mul(2).saturating_sub(Q32_ONE),
    );
    let center_velocity = lerp(agent.current_velocity, other_optimal, avoidance_strength);
    // Same-team-ID agents use their combined team radii regardless of size.
    let radius = if agent.team >= 1 && agent.team == other.team {
        agent.team_radius.saturating_add(other.team_radius)
    } else if agent.size < other.size {
        agent.radius_inner.saturating_add(other.radius_inner)
    } else {
        agent.radius_outer.saturating_add(other.radius_outer)
    };
    VelocityObstacle::new(
        center,
        center_velocity,
        radius,
        DEFAULT_INVERSE_HORIZON,
        inverse_delta_time,
    )
}

fn solve_agent(agent: &AgentInput, obstacles: &[VelocityObstacle]) -> AgentSolution {
    let mut desired = agent.desired_velocity;
    let mut target = agent.desired_target_delta;
    let inside = bias_desired_velocity(obstacles, &mut desired, &mut target);
    if inside {
        let calculated =
            gradient_descent(agent, obstacles, agent.current_velocity, desired, desired);
        // Clamp solved speed with tolerant Q32.32 min so speeds within 43 raw
        // of max_speed snap cleanly to max_speed.
        AgentSolution {
            target_delta: calculated,
            speed: fpoint_min(calculated.magnitude(), agent.max_speed),
        }
    } else {
        // The unobstructed branch preserves the submitted target point rather
        // than replacing it with a one-second desired-velocity endpoint.
        AgentSolution {
            target_delta: target,
            speed: agent.desired_speed,
        }
    }
}

fn bias_desired_velocity(
    obstacles: &[VelocityObstacle],
    desired: &mut FixedVec2,
    target: &mut FixedVec2,
) -> bool {
    let desired_magnitude = desired.magnitude();
    // Accumulate from zero with tolerant max so negative radial weights clamp to zero.
    let desired_is_nan = vec_has_nan(*desired);
    let max_value = obstacles.iter().fold(0, |current, obstacle| {
        fpoint_max(current, obstacle.gradient_weight(*desired, desired_is_nan))
    });
    let inside = fpoint_less_than(0, max_value);
    if desired_magnitude < EPSILON {
        return inside;
    }
    let angle = fpoint_min(DEFAULT_SYMMETRY_BIAS, q32_div(max_value, desired_magnitude));
    *desired = desired.add(desired.clockwise_tangent().mul(angle));
    *target = target.add(target.clockwise_tangent().mul(angle));
    inside
}

fn gradient_descent(
    agent: &AgentInput,
    obstacles: &[VelocityObstacle],
    first: FixedVec2,
    second: FixedVec2,
    desired_velocity: FixedVec2,
) -> FixedVec2 {
    // Check the geometry once for both traces. Each iteration still
    // checks its changing point before using the same bounds.
    let bounded = obstacles.iter().all(VelocityObstacle::bounded);
    let (first_point, first_score) = trace(agent, obstacles, first, desired_velocity, bounded);
    if first == second {
        return first_point;
    }
    let (second_point, second_score) = trace(agent, obstacles, second, desired_velocity, bounded);
    if fpoint_less_than(first_score, second_score) {
        first_point
    } else {
        second_point
    }
}

fn trace(
    agent: &AgentInput,
    obstacles: &[VelocityObstacle],
    mut point: FixedVec2,
    desired_velocity: FixedVec2,
    bounded: bool,
) -> (FixedVec2, i64) {
    // Tolerant max picks the speed term when within 43 raw of outer radius.
    let step_size = fpoint_max(
        agent.radius_outer,
        q32_mul(TRACE_SPEED_WEIGHT, agent.desired_speed),
    );
    // Initialize best_score from the first evaluated sample rather than i64::MAX
    // to avoid subtraction wraparound in tolerant Q32.32 comparisons.
    let desired_speed_sq = q32_mul(agent.desired_speed, agent.desired_speed);
    let mut best_score = 0;
    let mut best_point = point;
    for (step_index, &weight) in TRACE_STEP_WEIGHTS.iter().enumerate() {
        let (gradient, score) = evaluate_gradient(
            agent,
            obstacles,
            point,
            desired_velocity,
            desired_speed_sq,
            bounded,
        );
        if trace_score_replaces_incumbent(step_index, score, best_score) {
            best_score = score;
            best_point = point;
        }
        if step_index + 1 < TRACE_STEP_WEIGHTS.len() {
            let step = q32_mul(weight, step_size);
            let dir = gradient.normalized();
            let next_point = point.add(dir.mul(step));
            if next_point == point && (bounded || step == 0 || dir == FixedVec2::ZERO) {
                break;
            }
            point = next_point;
        }
    }
    (best_point, best_score)
}

fn trace_score_replaces_incumbent(step_index: usize, score: i64, incumbent: i64) -> bool {
    step_index == 0 || fpoint_less_than(score, incumbent)
}

#[inline]
fn obstacle_gradient<const BOUNDED: bool>(
    obstacles: &[VelocityObstacle],
    point: FixedVec2,
) -> (FixedVec2, i64) {
    let mut gradient = FixedVec2::ZERO;
    let mut value = 0;
    let point_is_nan = vec_has_nan(point);
    for obstacle in obstacles {
        if let Some((candidate, weight)) =
            obstacle.scaled_gradient_if_greater::<BOUNDED>(point, point_is_nan, value)
        {
            value = weight;
            gradient = candidate;
        }
    }
    (gradient, value)
}

fn evaluate_gradient(
    agent: &AgentInput,
    obstacles: &[VelocityObstacle],
    point: FixedVec2,
    desired_velocity: FixedVec2,
    desired_speed_sq: i64,
    bounded: bool,
) -> (FixedVec2, i64) {
    let (mut gradient, mut value) = if bounded && point.within(TRACE_COORDINATE_LIMIT) {
        obstacle_gradient::<true>(obstacles, point)
    } else {
        obstacle_gradient::<false>(obstacles, point)
    };
    // Both gradient traces evaluate against the biased synchronized velocity.
    let to_desired = desired_velocity.sub(point);
    let desired_distance = to_desired.magnitude();
    if fpoint_less_than(NORMALIZE_EPSILON, desired_distance) {
        gradient = gradient.add(to_desired.mul(q32_div(DESIRED_VELOCITY_WEIGHT, desired_distance)));
        value = value.saturating_add(q32_mul(desired_distance, DESIRED_VELOCITY_WEIGHT));
    }
    let speed_sq = point.sqr_magnitude();
    if fpoint_less_than(desired_speed_sq, speed_sq) {
        let speed = q32_sqrt(speed_sq);
        let unit_point = point.div(speed);
        if fpoint_greater_than(speed, agent.max_speed) {
            value = value.saturating_add(q32_mul(
                MAX_SPEED_WEIGHT,
                speed.saturating_sub(agent.max_speed),
            ));
            // Divide by speed before applying weight to preserve two-step Q32.32 truncation.
            gradient = gradient.sub(unit_point.mul(MAX_SPEED_WEIGHT));
        }
        value = value.saturating_add(q32_mul(
            GRADIENT_SPEED_WEIGHT,
            speed.saturating_sub(agent.desired_speed),
        ));
        gradient = gradient.sub(unit_point.mul(GRADIENT_SPEED_WEIGHT));
    }
    (gradient, value)
}

fn lerp(left: FixedVec2, right: FixedVec2, amount: i64) -> FixedVec2 {
    // Multiply both endpoints independently before adding to preserve Q32.32
    // truncation order.
    let amount = amount.clamp(0, Q32_ONE);
    left.mul(Q32_ONE.saturating_sub(amount))
        .add(right.mul(amount))
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;

    #[allow(
        clippy::too_many_arguments,
        reason = "the builder mirrors every AgentInput field the tests vary"
    )]
    fn observed_agent(
        key: AgentKey,
        position: FixedVec2,
        radius_inner: i64,
        radius_outer: i64,
        max_speed: i64,
        layer: u32,
        collides_with: u32,
        group: i32,
        locked: bool,
        size: AgentSizeType,
    ) -> AgentInput {
        AgentInput {
            key,
            main_layer: 1,
            layer,
            collides_with,
            group,
            team: 0,
            team_radius: 0,
            passable_by_own_group: false,
            locked,
            tree_position: position,
            position,
            current_velocity: FixedVec2::ZERO,
            desired_velocity: FixedVec2::ZERO,
            desired_target_delta: FixedVec2::ZERO,
            desired_speed: max_speed,
            max_speed,
            published_calculated_speed: max_speed,
            radius_outer,
            radius_inner,
            size,
            priority: Q32_ONE,
        }
    }

    fn tree_members(tree: &NativeQuadtree<'_, '_>, node_index: usize) -> Vec<usize> {
        let node = tree.nodes[node_index];
        if node.child00 != node_index {
            return (0..4)
                .flat_map(|quadrant| tree_members(tree, node.child00 + quadrant))
                .collect();
        }
        std::iter::successors(node.head, |&agent| tree.next[agent]).collect()
    }

    #[test]
    fn a_split_that_grows_the_node_array_loses_the_list_it_splits() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        // Coincident agents, as on a fight's first tree: every split sends
        // the whole list to quadrant 0, and the fourth split of a fresh tree
        // grows the array of 16.
        let inputs = (0..61)
            .map(|id| {
                observed_agent(
                    AgentKey::Unit(id),
                    FixedVec2::ZERO,
                    Q32_ONE,
                    Q32_ONE,
                    0,
                    1,
                    1,
                    0,
                    false,
                    AgentSizeType::S,
                )
            })
            .collect::<Vec<_>>();

        let (mut nodes_a, mut next_a) = (Vec::new(), Vec::new());
        let fresh = NativeQuadtree::build_in_place(
            &inputs,
            QuadtreeCapacity::default(),
            &mut nodes_a,
            &mut next_a,
        )
        .unwrap();
        assert_eq!(fresh.capacity(), QuadtreeCapacity(32));
        assert_eq!(tree_members(&fresh, 0), [60]);

        let grown_cap = fresh.capacity();
        let (mut nodes_b, mut next_b) = (Vec::new(), Vec::new());
        let grown =
            NativeQuadtree::build_in_place(&inputs, grown_cap, &mut nodes_b, &mut next_b).unwrap();
        assert_eq!(grown.capacity(), QuadtreeCapacity(32));
        assert_eq!(tree_members(&grown, 0).len(), 61);
    }

    #[test]
    fn quadtree_builds_from_the_previous_buffer_but_queries_current_positions() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let mut source = observed_agent(
            AgentKey::Unit(1),
            FixedVec2 {
                x: 100 * Q32_ONE,
                y: 0,
            },
            Q32_ONE,
            Q32_ONE,
            0,
            1,
            1,
            0,
            false,
            AgentSizeType::S,
        );
        source.tree_position = FixedVec2::ZERO;
        let mut candidate = observed_agent(
            AgentKey::Unit(2),
            FixedVec2 {
                x: 101 * Q32_ONE,
                y: 0,
            },
            Q32_ONE,
            Q32_ONE,
            0,
            1,
            1,
            1,
            false,
            AgentSizeType::S,
        );
        candidate.tree_position = FixedVec2 {
            x: 200 * Q32_ONE,
            y: 0,
        };
        let inputs = [source, candidate];

        let (mut nodes, mut next) = (Vec::new(), Vec::new());
        let tree = NativeQuadtree::build_in_place(
            &inputs,
            QuadtreeCapacity::default(),
            &mut nodes,
            &mut next,
        )
        .unwrap();
        assert_eq!(tree.bounds.min, source.tree_position);
        assert_eq!(tree.bounds.max, candidate.tree_position);
        assert_eq!(
            tree.query(&source)
                .into_iter()
                .map(|agent| agent.key)
                .collect::<Vec<_>>(),
            [candidate.key]
        );
    }

    #[test]
    fn same_group_pair_matches_native_v7_solution() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let arclight = AgentInput {
            key: AgentKey::Unit(2),
            main_layer: 1,
            layer: 1_024,
            collides_with: 2_147_482_624,
            group: 1,
            team: 0,
            team_radius: 0,
            passable_by_own_group: false,
            locked: false,
            tree_position: FixedVec2 {
                x: 670_862_199_496,
                y: 1_877_415_695_252,
            },
            position: FixedVec2 {
                x: 670_862_199_496,
                y: 1_877_415_695_252,
            },
            current_velocity: FixedVec2 {
                x: -7_307_757_926,
                y: -29_164_898_147,
            },
            desired_velocity: FixedVec2 {
                x: -7_307_989_276,
                y: -29_165_821_440,
            },
            desired_target_delta: FixedVec2 {
                x: -141_818_089_969,
                y: -565_988_938_214,
            },
            desired_speed: 30_064_771_072,
            max_speed: 30_064_771_072,
            published_calculated_speed: 30_064_771_072,
            radius_outer: 34_359_738_368,
            radius_inner: 17_179_869_184,
            size: AgentSizeType::L,
            priority: 2_147_483_648,
        };
        let rhino = AgentInput {
            key: AgentKey::Unit(3),
            main_layer: 1,
            layer: 16_384,
            collides_with: 2_147_467_264,
            group: 1,
            team: 0,
            team_radius: 0,
            passable_by_own_group: false,
            locked: false,
            tree_position: FixedVec2 {
                x: 913_100_625_018,
                y: 2_174_047_205_703,
            },
            position: FixedVec2 {
                x: 913_100_625_018,
                y: 2_174_047_205_703,
            },
            current_velocity: FixedVec2 {
                x: -27_792_516_144,
                y: -62_842_303_808,
            },
            desired_velocity: FixedVec2 {
                x: -27_947_699_456,
                y: -62_772_680_752,
            },
            desired_target_delta: FixedVec2 {
                x: -384_056_515_491,
                y: -862_620_448_665,
            },
            desired_speed: 68_719_476_736,
            max_speed: 68_719_476_736,
            published_calculated_speed: 68_719_476_736,
            radius_outer: 42_949_672_960,
            radius_inner: 25_769_803_776,
            size: AgentSizeType::L,
            priority: Q32_ONE,
        };

        let solutions = solve_agents(
            &[arclight, rhino],
            Q32_ONE * 5,
            &mut QuadtreeCapacity::default(),
        );
        assert_eq!(
            solutions[&AgentKey::Unit(2)],
            AgentSolution {
                target_delta: FixedVec2 {
                    x: -141_818_089_969,
                    y: -565_988_938_214,
                },
                speed: 30_064_771_072,
            }
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn same_group_vo_matches_native_v8_construction() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let arclight = AgentInput {
            key: AgentKey::Unit(2),
            main_layer: 1,
            layer: 1_024,
            collides_with: 2_147_482_624,
            group: 1,
            team: 0,
            team_radius: 0,
            passable_by_own_group: false,
            locked: false,
            tree_position: FixedVec2 {
                x: 673_358_686_856,
                y: 1_880_735_461_297,
            },
            position: FixedVec2 {
                x: 673_358_686_856,
                y: 1_880_735_461_297,
            },
            current_velocity: FixedVec2 {
                x: -7_448_199_731,
                y: -29_127_781_088,
            },
            desired_velocity: FixedVec2 {
                x: -7_448_538_909,
                y: -29_129_107_504,
            },
            desired_target_delta: FixedVec2 {
                x: -148_364_322_183,
                y: -580_210_474_218,
            },
            desired_speed: 30_064_771_072,
            max_speed: 30_064_771_072,
            published_calculated_speed: 30_064_771_072,
            radius_outer: 34_359_738_368,
            radius_inner: 17_179_869_184,
            size: AgentSizeType::L,
            priority: 2_147_483_648,
        };
        let rhino = AgentInput {
            key: AgentKey::Unit(3),
            main_layer: 1,
            layer: 16_384,
            collides_with: 2_147_467_264,
            group: 1,
            team: 0,
            team_radius: 0,
            passable_by_own_group: false,
            locked: false,
            tree_position: FixedVec2 {
                x: 917_439_655_179,
                y: 2_181_187_784_687,
            },
            position: FixedVec2 {
                x: 917_439_655_179,
                y: 2_181_187_784_687,
            },
            current_velocity: FixedVec2 {
                x: -27_821_608_160,
                y: -62_831_627_408,
            },
            desired_velocity: FixedVec2 {
                x: -27_969_365_408,
                y: -62_764_365_344,
            },
            desired_target_delta: FixedVec2 {
                x: -392_445_290_506,
                y: -880_662_797_608,
            },
            desired_speed: 68_719_476_736,
            max_speed: 68_719_476_736,
            published_calculated_speed: 68_719_476_736,
            radius_outer: 42_949_672_960,
            radius_inner: 25_769_803_776,
            size: AgentSizeType::L,
            priority: Q32_ONE,
        };

        let obstacle = neighbour_obstacle(&arclight, &rhino, Q32_ONE * 5);
        assert_eq!(
            (
                obstacle.line1,
                obstacle.line2,
                obstacle.dir1,
                obstacle.dir2,
                obstacle.cutoff_line,
                obstacle.cutoff_dir,
                obstacle.circle_center,
                obstacle.colliding,
                obstacle.radius,
                obstacle.weight_factor,
            ),
            (
                FixedVec2 {
                    x: 3_365_848_657,
                    y: -31_524_083_401,
                },
                FixedVec2 {
                    x: -6_433_823_876,
                    y: -23_561_220_050,
                },
                FixedVec2 {
                    x: -3_319_808_100,
                    y: -2_726_049_968,
                },
                FixedVec2 {
                    x: 1_988_767_472,
                    y: 3_807_065_060,
                },
                FixedVec2 {
                    x: -4_782_976_738,
                    y: -31_541_735_291,
                },
                FixedVec2 {
                    x: -3_333_876_454,
                    y: 2_708_369_114,
                },
                FixedVec2 {
                    x: -723_226_291,
                    y: -26_544_371_255,
                },
                false,
                6_442_450_938,
                Q32_ONE,
            )
        );

        assert_eq!(obstacle.gradient(arclight.desired_velocity).1, -763_110_658);
        assert_eq!(
            solve_agent(&arclight, &[obstacle]),
            AgentSolution {
                target_delta: FixedVec2 {
                    x: -148_364_322_183,
                    y: -580_210_474_218,
                },
                speed: 30_064_771_072,
            }
        );
    }

    /// A construction is a neighbour to both sides and an obstacle only to the
    /// other: a Defensive Wall sinks for its own side, which still counts it
    /// among a unit's twenty neighbours and builds no velocity obstacle from it.
    #[test]
    fn a_construction_is_an_obstacle_to_the_other_group_only() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let wall = |group| AgentInput {
            passable_by_own_group: true,
            ..observed_agent(
                AgentKey::Building(3),
                FixedVec2 {
                    x: 5 * Q32_ONE,
                    y: 0,
                },
                4 * Q32_ONE,
                4 * Q32_ONE,
                0,
                1 << 9,
                0,
                group,
                true,
                AgentSizeType::M,
            )
        };
        let unit = |group| AgentInput {
            desired_velocity: FixedVec2 {
                x: 4 * Q32_ONE,
                y: 0,
            },
            desired_target_delta: FixedVec2 {
                x: 20 * Q32_ONE,
                y: 0,
            },
            ..observed_agent(
                AgentKey::Unit(1),
                FixedVec2::ZERO,
                3 * Q32_ONE,
                6 * Q32_ONE,
                4 * Q32_ONE,
                1 << 8,
                0x7fff_ff00,
                group,
                false,
                AgentSizeType::M,
            )
        };
        let found = |agent: &AgentInput, candidate: AgentInput| {
            let mut neighbours = [(0, 0); MAX_NEIGHBOURS];
            let mut neighbour_count = 0;
            insert_neighbour(
                agent,
                &[candidate],
                0,
                i64::MAX,
                &mut neighbours,
                &mut neighbour_count,
            );
            neighbour_count
        };
        assert_eq!(found(&unit(1), wall(0)), 1, "the other side counts it");
        assert_eq!(found(&unit(0), wall(0)), 1, "and so does its own");

        let solved = |inputs: &[AgentInput]| {
            solve_agents(inputs, Q32_ONE * 5, &mut QuadtreeCapacity::default())[&AgentKey::Unit(1)]
        };
        let alone = solved(&[unit(0)]);
        assert_eq!(
            solved(&[unit(0), wall(0)]),
            alone,
            "its own side walks through it"
        );
        assert_ne!(
            solved(&[unit(1), wall(0)]),
            alone,
            "the other side avoids it"
        );
    }

    #[test]
    fn bounded_gradients_match_saturating_arithmetic_at_the_limits() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let edge = (1_i64 << 60) - 1;
        let corner = FixedVec2 { x: -edge, y: edge };
        let direction = FixedVec2 {
            x: 2 * Q32_ONE,
            y: 2 * Q32_ONE,
        };
        let limit = VelocityObstacle {
            line1: corner,
            dir1: direction,
            colliding: true,
            scale: Q32_ONE,
            ..VelocityObstacle::default()
        };
        let obstacle = |x| {
            VelocityObstacle::new(
                FixedVec2 { x, y: 0 },
                FixedVec2::ZERO,
                Q32_ONE,
                DEFAULT_INVERSE_HORIZON,
                5 * Q32_ONE,
            )
        };
        let values = [-edge, -Q32_ONE, -44, -43, 0, 43, 44, Q32_ONE, edge];
        for vo in [limit, obstacle(Q32_ONE / 2), obstacle(3 * Q32_ONE)] {
            assert!(vo.bounded());
            for x in values {
                for y in values {
                    let point = FixedVec2 { x, y };
                    assert!(point.within(TRACE_COORDINATE_LIMIT));
                    assert_eq!(
                        obstacle_gradient::<true>(&[vo], point),
                        obstacle_gradient::<false>(&[vo], point),
                    );
                }
            }
        }
        let mut outside = limit;
        outside.line1.x -= 1;
        assert!(!outside.bounded());
        assert!(!outside.line1.within(TRACE_COORDINATE_LIMIT));
        outside = limit;
        outside.dir1.y += 1;
        assert!(!outside.bounded());
        outside = limit;
        outside.has_nan = true;
        assert!(!outside.bounded());
    }

    #[test]
    fn trace_step_weights_match_native_division_schedule() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        for (i, &weight) in TRACE_STEP_WEIGHTS.iter().enumerate() {
            let step_index = i64::try_from(i).unwrap();
            let elapsed = q32_div(
                step_index.saturating_mul(Q32_ONE),
                TRACE_ITERATIONS.saturating_mul(Q32_ONE),
            );
            let remaining = Q32_ONE.saturating_sub(elapsed);
            assert_eq!(weight, q32_mul(remaining, remaining));
        }
        assert_eq!(
            DEFAULT_INVERSE_HORIZON,
            q32_div(Q32_ONE, DEFAULT_AGENT_TIME_HORIZON)
        );
    }

    #[test]
    fn bounded_zero_comparisons_match_fpoint_tolerances() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        for d in [
            -(1_i64 << 62),
            -45,
            -44,
            -43,
            -42,
            -1,
            0,
            1,
            42,
            43,
            44,
            45,
            1_i64 << 62,
        ] {
            assert_eq!(d >= -43, fpoint_greater_or_equal(d, 0));
            assert_eq!(d > 43, fpoint_greater_than(d, 0));
            assert_eq!(d <= 43, fpoint_less_or_equal(d, 0));
        }
    }
}
