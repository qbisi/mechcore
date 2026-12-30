//! Spatial quadtree indexing and deterministic target selection / scoring.

use super::skill::SkillState;
use super::*;
use crate::rules::CONSTRUCTION_BUILDING_TYPE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct TargetActorRect {
    pub(in crate::fight) min_x: i64,
    pub(in crate::fight) min_z: i64,
    pub(in crate::fight) max_x: i64,
    pub(in crate::fight) max_z: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) struct FightQuadtreeNode<E> {
    pub(in crate::fight) rect: TargetActorRect,
    pub(in crate::fight) depth: u8,
    pub(in crate::fight) elements: Vec<E>,
    pub(in crate::fight) children: Option<Box<[FightQuadtreeNode<E>; 4]>>,
}

/// Inline path from the quadtree root to a node (up to 12 levels, zero heap allocation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct QuadtreePath {
    steps: [u8; 12],
    len: u8,
}

impl QuadtreePath {
    const fn is_empty(self) -> bool {
        self.len == 0
    }

    fn as_slice(&self) -> &[u8] {
        &self.steps[..usize::from(self.len)]
    }

    fn push(&mut self, child_index: u8) {
        self.steps[usize::from(self.len)] = child_index;
        self.len += 1;
    }

    fn pop(&mut self) {
        self.len -= 1;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct QuadtreeEntry {
    range: TargetActorRect,
    path: QuadtreePath,
}

/// Spatial quadtree for a side's units and map towers, storing each element's
/// insertion bounds and cached node path for O(depth) updates and removals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) struct FightQuadtree<E: Ord> {
    pub(in crate::fight) root: FightQuadtreeNode<E>,
    pub(in crate::fight) ranges: BTreeMap<E, QuadtreeEntry>,
    /// Maximum subdivision depth beyond which nodes do not split.
    max_depth: u8,
}

/// Spatial quadtree type for combat actors (units and map towers).
pub(in crate::fight) type TargetActorQuadtree = FightQuadtree<FightActorRef>;

/// Strict overlap of two axis-aligned rects (`min <= max`).
#[inline]
fn overlaps(one: TargetActorRect, other: TargetActorRect) -> bool {
    one.min_x < other.max_x
        && other.min_x < one.max_x
        && one.min_z < other.max_z
        && other.min_z < one.max_z
}

impl TargetActorRect {
    /// Battlefield bounding rectangle covered by every fight quadtree root.
    pub(in crate::fight) const fn map() -> Self {
        Self {
            min_x: -TARGET_QUADTREE_HALF_WIDTH_Q32,
            min_z: -TARGET_QUADTREE_HALF_HEIGHT_Q32,
            max_x: TARGET_QUADTREE_HALF_WIDTH_Q32,
            max_z: TARGET_QUADTREE_HALF_HEIGHT_Q32,
        }
    }

    pub(in crate::fight) fn around(x_q32: i64, z_q32: i64, radius: i64) -> Self {
        let radius_q32 = space_to_q32(radius.max(0));
        Self {
            min_x: x_q32.saturating_sub(radius_q32),
            min_z: z_q32.saturating_sub(radius_q32),
            max_x: x_q32.saturating_add(radius_q32),
            max_z: z_q32.saturating_add(radius_q32),
        }
    }

    pub(in crate::fight) fn contains(self, other: Self) -> bool {
        self.min_x <= other.min_x
            && self.min_z <= other.min_z
            && self.max_x >= other.max_x
            && self.max_z >= other.max_z
    }

    pub(in crate::fight) fn children(self) -> [Self; 4] {
        let center_x = self.min_x.saturating_add(self.max_x) / 2;
        let center_z = self.min_z.saturating_add(self.max_z) / 2;
        [
            Self {
                min_x: self.min_x,
                min_z: self.min_z,
                max_x: center_x,
                max_z: center_z,
            },
            Self {
                min_x: center_x,
                min_z: self.min_z,
                max_x: self.max_x,
                max_z: center_z,
            },
            Self {
                min_x: self.min_x,
                min_z: center_z,
                max_x: center_x,
                max_z: self.max_z,
            },
            Self {
                min_x: center_x,
                min_z: center_z,
                max_x: self.max_x,
                max_z: self.max_z,
            },
        ]
    }
}

impl<E: Copy + Ord> FightQuadtreeNode<E> {
    pub(in crate::fight) fn new(rect: TargetActorRect, depth: u8) -> Self {
        Self {
            rect,
            depth,
            elements: Vec::new(),
            children: None,
        }
    }

    pub(in crate::fight) fn child_containing(&self, range: TargetActorRect) -> Option<usize> {
        self.children
            .as_ref()?
            .iter()
            .position(|child| child.rect.contains(range))
    }

    fn copy_from(&mut self, source: &Self) {
        self.rect = source.rect;
        self.depth = source.depth;
        self.elements.clone_from(&source.elements);
        match (&mut self.children, &source.children) {
            (Some(dst_children), Some(src_children)) => {
                for (dst, src) in dst_children.iter_mut().zip(src_children.iter()) {
                    dst.copy_from(src);
                }
            }
            (dst, Some(src_children)) => {
                *dst = Some(src_children.clone());
            }
            (dst, None) => {
                *dst = None;
            }
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "quadtree child index is always in 0..4"
    )]
    fn insert(
        &mut self,
        candidate: E,
        ranges: &mut BTreeMap<E, QuadtreeEntry>,
        max_depth: u8,
        path: &mut QuadtreePath,
    ) {
        let range = ranges[&candidate].range;
        if let Some(child_index) = self.child_containing(range) {
            path.push(child_index as u8);
            self.children.as_mut().expect("observed child exists")[child_index]
                .insert(candidate, ranges, max_depth, path);
            path.pop();
            return;
        }

        if self.children.is_none()
            && self.depth < max_depth
            && self.elements.len().saturating_add(1) >= TARGET_QUADTREE_MAX_ELEMENTS
        {
            self.children = Some(Box::new(
                self.rect
                    .children()
                    .map(|rect| Self::new(rect, self.depth.saturating_add(1))),
            ));
            // Distribution scans the old list backwards to preserve exact split ordering.
            for index in (0..self.elements.len()).rev() {
                let old = self.elements[index];
                if let Some(child_index) = self.child_containing(ranges[&old].range) {
                    self.elements.remove(index);
                    path.push(child_index as u8);
                    self.children.as_mut().expect("split children exist")[child_index]
                        .insert(old, ranges, max_depth, path);
                    path.pop();
                }
            }
            if let Some(child_index) = self.child_containing(range) {
                path.push(child_index as u8);
                self.children.as_mut().expect("split children exist")[child_index]
                    .insert(candidate, ranges, max_depth, path);
                path.pop();
                return;
            }
        }
        self.elements.push(candidate);
        ranges
            .get_mut(&candidate)
            .expect("quadtree entry exists")
            .path = *path;
    }

    fn node_at_path(&self, path: &[u8]) -> &Self {
        let mut node = self;
        for &index in path {
            node = &node.children.as_ref().expect("quadtree child exists")[usize::from(index)];
        }
        node
    }

    fn node_at_path_mut(&mut self, path: &[u8]) -> &mut Self {
        let mut node = self;
        for &index in path {
            node = &mut node.children.as_mut().expect("quadtree child exists")[usize::from(index)];
        }
        node
    }

    fn query(&self, overlaps: &impl Fn(TargetActorRect) -> bool, found: &mut Vec<E>) -> bool {
        self.query_visit(overlaps, &mut |elem| found.push(elem))
    }

    fn query_visit(
        &self,
        overlaps: &impl Fn(TargetActorRect) -> bool,
        visit: &mut impl FnMut(E),
    ) -> bool {
        if !overlaps(self.rect) {
            return false;
        }
        for &element in &self.elements {
            visit(element);
        }
        for child in self.children.iter().flat_map(|children| children.iter()) {
            child.query_visit(overlaps, visit);
        }
        true
    }

    fn visit_all(&self, visit: &mut impl FnMut(E)) {
        for &element in &self.elements {
            visit(element);
        }
        if let Some(children) = &self.children {
            for child in children.as_ref() {
                child.visit_all(visit);
            }
        }
    }

    fn query_rect_visit(&self, range: TargetActorRect, visit: &mut impl FnMut(E)) -> bool {
        if !overlaps(self.rect, range) {
            return false;
        }
        if range.contains(self.rect) {
            self.visit_all(visit);
            return true;
        }
        for &element in &self.elements {
            visit(element);
        }
        if let Some(children) = &self.children {
            for child in children.as_ref() {
                child.query_rect_visit(range, visit);
            }
        }
        true
    }

    pub(in crate::fight) fn append_query_order(&self, output: &mut Vec<E>) {
        output.extend(self.elements.iter().copied());
        if let Some(children) = &self.children {
            for child in children.as_ref() {
                child.append_query_order(output);
            }
        }
    }
}

impl<E: Copy + Ord> FightQuadtree<E> {
    /// Creates an empty actor quadtree with default max depth 6.
    pub(in crate::fight) fn new() -> Self {
        Self::with_max_depth(TARGET_QUADTREE_MAX_DEPTH)
    }

    /// Creates an empty quadtree over the battlefield splitting up to `max_depth`.
    pub(in crate::fight) fn with_max_depth(max_depth: u8) -> Self {
        Self {
            root: FightQuadtreeNode::new(TargetActorRect::map(), 0),
            ranges: BTreeMap::new(),
            max_depth,
        }
    }

    pub(in crate::fight) fn insert(&mut self, candidate: E, x_q32: i64, z_q32: i64, radius: i64) {
        self.insert_range(candidate, TargetActorRect::around(x_q32, z_q32, radius));
    }

    pub(in crate::fight) const fn max_depth(&self) -> u8 {
        self.max_depth
    }

    /// Copies the spatial node structure in place for read-only queries,
    /// reusing existing child boxes and element vectors without copying `ranges`.
    pub(in crate::fight) fn copy_for_query_from(&mut self, source: &Self) {
        self.max_depth = source.max_depth;
        self.root.copy_from(&source.root);
    }

    /// Inserts an element by its bounds into the deepest node containing them,
    /// or the root when they extend beyond the battlefield.
    pub(in crate::fight) fn insert_range(&mut self, candidate: E, range: TargetActorRect) {
        let mut path = QuadtreePath::default();
        self.ranges.insert(candidate, QuadtreeEntry { range, path });
        if self.root.rect.contains(range) {
            self.root
                .insert(candidate, &mut self.ranges, self.max_depth, &mut path);
        } else {
            self.root.elements.push(candidate);
        }
    }

    /// Removes `candidate` while preserving the order of remaining elements.
    pub(in crate::fight) fn remove(&mut self, candidate: E) {
        let Some(entry) = self.ranges.remove(&candidate) else {
            return;
        };
        let node = self.root.node_at_path_mut(entry.path.as_slice());
        if let Some(index) = node
            .elements
            .iter()
            .position(|element| *element == candidate)
        {
            node.elements.remove(index);
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "quadtree child index is always in 0..4"
    )]
    pub(in crate::fight) fn position_changed(
        &mut self,
        candidate: E,
        x_q32: i64,
        z_q32: i64,
        radius: i64,
    ) {
        let new_range = TargetActorRect::around(x_q32, z_q32, radius);
        let Some(entry) = self.ranges.get_mut(&candidate) else {
            self.insert_range(candidate, new_range);
            return;
        };
        let mut path = entry.path;
        entry.range = new_range;

        let current = self.root.node_at_path(path.as_slice());
        if current.rect.contains(new_range) {
            let Some(child_index) = current.child_containing(new_range) else {
                return;
            };
            let node = self.root.node_at_path_mut(path.as_slice());
            let index = node
                .elements
                .iter()
                .position(|element| *element == candidate)
                .expect("located quadtree element exists");
            node.elements.remove(index);
            path.push(child_index as u8);
            node.children.as_mut().expect("located child exists")[child_index].insert(
                candidate,
                &mut self.ranges,
                self.max_depth,
                &mut path,
            );
            return;
        }

        // Root-external actors retain their root-list ordinal.
        if path.is_empty() {
            return;
        }
        let node = self.root.node_at_path_mut(path.as_slice());
        let index = node
            .elements
            .iter()
            .position(|element| *element == candidate)
            .expect("located quadtree element exists");
        node.elements.remove(index);
        while !path.is_empty()
            && !self
                .root
                .node_at_path(path.as_slice())
                .rect
                .contains(new_range)
        {
            path.pop();
        }
        self.root.node_at_path_mut(path.as_slice()).insert(
            candidate,
            &mut self.ranges,
            self.max_depth,
            &mut path,
        );
    }

    /// Queries a square of full width `size_q32` centered at `(center_x_q32, center_z_q32)`.
    pub(in crate::fight) fn query_square(
        &self,
        center_x_q32: i64,
        center_z_q32: i64,
        size_q32: i64,
    ) -> Vec<E> {
        let mut found = Vec::new();
        self.query_square_visit(center_x_q32, center_z_q32, size_q32, &mut |elem| {
            found.push(elem);
        });
        found
    }

    pub(in crate::fight) fn query_square_visit(
        &self,
        center_x_q32: i64,
        center_z_q32: i64,
        size_q32: i64,
        visit: &mut impl FnMut(E),
    ) {
        if size_q32 >= 0 && (size_q32 & 1) == 0 {
            let half = size_q32 / 2;
            if let (Some(min_x), Some(max_x), Some(min_z), Some(max_z)) = (
                center_x_q32.checked_sub(half),
                center_x_q32.checked_add(half),
                center_z_q32.checked_sub(half),
                center_z_q32.checked_add(half),
            ) {
                let range = TargetActorRect {
                    min_x,
                    min_z,
                    max_x,
                    max_z,
                };
                if !self.root.query_rect_visit(range, visit) {
                    for &element in &self.root.elements {
                        visit(element);
                    }
                }
                return;
            }
        }
        let overlaps = |rect: TargetActorRect| {
            let axis = |min: i64, max: i64, center: i64| {
                let twice_delta =
                    (i128::from(min) + i128::from(max) - 2 * i128::from(center)).abs();
                twice_delta < i128::from(max) - i128::from(min) + i128::from(size_q32)
            };
            axis(rect.min_x, rect.max_x, center_x_q32) && axis(rect.min_z, rect.max_z, center_z_q32)
        };
        if !self.root.query_visit(&overlaps, visit) {
            for &element in &self.root.elements {
                visit(element);
            }
        }
    }

    /// Queries elements whose nodes overlap `range`; root elements are always included.
    pub(in crate::fight) fn query_rect(&self, range: TargetActorRect) -> Vec<E> {
        self.query(|rect| overlaps(rect, range))
    }

    /// Queries elements whose nodes strictly overlap the circle at
    /// `(x_q32, z_q32)` with radius `radius_q32`; root elements are always included.
    pub(in crate::fight) fn query_circle(&self, x_q32: i64, z_q32: i64, radius_q32: i64) -> Vec<E> {
        let overlaps_circle = |rect: TargetActorRect| {
            let dx = x_q32.min(rect.max_x).max(rect.min_x) - x_q32;
            let dz = z_q32.min(rect.max_z).max(rect.min_z) - z_q32;
            super::math::q32_mul(dz, dz).saturating_add(super::math::q32_mul(dx, dx))
                < super::math::q32_mul(radius_q32, radius_q32)
        };
        self.query(overlaps_circle)
    }

    /// Queries with a range overlap predicate; the root's own elements are
    /// always included.
    pub(in crate::fight) fn query(&self, overlaps: impl Fn(TargetActorRect) -> bool) -> Vec<E> {
        let mut found = Vec::new();
        if !self.root.query(&overlaps, &mut found) {
            found.extend(self.root.elements.iter().copied());
        }
        found
    }

    pub(in crate::fight) fn query_order(&self) -> Vec<E> {
        let mut output = Vec::with_capacity(self.ranges.len());
        self.root.append_query_order(&mut output);
        output
    }

    /// Returns every nonempty node in pre-order traversal.
    pub(in crate::fight) fn all_interactable_nodes(&self) -> Vec<&FightQuadtreeNode<E>> {
        fn append<'a, E>(
            node: &'a FightQuadtreeNode<E>,
            found: &mut Vec<&'a FightQuadtreeNode<E>>,
        ) {
            if !node.elements.is_empty() {
                found.push(node);
            }
            for child in node.children.iter().flat_map(|children| children.iter()) {
                append(child, found);
            }
        }
        let mut found = Vec::new();
        append(&self.root, &mut found);
        found
    }
}

/// Initializes per-side unit-only quadtrees in target-search order.
pub(in crate::fight) fn initialize_mech_quadtrees(
    actors: &ActorMap,
    prepared: &[FightActorRef],
) -> BTreeMap<u32, TargetActorQuadtree> {
    let mut trees = BTreeMap::<u32, TargetActorQuadtree>::new();
    for &candidate in prepared {
        let FightActorRef::Unit(actor_id) = candidate else {
            continue;
        };
        let actor = &actors[&actor_id];
        trees
            .entry(actor.placement.team)
            .or_insert_with(TargetActorQuadtree::new)
            .insert(
                candidate,
                actor.x_q32,
                actor.z_q32,
                actor.rules.collision_radius(),
            );
    }
    trees
}

/// Initializes per-side target quadtrees (map towers in loader order, then
/// units and fortification structures in prepared spatial order).
pub(in crate::fight) fn initialize_target_quadtrees(
    actors: &ActorMap,
    buildings: &[BuildingState],
    prepared: &[FightActorRef],
) -> BTreeMap<u32, TargetActorQuadtree> {
    let mut trees = BTreeMap::<u32, TargetActorQuadtree>::new();
    for building in buildings
        .iter()
        .filter(|building| building.building_type_id != CONSTRUCTION_BUILDING_TYPE)
    {
        trees
            .entry(building.team_id)
            .or_insert_with(TargetActorQuadtree::new)
            .insert(
                FightActorRef::Building(building.building_id),
                building.position.x,
                building.position.z,
                building_radius(building),
            );
    }
    for &candidate in prepared {
        let (team, x, z, radius) = match candidate {
            FightActorRef::Unit(id) => {
                let actor = &actors[&id];
                (
                    actor.placement.team,
                    actor.x_q32,
                    actor.z_q32,
                    actor.rules.collision_radius(),
                )
            }
            FightActorRef::Building(id) => {
                let building = buildings
                    .iter()
                    .find(|building| building.building_id == id)
                    .expect("prepared building exists");
                (
                    building.team_id,
                    building.position.x,
                    building.position.z,
                    building_radius(building),
                )
            }
        };
        trees
            .entry(team)
            .or_insert_with(TargetActorQuadtree::new)
            .insert(candidate, x, z, radius);
    }
    trees
}

/// Distance score penalty (in space units) for an invisible candidate:
/// scored as if 40 metres farther away, while still selectable when no visible
/// candidate is in range.
pub(in crate::fight) const INVISIBLE_DISTANCE_SCORE_OFFSET: i64 = 40_000;

/// Edge-to-edge 2D distance between two circular actors in Q32.32 metres,
/// clamped at zero.
pub(in crate::fight) fn target_edge_distance_q32(
    source_x_q32: i64,
    source_z_q32: i64,
    source_radius: i64,
    target_x_q32: i64,
    target_z_q32: i64,
    target_radius: i64,
) -> i64 {
    native_q32_magnitude(
        target_x_q32.saturating_sub(source_x_q32),
        target_z_q32.saturating_sub(source_z_q32),
    )
    .saturating_sub(space_to_q32(source_radius))
    .saturating_sub(space_to_q32(target_radius))
    .max(0)
}

/// Source parameters shared across all candidates of one score-rating search.
pub(in crate::fight) struct TargetScorer {
    x: i64,
    z: i64,
    radius: i64,
    rotation: i64,
    min_range: i64,
    max_range: i64,
    window: Option<(i64, i64)>,
    score_offset: [i64; 2],
}

impl TargetScorer {
    pub(in crate::fight) fn new(
        x: i64,
        z: i64,
        radius: i64,
        rotation: i64,
        min_range: i64,
        max_range: i64,
        window: Option<(i64, i64)>,
    ) -> Self {
        Self {
            x,
            z,
            radius,
            rotation,
            min_range: space_to_q32(min_range),
            max_range: space_to_q32(max_range),
            window: window.and_then(|(left, right)| rotation_window(rotation, left, right)),
            score_offset: [0; 2],
        }
    }

    pub(in crate::fight) const fn with_score_offset(mut self, score_offset: [i64; 2]) -> Self {
        self.score_offset = score_offset;
        self
    }

    #[inline]
    pub(in crate::fight) const fn score_offset_for(&self, domain: UnitDomain) -> i64 {
        match domain {
            UnitDomain::Ground => self.score_offset[0],
            UnitDomain::Air => self.score_offset[1],
        }
    }

    /// Computes `(edge_distance_q32, Option<score_q32>)`, skipping full angle
    /// computation when a conservative lower bound exceeds `cutoff`.
    pub(in crate::fight) fn score(
        &self,
        x: i64,
        z: i64,
        radius: i64,
        offset: i64,
        cutoff: Option<i64>,
    ) -> (i64, Option<i64>) {
        const MAX_FACTOR: i64 = (TARGET_SCORE_BASE_Q32 + TARGET_SCORE_ANGLE_LIMIT_Q32) >> 32;
        let distance = target_edge_distance_q32(self.x, self.z, self.radius, x, z, radius);
        if distance < self.min_range {
            return (distance, None);
        }
        let offset = space_to_q32(offset);
        let score = |angle, outside| {
            full_rotation_score_from_distance_and_angle_q32(
                distance,
                offset,
                angle,
                self.min_range,
                self.max_range,
                outside,
            )
        };
        // With a normalized rotation the smallest possible angle is -43 raw
        // (rotation-clamping tolerance). Ignoring the window penalty gives a
        // conservative lower bound when the product cannot wrap.
        if let Some(limit) = cutoff
            && (0..=360 * Q32_ONE).contains(&self.rotation)
            && distance.saturating_sub(offset) <= i64::MAX / MAX_FACTOR
            && score(-43, false).is_some_and(|lower| lower >= limit)
        {
            return (distance, None);
        }
        let (angle, left) = calculate_angle_q32(
            self.rotation,
            x.saturating_sub(self.x),
            z.saturating_sub(self.z),
        );
        let outside = self.window.is_some_and(|(min, max)| {
            let bearing = clamp_rotation(if left {
                self.rotation.saturating_sub(angle)
            } else {
                self.rotation.saturating_add(angle)
            });
            !is_in_range_rotation(bearing, min, max)
        });
        (
            distance,
            score(angle, outside).filter(|&value| cutoff.is_none_or(|limit| value < limit)),
        )
    }
}

/// Computes the clamped `(min, max)` scoring window when it strictly narrows
/// the full `[0°, 360°]` circle.
fn rotation_window(rotation_q32: i64, left_q32: i64, right_q32: i64) -> Option<(i64, i64)> {
    let less = fpoint_less_than;
    let full_rotation = 360_i64 << 32;
    let min_q32 = clamp_rotation(rotation_q32.saturating_sub(left_q32));
    let max_q32 = clamp_rotation(rotation_q32.saturating_add(right_q32));
    (less(0, min_q32) && less(max_q32, full_rotation)).then_some((min_q32, max_q32))
}

/// Widens an arc by the attack angle only when its original endpoints
/// differ from 0° and 360°; otherwise the scorer ignores the window.
pub(in crate::fight) fn search_rotation_window(
    rotation: i64,
    rest: i64,
    left: i32,
    right: i32,
    angle: i64,
) -> Option<(i64, i64)> {
    let left = i64::from(left) << 32;
    let right = i64::from(right) << 32;
    let min = clamp_rotation(rest.saturating_sub(left));
    let max = clamp_rotation(rest.saturating_add(right));
    if fpoint_equal(min, 0) || fpoint_equal(max, 360_i64 << 32) {
        return None;
    }
    let off_rest = (rotation - rest + (180_i64 << 32)).rem_euclid(360_i64 << 32) - (180_i64 << 32);
    Some((off_rest + left + angle, right + angle - off_rest))
}

/// Clamps a rotation into `[0°, 360°)` by adding or subtracting one full
/// turn using tolerant Q32.32 comparisons.
pub(in crate::fight) fn clamp_rotation(rotation_q32: i64) -> i64 {
    let full_rotation = 360_i64 << 32;
    if fpoint_less_than(rotation_q32, 0) {
        rotation_q32.saturating_add(full_rotation)
    } else if !fpoint_less_than(rotation_q32, full_rotation) {
        rotation_q32.saturating_sub(full_rotation)
    } else {
        rotation_q32
    }
}

/// Whether `rotation_q32` lies clockwise from `min_q32` to `max_q32` (wrapping
/// through 0° when `min_q32 >= max_q32`), using tolerant Q32.32 comparisons.
pub(in crate::fight) fn is_in_range_rotation(
    rotation_q32: i64,
    min_q32: i64,
    max_q32: i64,
) -> bool {
    let less = fpoint_less_than;
    if less(min_q32, max_q32) {
        !less(rotation_q32, min_q32) && !less(max_q32, rotation_q32)
    } else {
        !(less(max_q32, rotation_q32) && less(rotation_q32, min_q32))
    }
}

pub(in crate::fight) fn full_rotation_score_from_distance_and_angle_q32(
    distance_q32: i64,
    distance_score_offset_q32: i64,
    angle_q32: i64,
    min_range_q32: i64,
    max_range_q32: i64,
    outside_rotation_window: bool,
) -> Option<i64> {
    if distance_q32 < min_range_q32 {
        return None;
    }
    let angle_score_q32 = q32_mul(
        angle_q32.min(TARGET_SCORE_ANGLE_LIMIT_Q32),
        TARGET_SCORE_ANGLE_FACTOR_Q32,
    );
    let distance_score_q32 = distance_q32
        .saturating_sub(distance_score_offset_q32)
        .max(TARGET_SCORE_MIN_DISTANCE_Q32);
    let mut score_q32 = q32_mul(
        distance_score_q32,
        TARGET_SCORE_BASE_Q32.saturating_add(angle_score_q32),
    );
    if distance_q32 > max_range_q32 || outside_rotation_window {
        score_q32 = score_q32.saturating_add(TARGET_SCORE_OUT_OF_RANGE_PENALTY_Q32);
    }
    Some(score_q32.saturating_add(distance_q32))
}

/// Minimum search window half-width around the searcher in space units:
/// `max(range, 400 m)` yields at least an 800-metre square search query.
const SEARCH_MIN_RADIUS: i64 = 400_000;

/// Tracks the lowest-scored candidate overall and the lowest-scored visible
/// fallback candidate, which receives the previous best when a lower visible
/// score replaces it.
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::fight) struct Scoring {
    best: Option<(FightActorRef, i64, bool)>,
    next: Option<(FightActorRef, i64)>,
}

impl Scoring {
    /// Offers one candidate to the selector and returns its edge distance for
    /// the independent nearest-actor query.
    pub(in crate::fight) fn consider_target(
        &mut self,
        scorer: &TargetScorer,
        candidate: FightActorRef,
        target: FightActorView,
        live: bool,
    ) -> i64 {
        let (x, z, visible) = if live {
            (target.x_q32, target.z_q32, target.visible)
        } else {
            (target.query_x_q32, target.query_z_q32, target.query_visible)
        };
        let domain_offset = scorer.score_offset_for(target.domain);
        let offset = if visible {
            domain_offset
        } else {
            domain_offset.saturating_sub(INVISIBLE_DISTANCE_SCORE_OFFSET)
        };
        let (distance, score) = scorer.score(x, z, target.radius, offset, self.cutoff(visible));
        if let Some(score) = score {
            self.consider(candidate, score, visible);
        }
        distance
    }

    /// A visible candidate can still take the fallback slot. An invisible
    /// one must beat the best. Equal scores preserve the first candidate.
    pub(in crate::fight) fn cutoff(&self, visible: bool) -> Option<i64> {
        if visible {
            self.next.map(|(_, score)| score)
        } else {
            self.best.map(|(_, score, _)| score)
        }
    }

    pub(in crate::fight) fn consider(
        &mut self,
        candidate: FightActorRef,
        score: i64,
        visible: bool,
    ) {
        match self.best {
            Some((_, best_score, _)) if score >= best_score => {
                if visible && self.next.is_none_or(|(_, next_score)| score < next_score) {
                    self.next = Some((candidate, score));
                }
            }
            previous => {
                if let Some((previous, previous_score, true)) = previous {
                    self.next = Some((previous, previous_score));
                }
                self.best = Some((candidate, score, visible));
            }
        }
    }

    /// Selects the lowest-scored candidate, unless it is invisible and the
    /// visible fallback candidate is within the attacker's attack range.
    pub(in crate::fight) fn chosen(
        self,
        reaches: impl Fn(FightActorRef) -> bool,
    ) -> Option<FightActorRef> {
        let (best, _, visible) = self.best?;
        match self.next {
            Some((next, _)) if !visible && reaches(next) => Some(next),
            _ => Some(best),
        }
    }
}

const DENSE_STAMP_LIMIT: usize = 65_536;

/// Reusable generation-stamped membership set for target-search candidate
/// filtering, keeping `Unit` and `Building` ID namespaces disjoint.
#[derive(Default)]
pub(in crate::fight) struct CandidateStampSet {
    epoch: u32,
    unit_stamps: Vec<u32>,
    building_stamps: Vec<u32>,
    overflow: BTreeSet<FightActorRef>,
}

impl CandidateStampSet {
    #[inline]
    fn clear(&mut self) {
        if self.epoch == u32::MAX {
            self.unit_stamps.fill(0);
            self.building_stamps.fill(0);
            self.epoch = 1;
        } else {
            self.epoch += 1;
        }
        if !self.overflow.is_empty() {
            self.overflow.clear();
        }
    }

    #[inline]
    fn insert(&mut self, actor: FightActorRef) {
        let epoch = self.epoch;
        match actor {
            FightActorRef::Unit(id) => {
                if let Ok(idx) = usize::try_from(id)
                    && idx < DENSE_STAMP_LIMIT
                {
                    if idx >= self.unit_stamps.len() {
                        self.unit_stamps.resize(idx + 1, 0);
                    }
                    self.unit_stamps[idx] = epoch;
                    return;
                }
            }
            FightActorRef::Building(id) => {
                if let Ok(idx) = usize::try_from(id)
                    && idx < DENSE_STAMP_LIMIT
                {
                    if idx >= self.building_stamps.len() {
                        self.building_stamps.resize(idx + 1, 0);
                    }
                    self.building_stamps[idx] = epoch;
                    return;
                }
            }
        }
        self.overflow.insert(actor);
    }

    #[inline]
    fn contains(&self, actor: FightActorRef) -> bool {
        let epoch = self.epoch;
        match actor {
            FightActorRef::Unit(id) => {
                if let Ok(idx) = usize::try_from(id)
                    && idx < DENSE_STAMP_LIMIT
                {
                    self.unit_stamps.get(idx).copied() == Some(epoch)
                } else {
                    self.overflow.contains(&actor)
                }
            }
            FightActorRef::Building(id) => {
                if let Ok(idx) = usize::try_from(id)
                    && idx < DENSE_STAMP_LIMIT
                {
                    self.building_stamps.get(idx).copied() == Some(epoch)
                } else {
                    self.overflow.contains(&actor)
                }
            }
        }
    }
}

/// Reusable per-search scratch buffers; passed by `&mut` into the core
/// selector so parallel prepared searches can own one per worker.
#[derive(Default)]
pub(in crate::fight) struct SearchScratch {
    nearby: CandidateStampSet,
    /// Indexed by unit ID during deployment presearch only. Buildings and
    /// sparse IDs beyond the initial units still use the regular lookup.
    pub(in crate::fight) presearch_units: Vec<Option<FightActorView>>,
    /// Reusable buffer for two-pass priority selectors (e.g. `HighestLife`).
    priority_candidates: Vec<(FightActorRef, FightActorView, bool)>,
}

/// Key describing the scoring frame of a cached prepared search result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PreparedSearchSource {
    team: u32,
    attack_range: i64,
    child_range: i64,
    rotation: i64,
    window: Option<(i64, i64)>,
}

#[derive(Clone, Copy, Default)]
struct PreparedSearchResult {
    nearest_actor: Option<FightActorRef>,
    scoring: Scoring,
    source: PreparedSearchSource,
}

#[derive(Default)]
pub(in crate::fight) struct PreparedSearchCache {
    epoch: u32,
    team_change_epoch: u64,
    dense: Vec<(u32, PreparedSearchResult)>,
    overflow: std::collections::HashMap<u64, PreparedSearchResult>,
}

impl PreparedSearchCache {
    fn clear(&mut self) {
        if self.epoch == u32::MAX {
            for (stamp, _) in &mut self.dense {
                *stamp = 0;
            }
            self.epoch = 1;
        } else {
            self.epoch += 1;
        }
        if !self.overflow.is_empty() {
            self.overflow.clear();
        }
    }

    #[cfg(feature = "parallel")]
    #[inline]
    fn insert(&mut self, id: u64, value: PreparedSearchResult) {
        if let Ok(idx) = usize::try_from(id)
            && idx < DENSE_STAMP_LIMIT
        {
            if idx >= self.dense.len() {
                self.dense
                    .resize(idx + 1, (0, PreparedSearchResult::default()));
            }
            self.dense[idx] = (self.epoch, value);
        } else {
            self.overflow.insert(id, value);
        }
    }

    #[inline]
    fn get(&self, id: u64) -> Option<PreparedSearchResult> {
        if let Ok(idx) = usize::try_from(id)
            && idx < DENSE_STAMP_LIMIT
        {
            self.dense
                .get(idx)
                .and_then(|&(stamp, value)| (stamp == self.epoch).then_some(value))
        } else {
            self.overflow.get(&id).copied()
        }
    }
}

#[derive(Clone, Copy)]
enum NearestUpdate {
    Unchanged,
    Set(Option<FightActorRef>),
}

#[cfg(feature = "parallel")]
const PREPARED_SEARCH_MIN_TASKS: usize = 48;
#[cfg(feature = "parallel")]
const PREPARED_SEARCH_MIN_LEN: usize = 16;

impl Simulation {
    fn prepared_search_source(
        &self,
        id: u64,
        source: &super::attacker::Attacker<'_>,
    ) -> PreparedSearchSource {
        let child_range = if self.actors[&id].skills.main.standalone() {
            source
                .attack_range
                .saturating_sub(self.main_attack_range(id))
        } else {
            0
        };
        PreparedSearchSource {
            team: source.team,
            attack_range: source.attack_range,
            child_range,
            rotation: source.query_rotation_q32,
            window: source.rotation_window_q32,
        }
    }

    /// Precomputes eligible tick-start prepared searches across workers when
    /// parallelism is enabled. Any team or weapon-frame mismatch falls back to
    /// the serial scorer.
    #[cfg(feature = "parallel")]
    pub(in crate::fight) fn precompute_prepared_searches(
        &mut self,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) {
        use rayon::prelude::*;
        if !self
            .parallelism
            .should_parallelize(self.actors.len(), PREPARED_SEARCH_MIN_TASKS)
        {
            return;
        }
        let actor_ids: Vec<u64> = self
            .actors
            .iter()
            .filter_map(|(&id, actor)| {
                if !actor.alive()
                    || self.is_travelling(id)
                    || !actor.skills_active
                    || !actor.skills.main.search_prepared
                {
                    return None;
                }
                let needs_search = match actor.skills.main.lock_target {
                    None => true,
                    Some(lock) => match self.fight_actor(lock) {
                        None => true,
                        Some(target) => {
                            if !target.alive || target.team == actor.placement.team {
                                true
                            } else if matches!(
                                actor.skills.main.state,
                                skill::SkillState::Idle { .. }
                            ) && actor.skills.main.search_target_time <= 0
                            {
                                let reach_q32 = space_to_q32(
                                    actor
                                        .target_query_ranges
                                        .0
                                        .saturating_add(actor.rules.collision_radius())
                                        .saturating_add(target.radius),
                                );
                                target.x_q32.abs_diff(actor.x_q32) > reach_q32.unsigned_abs()
                                    || target.z_q32.abs_diff(actor.z_q32) > reach_q32.unsigned_abs()
                            } else {
                                false
                            }
                        }
                    },
                };
                needs_search.then_some(id)
            })
            .collect();
        if !self
            .parallelism
            .should_parallelize(actor_ids.len(), PREPARED_SEARCH_MIN_TASKS)
        {
            return;
        }
        let computed: Vec<(u64, PreparedSearchResult)> = actor_ids
            .par_iter()
            .with_min_len(PREPARED_SEARCH_MIN_LEN)
            .map_init(SearchScratch::default, |scratch, &id| {
                let skill_ref = SkillRef::main(FightActorRef::Unit(id));
                let source = self.skill_attacker(skill_ref)?;
                if !source.searches {
                    return None;
                }
                let (nearest_actor, scoring) =
                    self.score_prepared_main_with_scratch(&source, target_search_order, scratch);
                Some((
                    id,
                    PreparedSearchResult {
                        nearest_actor,
                        scoring,
                        source: self.prepared_search_source(id, &source),
                    },
                ))
            })
            .flatten()
            .collect();
        self.prepared_search_cache.team_change_epoch = self.team_change_epoch;
        for (id, result) in computed {
            self.prepared_search_cache.insert(id, result);
        }
    }

    /// Captures tick-start building liveness and per-unit search parameters.
    pub(in crate::fight) fn refresh_target_query_snapshot(&mut self) {
        self.prepared_search_cache.clear();
        self.buildings_query_alive = super::standing_buildings(&self.buildings);
        self.snapshot_search_ranges(true);
    }

    /// Reads per-unit search ranges and eligibility before any actor updates,
    /// then installs the tick-start query snapshots.
    pub(in crate::fight) fn snapshot_search_ranges(&mut self, prepare_searches: bool) {
        let mut queued = Vec::with_capacity(if prepare_searches {
            self.actors.len()
        } else {
            0
        });
        let mut ranges = Vec::with_capacity(self.actors.len());
        for (&id, actor) in &self.actors {
            // Grouped non-standalone skills and live-priority selectors
            // (e.g. `HighestLife`) run live selection whenever they search.
            let main = &actor.skills.main;
            let live_priority = self.effective_target_priority(id).is_some();
            let eligible = self.step_now > 0
                && actor.alive()
                && !self.is_travelling(id)
                && !live_priority
                && (main.group_size() <= 1 || main.standalone());
            let slots = if !prepare_searches {
                0
            } else if main.standalone() {
                main.group_size()
            } else {
                1
            };
            for slot in 0..slots {
                let skill = main.group_skill(slot);
                let lock_gone = || {
                    skill
                        .lock_target
                        .and_then(|lock| self.fight_actor(lock))
                        .is_none_or(|lock| !lock.alive)
                };
                let prepared = eligible
                    && match skill.state {
                        SkillState::Idle { .. } => skill.search_target_time < 1 || lock_gone(),
                        SkillState::Attack(_) => lock_gone(),
                        SkillState::Prepare { .. }
                        | SkillState::Cooling { .. }
                        | SkillState::Reloading { .. }
                        | SkillState::Lock => false,
                    };
                queued.push(prepared);
            }
            let score_offsets = if self.is_travelling(id) {
                [0; 2]
            } else {
                actor.stats.score_offset()
            };
            ranges.push((
                (self.main_attack_range(id), self.main_min_range(id)),
                self.skill_targets(SkillRef::main(FightActorRef::Unit(id)))
                    .expect("actor exists"),
                score_offsets,
                slots,
            ));
        }
        let mut queued = queued.into_iter();
        for (actor, (ranges, targets, score_offsets, slots)) in self.actors.values_mut().zip(ranges)
        {
            actor.target_query_ranges = ranges;
            actor.target_query_targets = targets;
            actor.target_query_score_offsets = score_offsets;
            if !prepare_searches {
                continue;
            }
            // Tick-start poses stay fixed while earlier actors move.
            actor.target_query_x_q32 = actor.x_q32;
            actor.target_query_z_q32 = actor.z_q32;
            actor.target_query_source_rotation_q32 = if actor.has_body() {
                actor
                    .skills
                    .main
                    .weapon_rotations_q32
                    .first()
                    .copied()
                    .unwrap_or(actor.body_rotation_q32)
            } else {
                actor.body_rotation_q32
            };
            actor.target_query_alive = actor.alive();
            actor.target_query_visibility = actor.visibility;
            actor.target_query_domain = actor.domain;
            actor.skills.main.searched_this_tick = false;
            for slot in 0..slots {
                actor.skills.main.group_skill_mut(slot).search_prepared =
                    queued.next().expect("one decision per prepared skill");
            }
        }
        debug_assert!(queued.next().is_none());
    }

    /// Whether this skill's search was prepared on the tick-start query snapshot.
    pub(in crate::fight) fn prepared_at_tick_start(&self, skill_ref: SkillRef) -> bool {
        self.skill(skill_ref).search_prepared
    }

    /// Refreshes per-team active opponent lists in list order, with map towers
    /// first, followed by active units and structures. Domain-specific lists
    /// retain that order.
    pub(in crate::fight) fn refresh_opponent_actor_lists(&mut self) {
        let mut order = BTreeMap::<u32, Vec<FightActorRef>>::new();
        for building in self
            .buildings
            .iter()
            .filter(|building| building.building_type_id != CONSTRUCTION_BUILDING_TYPE)
        {
            order
                .entry(building.team_id)
                .or_default()
                .push(FightActorRef::Building(building.building_id));
        }
        for &reference in &self.active_actors {
            if let Some(actor) = self.fight_actor(reference) {
                order.entry(actor.team).or_default().push(reference);
            }
        }
        let by_domain = |domain| {
            order
                .iter()
                .map(|(&team, actors)| {
                    (
                        team,
                        actors
                            .iter()
                            .copied()
                            .filter(|&actor| self.domain_of(actor) == domain)
                            .collect(),
                    )
                })
                .collect()
        };
        let ground = by_domain(UnitDomain::Ground);
        let air = by_domain(UnitDomain::Air);
        self.opponent_ground_actors = ground;
        self.opponent_air_actors = air;
        self.opponent_actors = order;
    }

    /// Withdraws an actor from its old opponents' lists after a team change.
    pub(in crate::fight) fn remove_opponent_actor(&mut self, actor: FightActorRef) {
        for lists in [
            &mut self.opponent_actors,
            &mut self.opponent_ground_actors,
            &mut self.opponent_air_actors,
        ] {
            for candidates in lists.values_mut() {
                candidates.retain(|&candidate| candidate != actor);
            }
        }
    }

    /// Appends a converted actor to its new team's opponent lists for its
    /// current domain.
    pub(in crate::fight) fn add_opponent_actor(&mut self, actor: FightActorRef, team: u32) {
        self.opponent_actors.entry(team).or_default().push(actor);
        let domain = self.domain_of(actor);
        let lists = match domain {
            UnitDomain::Ground => &mut self.opponent_ground_actors,
            UnitDomain::Air => &mut self.opponent_air_actors,
        };
        lists.entry(team).or_default().push(actor);
    }

    /// Returns opponent actors by domain from the last refresh.
    fn opponent_actor_order(
        &self,
        targets: crate::rules::AttackTargets,
    ) -> &BTreeMap<u32, Vec<FightActorRef>> {
        match (targets.ground, targets.air) {
            (true, false) => &self.opponent_ground_actors,
            (false, true) => &self.opponent_air_actors,
            _ => &self.opponent_actors,
        }
    }

    pub(in crate::fight) fn target_search_order(&self) -> BTreeMap<u32, Vec<FightActorRef>> {
        self.target_quadtrees
            .iter()
            .map(|(&team, tree)| (team, tree.query_order()))
            .collect()
    }

    /// Test helper selecting a unit target with the normal score-rating selector.
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(in crate::fight) fn select_normal_unit_target(
        &mut self,
        actor_id: u64,
    ) -> Result<Option<u64>> {
        let target_search_order = self.target_search_order();
        self.select_normal_unit_target_with_order(actor_id, &target_search_order, false)
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(in crate::fight) fn select_normal_unit_target_with_order(
        &mut self,
        actor_id: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        use_live_candidate_positions: bool,
    ) -> Result<Option<u64>> {
        match self.select_normal_target_with_order(
            SkillRef::main(FightActorRef::Unit(actor_id)),
            target_search_order,
            use_live_candidate_positions,
        )? {
            Some(FightActorRef::Unit(unit_id)) => Ok(Some(unit_id)),
            Some(FightActorRef::Building(building_id)) => Err(Error::new(format!(
                "Normal selector chose building {building_id}, but this caller requires a unit"
            ))),
            None => Ok(None),
        }
    }

    fn fill_search_candidates_for(
        &self,
        source: &super::attacker::Attacker<'_>,
        prepared: bool,
        widening: i64,
        out: &mut CandidateStampSet,
    ) {
        let radius_q32 = space_to_q32(
            source
                .attack_range
                .max(SEARCH_MIN_RADIUS)
                .saturating_add(widening),
        );
        let (trees, x_q32, z_q32) = if prepared {
            (
                &self.prepared_target_quadtrees,
                source.query_x_q32,
                source.query_z_q32,
            )
        } else {
            (&self.target_quadtrees, source.x_q32, source.z_q32)
        };
        let size_q32 = radius_q32.saturating_mul(2);
        out.clear();
        for (&team, tree) in trees {
            if team != source.team {
                tree.query_square_visit(x_q32, z_q32, size_q32, &mut |actor| {
                    out.insert(actor);
                });
            }
        }
    }

    /// Returns all live, non-hidden actors whose 2D distance (minus target
    /// radius when requested) from `(x_q32, z_q32)` is at most `range_q32`.
    pub(in crate::fight) fn actors_in_range(
        &self,
        (x_q32, z_q32): (i64, i64),
        range_q32: i64,
        (domains, target_radius): (crate::rules::AttackTargets, bool),
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Vec<FightActorRef> {
        target_search_order
            .values()
            .flatten()
            .filter_map(|&candidate| {
                let actor = self.fight_actor(candidate)?;
                if !actor.alive
                    || actor.visibility == Visibility::Hide
                    || !domains.accepts(actor.domain)
                {
                    return None;
                }
                let radius = if target_radius {
                    space_to_q32(actor.radius)
                } else {
                    0
                };
                let distance = native_q32_magnitude(
                    actor.x_q32.saturating_sub(x_q32),
                    actor.z_q32.saturating_sub(z_q32),
                )
                .saturating_sub(radius);
                fpoint_less_or_equal(distance, range_q32).then_some(candidate)
            })
            .collect()
    }

    /// Selects the lowest-scored enemy target for `skill_ref` using the
    /// prepared tick-start snapshot (when `!use_live_candidate_positions`) or
    /// live candidate positions.
    pub(in crate::fight) fn select_normal_target_with_order(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        use_live_candidate_positions: bool,
    ) -> Result<Option<FightActorRef>> {
        if self.is_side_arm(skill_ref) {
            return Ok(self.select_side_arm_target(skill_ref, target_search_order));
        }
        let mut scratch = std::mem::take(&mut self.search_scratch);
        let outcome = {
            let source = self
                .skill_attacker(skill_ref)
                .ok_or_else(|| Error::new("target selector source is absent"))?;
            let (found, nearest) = self.perform_normal_skill_search(
                &source,
                target_search_order,
                !use_live_candidate_positions,
                &mut scratch,
            );
            if matches!(skill_ref.slot, SkillSlot::Extra(_)) {
                let (re_found, re_nearest) =
                    self.search_extra_skill(&source, target_search_order, found, &mut scratch);
                let final_nearest = match re_nearest {
                    NearestUpdate::Unchanged => nearest,
                    set @ NearestUpdate::Set(_) => set,
                };
                (re_found, final_nearest)
            } else {
                (found, nearest)
            }
        };
        self.search_scratch = scratch;
        let (found, updated_nearest) = outcome;
        if let NearestUpdate::Set(nearest) = updated_nearest {
            self.skill_mut(skill_ref).nearest_actor = nearest;
        }
        Ok(found)
    }

    fn search_extra_skill(
        &self,
        source: &super::attacker::Attacker<'_>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        found: Option<FightActorRef>,
        scratch: &mut SearchScratch,
    ) -> (Option<FightActorRef>, NearestUpdate) {
        let Some(building @ FightActorRef::Building(_)) = found else {
            return (found, NearestUpdate::Unchanged);
        };
        if source.attack_damage != 0
            || self.skill_shield_damage(source.skill).is_none()
            || self.shield_around(building).is_some()
        {
            return (found, NearestUpdate::Unchanged);
        }
        let (chosen, nearest) = self.select_in_square_with_scratch(
            source,
            target_search_order,
            true,
            None,
            Some(building),
            scratch,
        );
        (chosen, NearestUpdate::Set(nearest))
    }

    fn perform_normal_skill_search(
        &self,
        source: &super::attacker::Attacker<'_>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        prepared: bool,
        scratch: &mut SearchScratch,
    ) -> (Option<FightActorRef>, NearestUpdate) {
        if !source.searches {
            return (None, NearestUpdate::Unchanged);
        }
        if prepared {
            let cached = if source.skill.slot == SkillSlot::Main
                && self.prepared_search_cache.team_change_epoch == self.team_change_epoch
                && let FightActorRef::Unit(id) = source.owner
            {
                self.prepared_search_cache
                    .get(id)
                    .filter(|entry| entry.source == self.prepared_search_source(id, source))
            } else {
                None
            };
            let (nearest_actor, scoring) = if let Some(entry) = cached {
                (entry.nearest_actor, entry.scoring)
            } else {
                self.score_prepared_main_with_scratch(source, target_search_order, scratch)
            };
            let chosen = self.resolve_scoring(source, scoring);
            if nearest_actor.is_some() {
                match chosen {
                    Some(chosen)
                        if self
                            .fight_actor(chosen)
                            .is_some_and(|target| target.team == source.team) => {}
                    Some(chosen) if self.fight_actor(chosen).is_some_and(|target| target.alive) => {
                        return (Some(chosen), NearestUpdate::Set(nearest_actor));
                    }
                    _ => {
                        let (fallback, nearest) = self.select_in_square_with_scratch(
                            source,
                            target_search_order,
                            true,
                            None,
                            None,
                            scratch,
                        );
                        return (fallback, NearestUpdate::Set(nearest));
                    }
                }
            }
        }
        for widening in [0, 200, 500] {
            let (chosen, nearest) = self.select_in_square_with_scratch(
                source,
                target_search_order,
                true,
                Some(widening),
                None,
                scratch,
            );
            if chosen.is_some() {
                return (chosen, NearestUpdate::Set(nearest));
            }
        }
        let (fallback, nearest) = self.select_in_square_with_scratch(
            source,
            target_search_order,
            true,
            None,
            None,
            scratch,
        );
        (fallback, NearestUpdate::Set(nearest))
    }

    fn select_mech_target(
        &self,
        source: &super::attacker::Attacker<'_>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        use_live_candidate_positions: bool,
        scratch: &mut SearchScratch,
    ) -> (Option<FightActorRef>, NearestUpdate) {
        if !source.searches {
            return (None, NearestUpdate::Unchanged);
        }
        let (chosen, nearest) = self.select_in_square_with_scratch(
            source,
            target_search_order,
            use_live_candidate_positions,
            None,
            None,
            scratch,
        );
        (chosen, NearestUpdate::Set(nearest))
    }

    fn score_prepared_main_with_scratch(
        &self,
        source: &super::attacker::Attacker<'_>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        scratch: &mut SearchScratch,
    ) -> (Option<FightActorRef>, Scoring) {
        let mut nearest_actor = None;
        let mut scoring = Scoring::default();
        for widening in [0, 200, 500] {
            (nearest_actor, scoring) = self.score_in_square_with_scratch(
                source,
                target_search_order,
                false,
                Some(widening),
                None,
                scratch,
            );
            if nearest_actor.is_some() {
                break;
            }
        }
        (nearest_actor, scoring)
    }

    fn resolve_scoring(
        &self,
        source: &super::attacker::Attacker<'_>,
        scoring: Scoring,
    ) -> Option<FightActorRef> {
        scoring.chosen(|next| {
            self.fight_actor(next).is_some_and(|target| {
                self.reaches_hidden(source.owner, target.visibility)
                    && source.reaches(target.x_q32, target.z_q32, target.radius)
            })
        })
    }

    pub(in crate::fight) fn select_in_square_with_scratch(
        &self,
        source: &super::attacker::Attacker<'_>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        use_live_candidate_positions: bool,
        widening: Option<i64>,
        exclude: Option<FightActorRef>,
        scratch: &mut SearchScratch,
    ) -> (Option<FightActorRef>, Option<FightActorRef>) {
        let (nearest_actor, scoring) = self.score_in_square_with_scratch(
            source,
            target_search_order,
            use_live_candidate_positions,
            widening,
            exclude,
            scratch,
        );
        (self.resolve_scoring(source, scoring), nearest_actor)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "candidate filtering, direct quadtree fast path, and fallback scan share scoring state"
    )]
    fn score_in_square_with_scratch(
        &self,
        source: &super::attacker::Attacker<'_>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        use_live_candidate_positions: bool,
        widening: Option<i64>,
        exclude: Option<FightActorRef>,
        scratch: &mut SearchScratch,
    ) -> (Option<FightActorRef>, Scoring) {
        let mut scoring = Scoring::default();
        let (targets, score_offset) = match source.owner {
            FightActorRef::Unit(id)
                if !use_live_candidate_positions && source.skill.slot == SkillSlot::Main =>
            {
                (
                    self.actors[&id].target_query_targets,
                    self.actors[&id].target_query_score_offsets,
                )
            }
            _ => (source.targets, source.score_offset),
        };
        let (attack_range, min_range) = match source.owner {
            FightActorRef::Unit(id)
                if !use_live_candidate_positions && source.skill.slot == SkillSlot::Main =>
            {
                let (attack_range, min_range) = self.actors[&id].target_query_ranges;
                let child_range = if self.skill(source.skill).standalone() {
                    source
                        .attack_range
                        .saturating_sub(self.main_attack_range(id))
                } else {
                    0
                };
                (attack_range.saturating_add(child_range), min_range)
            }
            _ => (source.attack_range, source.min_range),
        };
        // Track the first candidate strictly nearer than any seen so far,
        // regardless of the skill's minimum range.
        let mut nearest: Option<(FightActorRef, i64)> = None;

        let scorer = TargetScorer::new(
            source.query_x_q32,
            source.query_z_q32,
            source.radius,
            source.query_rotation_q32,
            min_range,
            attack_range,
            source.rotation_window_q32,
        )
        .with_score_offset(score_offset);
        let highest_life = source.target_priority
            == Some(mechcore_modpack::pack_rules::TargetPriority::HighestLife);
        let min_range_q32 = space_to_q32(min_range);
        let max_range_q32 = space_to_q32(attack_range);
        let mut max_in_range_life: Option<i64> = None;
        if highest_life {
            scratch.priority_candidates.clear();
        }
        let score_one = |candidate: FightActorRef,
                         target: FightActorView,
                         nearest: &mut Option<(FightActorRef, i64)>,
                         scoring: &mut Scoring| {
            let distance =
                scoring.consider_target(&scorer, candidate, target, use_live_candidate_positions);
            if nearest.is_none_or(|(_, least)| distance < least) {
                *nearest = Some((candidate, distance));
            }
        };
        let mut accept =
            |candidate: FightActorRef,
             target: FightActorView,
             nearest: &mut Option<(FightActorRef, i64)>,
             scoring: &mut Scoring,
             priority_candidates: &mut Vec<(FightActorRef, FightActorView, bool)>| {
                if highest_life {
                    let (tx, tz, vis) = if use_live_candidate_positions {
                        (target.x_q32, target.z_q32, target.visibility)
                    } else {
                        (
                            target.query_x_q32,
                            target.query_z_q32,
                            target.query_visibility,
                        )
                    };
                    let distance = target_edge_distance_q32(
                        source.query_x_q32,
                        source.query_z_q32,
                        source.radius,
                        tx,
                        tz,
                        target.radius,
                    );
                    let in_range = self.reaches_hidden(source.owner, vis)
                        && distance >= min_range_q32
                        && distance <= max_range_q32;
                    if in_range {
                        max_in_range_life = Some(
                            max_in_range_life.map_or(target.life, |best| best.max(target.life)),
                        );
                    }
                    priority_candidates.push((candidate, target, in_range));
                } else {
                    score_one(candidate, target, nearest, scoring);
                }
            };

        let admits = |candidate: FightActorRef, target: FightActorView| -> bool {
            if exclude.is_some_and(|passed| {
                candidate == passed
                    || (matches!(candidate, FightActorRef::Building(_))
                        && self.shield_around(candidate).is_none())
            }) {
                return false;
            }
            let (candidate_alive, candidate_targetable) = if use_live_candidate_positions {
                (target.alive, target.targetable)
            } else {
                (target.query_alive, target.query_targetable)
            };
            candidate_alive
                && candidate_targetable
                && target.searchable(!use_live_candidate_positions)
                && !matches!(candidate, FightActorRef::Building(id)
                    if self.constructions.unsearchable.contains(&id))
                && !(matches!(candidate, FightActorRef::Building(_))
                    && !self.is_construction(candidate)
                    && !self.tower_attackable(source.skill, candidate))
                && targets.accepts(target.domain)
        };

        // Direct quadtree square search visits every overlapping node in exact
        // DFS order with no duplicates when searching live or when no unit has
        // changed team since tick start.
        let direct_query = if let Some(widening_m) = widening
            && (use_live_candidate_positions
                || self.team_change_epoch == self.prepared_team_change_epoch)
        {
            let (x_q32, z_q32) = if use_live_candidate_positions {
                (source.x_q32, source.z_q32)
            } else {
                (source.query_x_q32, source.query_z_q32)
            };
            Some((
                source.team,
                source.attack_range,
                x_q32,
                z_q32,
                widening_m * 1000,
            ))
        } else {
            None
        };

        if let Some((query_team, query_range, x_q32, z_q32, widening_space)) = direct_query {
            let radius_q32 = space_to_q32(
                query_range
                    .max(SEARCH_MIN_RADIUS)
                    .saturating_add(widening_space),
            );
            let size_q32 = radius_q32.saturating_mul(2);
            let trees = if use_live_candidate_positions {
                &self.target_quadtrees
            } else {
                &self.prepared_target_quadtrees
            };
            for (&team, tree) in trees {
                if team == query_team || (!use_live_candidate_positions && team == source.team) {
                    continue;
                }
                tree.query_square_visit(x_q32, z_q32, size_q32, &mut |candidate| {
                    let view = if !use_live_candidate_positions
                        && let FightActorRef::Unit(id) = candidate
                        && let Ok(index) = usize::try_from(id)
                        && let Some(&unit) = scratch.presearch_units.get(index)
                    {
                        unit
                    } else {
                        self.fight_actor(candidate)
                    };
                    let Some(mut target) = view else {
                        return;
                    };
                    if !use_live_candidate_positions {
                        target.domain = target.query_domain;
                    }
                    if (use_live_candidate_positions && target.team == source.team)
                        || !admits(candidate, target)
                    {
                        return;
                    }
                    accept(
                        candidate,
                        target,
                        &mut nearest,
                        &mut scoring,
                        &mut scratch.priority_candidates,
                    );
                });
            }
        } else {
            let live_order;
            let target_search_order = if widening.is_none() {
                self.opponent_actor_order(source.targets)
            } else if use_live_candidate_positions {
                live_order = self.target_search_order();
                &live_order
            } else {
                target_search_order
            };
            let has_nearby = if let Some(widening_m) = widening {
                self.fill_search_candidates_for(
                    source,
                    !use_live_candidate_positions,
                    widening_m * 1000,
                    &mut scratch.nearby,
                );
                true
            } else {
                false
            };

            for (&team, candidates) in target_search_order {
                if team == source.team && !use_live_candidate_positions {
                    continue;
                }
                for &candidate in candidates {
                    let view = if !use_live_candidate_positions
                        && let FightActorRef::Unit(id) = candidate
                        && let Ok(index) = usize::try_from(id)
                        && let Some(&unit) = scratch.presearch_units.get(index)
                    {
                        unit
                    } else {
                        self.fight_actor(candidate)
                    };
                    let Some(mut target) = view else {
                        continue;
                    };
                    if !use_live_candidate_positions {
                        target.domain = target.query_domain;
                    }
                    // A unit converted since tick open left the tree its
                    // prepared candidates came from; prepared searches still score it.
                    let turned_since = !use_live_candidate_positions && target.team != team;
                    if !turned_since && has_nearby && !scratch.nearby.contains(candidate) {
                        continue;
                    }
                    if use_live_candidate_positions && target.team == source.team {
                        continue;
                    }
                    if !admits(candidate, target) {
                        continue;
                    }
                    accept(
                        candidate,
                        target,
                        &mut nearest,
                        &mut scoring,
                        &mut scratch.priority_candidates,
                    );
                }
            }
        }

        if highest_life {
            for &(candidate, target, in_range) in &scratch.priority_candidates {
                if max_in_range_life.is_none_or(|best| in_range && target.life == best) {
                    score_one(candidate, target, &mut nearest, &mut scoring);
                }
            }
        }

        (nearest.map(|(candidate, _)| candidate), scoring)
    }

    /// Updates unit-level target search before individual skills: while the
    /// main skill is attacking or the lock is alive before the search timer
    /// expires, counts down and retains the lock; otherwise searches from the
    /// unit's current root transform (full 360°), falling back to any live
    /// enemy, and resets the cooldown to 10 ticks.
    pub(in crate::fight) fn update_mech_search(
        &mut self,
        actor_id: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        let skill = &self.actors[&actor_id].skills.main;
        let Some(group) = skill.group.as_ref() else {
            return Ok(());
        };
        let Some(time) = group.mech_search_time else {
            return Ok(());
        };
        let attacking = skill.phase() == FightSkillPhase::Attack;
        let lock_alive = group
            .mech_lock
            .is_some_and(|lock| self.fight_actor_is_alive(lock));
        let found = if attacking || (lock_alive && time >= 1) {
            None
        } else {
            let mut scratch = std::mem::take(&mut self.search_scratch);
            let (selected, updated_nearest) = {
                let source = self
                    .mech_attacker(actor_id)
                    .ok_or_else(|| Error::new("mech search source is absent"))?;
                let (selected, updated_nearest) =
                    self.select_mech_target(&source, target_search_order, true, &mut scratch);
                let selected = match selected {
                    Some(found) => Some(found),
                    None => self.select_alive_target_from(
                        &source,
                        SkillRef::main(FightActorRef::Unit(actor_id)),
                        None,
                        false,
                    ),
                };
                (selected, updated_nearest)
            };
            self.search_scratch = scratch;
            if let NearestUpdate::Set(nearest) = updated_nearest {
                self.skill_mut(SkillRef::main(FightActorRef::Unit(actor_id)))
                    .nearest_actor = nearest;
            }
            Some(selected)
        };
        let group = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .main
            .group
            .as_mut()
            .expect("checked above");
        match found {
            None => group.mech_search_time = Some(time - 1),
            Some(found) => {
                group.mech_lock = found;
                group.mech_search_time = Some(10);
            }
        }
        Ok(())
    }

    /// Fallback alive-target search used when a skill's normal lock search
    /// finds no attackable target, leaving the skill idle. Considers all living
    /// opponents across both domains at their current positions so ground-only
    /// units still advance toward remaining air units.
    fn searches_for_owner(&self, skill_ref: SkillRef, slot: Option<usize>) -> bool {
        match skill_ref.slot {
            SkillSlot::Main => slot.is_none_or(|slot| self.skill(skill_ref).joined(slot).is_none()),
            SkillSlot::Extra(index) => {
                self.skills(skill_ref.owner).permanent_preemptive_extra() == Some(index)
            }
        }
    }

    pub(in crate::fight) fn select_alive_target(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> Result<Option<FightActorRef>> {
        if !self.searches_for_owner(skill_ref, slot) {
            return Ok(None);
        }
        let source = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("target selector source is absent"))?;
        Ok(self.select_alive_target_from(&source, skill_ref, slot, true))
    }

    fn select_alive_target_from(
        &self,
        source: &super::attacker::Attacker<'_>,
        skill_ref: SkillRef,
        slot: Option<usize>,
        separate_blocks: bool,
    ) -> Option<FightActorRef> {
        let (rotation_q32, attack_range, rotation_window_q32) = match (skill_ref.owner, slot) {
            (FightActorRef::Unit(actor_id), Some(slot)) if slot > 0 => {
                let actor = &self.actors[&actor_id];
                let (rotation, window) =
                    actor.default_search_frame(source.attack, slot).unwrap_or((
                        actor.slot_main_rotation_q32(source.attack, self.skill(skill_ref), slot),
                        None,
                    ));
                (
                    rotation,
                    self.slot_attack_range(skill_ref, Some(slot)),
                    window,
                )
            }
            _ => (
                source.query_rotation_q32,
                source.attack_range,
                source.rotation_window_q32,
            ),
        };
        let scorer = TargetScorer::new(
            source.query_x_q32,
            source.query_z_q32,
            source.radius,
            rotation_q32,
            source.min_range,
            attack_range,
            rotation_window_q32,
        );
        let select = |blocking: bool| {
            let mut scoring = Scoring::default();
            for (&team, candidates) in &self.opponent_actors {
                if team == source.team {
                    continue;
                }
                for &candidate in candidates {
                    let Some(target) = self.fight_actor(candidate) else {
                        continue;
                    };
                    let blocks = matches!(candidate, FightActorRef::Building(id)
                        if self.rvo.passable_constructions.contains(&id));
                    if target.team != team
                        || !target.alive
                        || (separate_blocks && blocks != blocking)
                        || (matches!(candidate, FightActorRef::Building(_))
                            && !self.is_construction(candidate)
                            && !self.tower_attackable(skill_ref, candidate))
                    {
                        continue;
                    }
                    scoring.consider_target(&scorer, candidate, target, true);
                }
            }
            scoring.chosen(|next| self.slot_target_in_attack_range(skill_ref, slot, next))
        };
        select(false).or_else(|| separate_blocks.then(|| select(true)).flatten())
    }
}

impl Simulation {
    /// Releases `found` from any fusillade sibling currently holding it before
    /// the core adopts it as its own lock.
    pub(in crate::fight) fn take_from_siblings(
        &mut self,
        skill_ref: SkillRef,
        found: Option<FightActorRef>,
    ) {
        let skill = self.skill_mut(skill_ref);
        if !skill.fusillade() {
            return;
        }
        let Some(found) = found else {
            return;
        };
        let group = skill.group.as_mut().expect("a fusillade is a group");
        for sibling in &mut group.siblings {
            if sibling.lock_target == Some(found) {
                sibling.attack_target_left = if sibling.active_shield_target().is_some() {
                    None
                } else {
                    sibling.attack_target()
                };
                sibling.lock_target = None;
                group.mech_lock = None;
            }
        }
    }

    fn search_group_slot_normal(
        &mut self,
        actor_id: u64,
        skill_ref: SkillRef,
        slot: usize,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        prepared: bool,
    ) -> Result<Option<FightActorRef>> {
        let mut scratch = std::mem::take(&mut self.search_scratch);
        let (found, updated_nearest) = {
            let source = &self.actors[&actor_id];
            let skill = self.skill(skill_ref);
            let attack = self.skill_rules(skill_ref);
            let mut attacker = self
                .skill_attacker(skill_ref)
                .ok_or_else(|| Error::new("a grouped skill's owner is absent"))?;
            let (rotation, window) = source
                .default_search_frame(attack, slot)
                .unwrap_or((source.slot_main_rotation_q32(attack, skill, slot), None));
            attacker.query_rotation_q32 = rotation;
            attacker.rotation_window_q32 = window;
            attacker.attack_range = self.slot_attack_range(skill_ref, Some(slot));
            self.perform_normal_skill_search(&attacker, target_search_order, prepared, &mut scratch)
        };
        self.search_scratch = scratch;
        if let NearestUpdate::Set(nearest) = updated_nearest {
            self.skill_mut(skill_ref).nearest_actor = nearest;
        }
        Ok(found)
    }

    /// Grouped target search: excludes other slots' locks first; if sharing is
    /// permitted (or this is a fusillade core) and no distinct target is in
    /// reach, falls back to targets currently held by sibling slots.
    #[allow(
        clippy::too_many_lines,
        reason = "prepared, live, and shared-target grouped search branches share one scorer"
    )]
    pub(in crate::fight) fn select_group_lock_replacement(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<Option<FightActorRef>> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .expect("only a unit's skill is grouped");
        let standalone = self.skill(skill_ref).standalone();
        let slot_prepared =
            standalone && slot != 0 && self.skill(skill_ref).group_skill(slot).search_prepared;
        // Standalone weapons search independently without sibling exclusion.
        if standalone {
            if slot == 0 {
                return self.select_lock_replacement(skill_ref, target_search_order);
            }
            return self.search_group_slot_normal(
                actor_id,
                skill_ref,
                slot,
                target_search_order,
                slot_prepared,
            );
        }
        let held = self
            .skill(skill_ref)
            .slot_locks()
            .into_iter()
            .enumerate()
            .filter_map(|(index, target)| (index != slot).then_some(target).flatten())
            .collect::<Vec<_>>();
        if held.is_empty() {
            if slot == 0 {
                return self.select_lock_replacement(skill_ref, target_search_order);
            }
            return self.search_group_slot_normal(
                actor_id,
                skill_ref,
                slot,
                target_search_order,
                false,
            );
        }
        let source = &self.actors[&actor_id];
        let skill = self.skill(skill_ref);
        let attack = self.skill_rules(skill_ref);
        let attacker = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("a grouped skill's owner is absent"))?;
        let targets = attacker.targets;
        let score_offset = attacker.score_offset;
        let highest_life = attacker.target_priority
            == Some(mechcore_modpack::pack_rules::TargetPriority::HighestLife);
        let min_range = attacker.min_range;
        let slot_range = self.slot_attack_range(skill_ref, Some(slot));
        let mut shared_candidates = BTreeMap::<u32, Vec<FightActorRef>>::new();
        for &target in &held {
            if let Some(view) = self.fight_actor(target) {
                shared_candidates.entry(view.team).or_default().push(target);
            }
        }
        let (rotation, window) = source
            .default_search_frame(attack, slot)
            .unwrap_or((source.slot_main_rotation_q32(attack, skill, slot), None));
        let scorer = TargetScorer::new(
            source.target_query_x_q32,
            source.target_query_z_q32,
            source.rules.collision_radius(),
            rotation,
            min_range,
            slot_range,
            window,
        )
        .with_score_offset(score_offset);
        let min_range_q32 = space_to_q32(min_range);
        let max_range_q32 = space_to_q32(slot_range);
        let select = |shared: bool| {
            let candidates = if shared {
                &shared_candidates
            } else {
                self.opponent_actor_order(targets)
            };
            let mut scoring = Scoring::default();
            let mut collected = Vec::new();
            let mut max_in_range_life: Option<i64> = None;
            for (&team, candidates) in candidates {
                if team == source.placement.team {
                    continue;
                }
                for &candidate in candidates {
                    let Some(target) = self.fight_actor(candidate) else {
                        continue;
                    };
                    if (held.contains(&candidate) != shared)
                        || target.team != team
                        || !target.alive
                        || !target.targetable
                        || !target.searchable(false)
                        || matches!(candidate, FightActorRef::Building(id)
                            if self.constructions.unsearchable.contains(&id))
                        || !targets.accepts(target.domain)
                    {
                        continue;
                    }
                    if highest_life {
                        let distance = target_edge_distance_q32(
                            source.target_query_x_q32,
                            source.target_query_z_q32,
                            source.rules.collision_radius(),
                            target.x_q32,
                            target.z_q32,
                            target.radius,
                        );
                        let in_range = self.reaches_hidden(skill_ref.owner, target.visibility)
                            && distance >= min_range_q32
                            && distance <= max_range_q32;
                        if in_range {
                            max_in_range_life = Some(
                                max_in_range_life.map_or(target.life, |best| best.max(target.life)),
                            );
                        }
                        collected.push((candidate, target, in_range));
                    } else {
                        scoring.consider_target(&scorer, candidate, target, true);
                    }
                }
            }
            if highest_life {
                for (candidate, target, in_range) in collected {
                    if max_in_range_life.is_none_or(|best| in_range && target.life == best) {
                        scoring.consider_target(&scorer, candidate, target, true);
                    }
                }
            }
            scoring.chosen(|next| self.slot_actor_in_attack_range(skill_ref, Some(slot), next))
        };
        let fusillade_core = slot == 0 && skill.fusillade();
        let selected = select(false);
        if (attack.weapons.allow_same_target == Some(true) || fusillade_core)
            && selected.is_none_or(|target| {
                !self.slot_actor_in_attack_range(skill_ref, Some(slot), target)
            })
        {
            return Ok(select(true).or(selected));
        }
        Ok(selected)
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[cfg(feature = "parallel")]
    fn unit_placement(
        team: u32,
        type_name: &str,
        formation_index: i32,
    ) -> crate::layout::Placement {
        crate::layout::Placement {
            team,
            unit_id: 0,
            formation_id: 0,
            formation_index,
            type_name: type_name.to_owned(),
            world_x: 0,
            world_z: 0,
            record_origin: None,
            rotation: if team == 0 { 0 } else { 180_000 },
            rotated: false,
            travelling: false,
            level: 1,
            exp: 0,
            experience_rate: crate::data::ExperienceRate::default(),
            unit_experience_rate: crate::data::ExperienceRate::default(),
            corrections: Vec::new(),
        }
    }

    #[cfg(feature = "parallel")]
    fn set_pos(actor: &mut Actor, x: i64, z: i64) {
        let (x_q32, z_q32) = (space_to_q32(x), space_to_q32(z));
        actor.x_q32 = x_q32;
        actor.z_q32 = z_q32;
        actor.target_query_x_q32 = x_q32;
        actor.target_query_z_q32 = z_q32;
        actor.x = q32_to_space_rounded(x_q32);
        actor.z = q32_to_space_rounded(z_q32);
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn standalone_searches_use_their_own_rotation_and_window() {
        let catalog = crate::test_support::sandbox_catalog();
        let layout = CompiledLayout::of_units_on(
            1,
            catalog.document.default_map_id(),
            vec![
                unit_placement(0, "sniper", 0),
                unit_placement(1, "sniper", 0),
                unit_placement(1, "sniper", 1),
            ],
        );
        let mut sim = Simulation::new_unprepared_with_catalog(&layout, catalog, 7).unwrap();
        for (id, x, z) in [(1, 0, 0), (2, 0, 50_000), (3, 40_000, 40_000)] {
            set_pos(sim.actors.get_mut(&id).unwrap(), x, z);
        }
        sim.refresh_target_query_snapshot();
        sim.prepared_target_quadtrees
            .clone_from(&sim.target_quadtrees);
        let order = sim.target_search_order();
        let mut scratch = SearchScratch::default();
        let mut source = sim.attacker(FightActorRef::Unit(1)).unwrap();
        source.query_rotation_q32 = 30 * Q32_ONE;
        let (nearest_actor, scoring) =
            sim.score_prepared_main_with_scratch(&source, &order, &mut scratch);
        assert_eq!(scoring.best.unwrap().0, FightActorRef::Unit(2));
        let entry = PreparedSearchResult {
            nearest_actor,
            scoring,
            source: sim.prepared_search_source(1, &source),
        };
        sim.prepared_search_cache.insert(1, entry);
        for (rotation, window) in [(45, None), (30, Some((20 * Q32_ONE, 20 * Q32_ONE)))] {
            let mut slot = sim.attacker(FightActorRef::Unit(1)).unwrap();
            slot.query_rotation_q32 = rotation * Q32_ONE;
            slot.rotation_window_q32 = window;
            let (chosen, _) = sim.perform_normal_skill_search(&slot, &order, true, &mut scratch);
            assert_eq!(chosen, Some(FightActorRef::Unit(3)), "rotation {rotation}");
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn prepared_search_cache_checks_standalone_child_range() {
        let mut draft = crate::test_support::PackDraft::sandbox();
        draft.rules_mut(|rules| {
            let main = rules
                .units
                .get_mut("guardian")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap();
            main.topology.layout = mechcore_modpack::skills::WeaponLayout::Standalone;
            main.topology.indices = vec![0, 1];
            main.topology.per_skill = Some(1);
            main.topology.rotation_speed = Some(90.0);
        });
        let catalog = draft.compile();
        let layout = CompiledLayout::of_units_on(
            1,
            catalog.document.default_map_id(),
            vec![
                unit_placement(0, "guardian", 0),
                unit_placement(1, "sniper", 0),
                unit_placement(1, "sniper", 1),
            ],
        );
        let mut sim = Simulation::new_unprepared_with_catalog(&layout, &catalog, 7).unwrap();
        for (id, x, z) in [(1, 0, 0), (2, 0, 50_000), (3, 0, 60_000)] {
            set_pos(sim.actors.get_mut(&id).unwrap(), x, z);
        }
        sim.refresh_target_query_snapshot();
        sim.prepared_target_quadtrees
            .clone_from(&sim.target_quadtrees);
        let order = sim.target_search_order();
        let mut scratch = SearchScratch::default();

        let cached = {
            let source = sim.attacker(FightActorRef::Unit(1)).unwrap();
            let (nearest_actor, scoring) =
                sim.score_prepared_main_with_scratch(&source, &order, &mut scratch);
            assert_eq!(scoring.best.unwrap().0, FightActorRef::Unit(2));
            PreparedSearchResult {
                nearest_actor,
                scoring,
                source: sim.prepared_search_source(1, &source),
            }
        };
        sim.prepared_search_cache.insert(1, cached);

        let mut child_entry = cached;
        child_entry.source.child_range = 10_000;
        sim.prepared_search_cache.insert(1, child_entry);
        let source = sim.attacker(FightActorRef::Unit(1)).unwrap();
        assert_ne!(
            sim.prepared_search_source(1, &source),
            child_entry.source,
            "child_range must be part of the prepared search cache key"
        );
    }

    #[test]
    fn candidate_stamp_set_isolates_unit_and_building_namespaces() {
        let mut set = CandidateStampSet::default();
        set.clear();
        set.insert(FightActorRef::Unit(7));
        assert!(set.contains(FightActorRef::Unit(7)));
        assert!(!set.contains(FightActorRef::Building(7)));

        set.insert(FightActorRef::Building(7));
        assert!(set.contains(FightActorRef::Unit(7)));
        assert!(set.contains(FightActorRef::Building(7)));

        set.clear();
        assert!(!set.contains(FightActorRef::Unit(7)));
        assert!(!set.contains(FightActorRef::Building(7)));
    }

    #[test]
    fn candidate_stamp_set_handles_epoch_wrap_and_overflow_ids() {
        let mut set = CandidateStampSet {
            epoch: u32::MAX - 1,
            ..Default::default()
        };
        set.clear();
        assert_eq!(set.epoch, u32::MAX);
        let big_unit = FightActorRef::Unit(DENSE_STAMP_LIMIT as u64 + 42);
        let big_building = FightActorRef::Building(DENSE_STAMP_LIMIT as u64 + 42);
        set.insert(FightActorRef::Unit(3));
        set.insert(big_unit);
        assert!(set.contains(FightActorRef::Unit(3)));
        assert!(set.contains(big_unit));
        assert!(!set.contains(big_building));

        // Wrap around u32::MAX -> 1 clears both dense stamps and overflow.
        set.clear();
        assert_eq!(set.epoch, 1);
        assert!(!set.contains(FightActorRef::Unit(3)));
        assert!(!set.contains(big_unit));
    }

    #[test]
    fn overlaps_and_query_rect_visit_match_i128_reference() {
        let overlaps_i128 = |one: TargetActorRect, other: TargetActorRect| {
            let axis = |min: i64, max: i64, other_min: i64, other_max: i64| {
                let twice_delta = (i128::from(min) + i128::from(max)
                    - i128::from(other_min)
                    - i128::from(other_max))
                .abs();
                twice_delta
                    < i128::from(max) - i128::from(min) + i128::from(other_max)
                        - i128::from(other_min)
            };
            axis(one.min_x, one.max_x, other.min_x, other.max_x)
                && axis(one.min_z, one.max_z, other.min_z, other.max_z)
        };
        let coords = [-10_i64, -1, 0, 1, 10];
        for &a0 in &coords {
            for &a1 in &coords {
                if a0 > a1 {
                    continue;
                }
                for &b0 in &coords {
                    for &b1 in &coords {
                        if b0 > b1 {
                            continue;
                        }
                        let r1 = TargetActorRect {
                            min_x: a0,
                            min_z: a0,
                            max_x: a1,
                            max_z: a1,
                        };
                        let r2 = TargetActorRect {
                            min_x: b0,
                            min_z: b0,
                            max_x: b1,
                            max_z: b1,
                        };
                        assert_eq!(overlaps(r1, r2), overlaps_i128(r1, r2));
                    }
                }
            }
        }

        let mut tree = TargetActorQuadtree::new();
        for i in 0_i64..40 {
            let x = ((i % 8) - 4) * 20 * Q32_ONE;
            let z = ((i / 8) - 2) * 20 * Q32_ONE;
            tree.position_changed(
                FightActorRef::Unit(u64::try_from(i + 1).unwrap()),
                x,
                z,
                2_000,
            );
        }
        for &(cx, cz, size) in &[
            (0_i64, 0_i64, 200 * Q32_ONE),
            (0, 0, 1000 * Q32_ONE),
            (-30 * Q32_ONE, 15 * Q32_ONE, 40 * Q32_ONE),
            (500 * Q32_ONE, 500 * Q32_ONE, 10 * Q32_ONE),
        ] {
            let mut fast = Vec::new();
            tree.query_square_visit(cx, cz, size, &mut |e| fast.push(e));
            let mut reference = Vec::new();
            let overlaps_ref = |rect: TargetActorRect| {
                let axis = |min: i64, max: i64, center: i64| {
                    let twice_delta =
                        (i128::from(min) + i128::from(max) - 2 * i128::from(center)).abs();
                    twice_delta < i128::from(max) - i128::from(min) + i128::from(size)
                };
                axis(rect.min_x, rect.max_x, cx) && axis(rect.min_z, rect.max_z, cz)
            };
            if !tree
                .root
                .query_visit(&overlaps_ref, &mut |e| reference.push(e))
            {
                reference.extend(tree.root.elements.iter().copied());
            }
            assert_eq!(fast, reference);
        }
    }
}
