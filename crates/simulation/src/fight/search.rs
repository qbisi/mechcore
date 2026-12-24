use super::attacker::ScoreOffsets;
use super::skill::SkillState;
use super::*;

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

/// A `FightQuadtree`: a side's units for the target trees, or a terrain
/// controller's items, each with the range it was put in by and its cached
/// node path for O(depth) updates/removals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) struct FightQuadtree<E: Ord> {
    pub(in crate::fight) root: FightQuadtreeNode<E>,
    pub(in crate::fight) ranges: BTreeMap<E, QuadtreeEntry>,
    /// `MaxDepth`: a node this deep never splits.
    max_depth: u8,
}

/// The trees units are found in.
pub(in crate::fight) type TargetActorQuadtree = FightQuadtree<FightActorRef>;

/// `RectRange.Overlaps` of two rects: on each axis, twice the distance
/// between their centres is less than the sum of their widths, which for
/// well-formed rects (`min <= max`) is equivalent to strict interval overlap.
#[inline]
fn overlaps(one: TargetActorRect, other: TargetActorRect) -> bool {
    one.min_x < other.max_x
        && other.min_x < one.max_x
        && one.min_z < other.max_z
        && other.min_z < one.max_z
}

impl TargetActorRect {
    /// The battlefield, which every fight quadtree's root covers.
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
            // FightQuadtreeNode.Distribute scans the old list backwards.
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

    /// `FightQuadtreeNode.Query`: a node the range overlaps answers its
    /// elements, then each child's, children in order.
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
    /// A side's units' tree: `MaxDepth` 6.
    pub(in crate::fight) fn new() -> Self {
        Self::with_max_depth(TARGET_QUADTREE_MAX_DEPTH)
    }

    /// An empty tree over the battlefield, splitting no node `max_depth`
    /// deep.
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

    /// `FightQuadtree.Insert` of an element by its bounds: into the deepest
    /// node holding them, the root when they leave the battlefield.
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

    /// Takes an element out, keeping the order of the rest.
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

        // Root-external actors retain their root-list ordinal because the
        // native callback has no parent from which to retry insertion.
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

    /// `FightQuadtree.Query` for a square of full width `size` around a
    /// point, all Q32.32: the root's elements always, then every element of
    /// each node whose rect overlaps the square, strictly on both axes, with
    /// no test of the elements themselves; a node's before its children's,
    /// the children in order.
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

    /// `FightQuadtree.Query` for a rect: the root's elements always, then,
    /// as [`TargetActorQuadtree::query_square`] walks them, every element of
    /// each node whose rect overlaps it strictly on both axes.
    pub(in crate::fight) fn query_rect(&self, range: TargetActorRect) -> Vec<E> {
        self.query(|rect| overlaps(rect, range))
    }

    /// `FightQuadtree.Query(IFightRange)`: the range supplies its node
    /// overlap test, and the root's own elements are always included.
    pub(in crate::fight) fn query(&self, overlaps: impl Fn(TargetActorRect) -> bool) -> Vec<E> {
        let mut found = Vec::new();
        if !self.root.query(&overlaps, &mut found) {
            found.extend(self.root.elements.iter().copied());
        }
        found
    }

    /// `FightQuadtree.Query` for a circle (`RangeItemController.GetItems`):
    /// the root's elements always, then every element of each node the
    /// circle overlaps, a node's before its children's, the children in
    /// order. A circle overlaps a rect (`FightRange.Overlaps`) when the point
    /// of the rect nearest its centre, each coordinate clamped, lies strictly
    /// within its radius, the squares `FPoint` products.
    pub(in crate::fight) fn query_circle(&self, x_q32: i64, z_q32: i64, radius_q32: i64) -> Vec<E> {
        let overlaps = |rect: TargetActorRect| {
            let dx = x_q32.min(rect.max_x).max(rect.min_x) - x_q32;
            let dz = z_q32.min(rect.max_z).max(rect.min_z) - z_q32;
            q32_mul(dz, dz).saturating_add(q32_mul(dx, dx)) < q32_mul(radius_q32, radius_q32)
        };
        let mut found = Vec::new();
        if !self.root.query(&overlaps, &mut found) {
            found.extend(self.root.elements.iter().copied());
        }
        found
    }

    /// `FightQuadtree.IsInteractableRange`: whether a node holding elements
    /// overlaps the rect, strictly on both axes (`RectRange.Overlaps`).
    pub(in crate::fight) fn is_interactable(&self, range: TargetActorRect) -> bool {
        fn walk<E>(node: &FightQuadtreeNode<E>, range: TargetActorRect) -> bool {
            (!node.elements.is_empty() && overlaps(node.rect, range))
                || node
                    .children
                    .iter()
                    .flat_map(|children| children.iter())
                    .any(|child| walk(child, range))
        }
        walk(&self.root, range)
    }

    /// `FightQuadtree.GetInteractableNodes` against another tree: every node
    /// holding elements whose rect the other tree is interactable with
    /// (`IsInteractableRange`), a node before its children, the children in
    /// order, each child visited whether its parent was taken or not.
    pub(in crate::fight) fn interactable_nodes<F: Copy + Ord>(
        &self,
        target: &FightQuadtree<F>,
    ) -> Vec<&FightQuadtreeNode<E>> {
        fn walk<'a, E, F: Copy + Ord>(
            node: &'a FightQuadtreeNode<E>,
            target: &FightQuadtree<F>,
            found: &mut Vec<&'a FightQuadtreeNode<E>>,
        ) {
            if !node.elements.is_empty() && target.is_interactable(node.rect) {
                found.push(node);
            }
            for child in node.children.iter().flat_map(|children| children.iter()) {
                walk(child, target, found);
            }
        }
        let mut found = Vec::new();
        walk(&self.root, target, &mut found);
        found
    }

    pub(in crate::fight) fn query_order(&self) -> Vec<E> {
        let mut output = Vec::with_capacity(self.ranges.len());
        self.root.append_query_order(&mut output);
        output
    }

    /// `FightQuadtree.GetInteractableNodes()` without a target tree.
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

/// The trees a unit looks for a target in.
///
/// A building nobody searches for is left out of them rather than scored and
/// rejected: a Defensive Wall answers `IsEnableSearchTarget` with false, and
/// the game's Crawlers lock onto the unit behind one at tick one.
/// Each side's `FightTeam.mechQuadtree`: its units alone, in the order the
/// target trees take them.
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

pub(in crate::fight) fn initialize_target_quadtrees(
    actors: &ActorMap,
    buildings: &[BuildingState],
    prepared: &[FightActorRef],
) -> BTreeMap<u32, TargetActorQuadtree> {
    let mut trees = BTreeMap::<u32, TargetActorQuadtree>::new();
    // FightPrepareState.Enter calls GroupManager.OnFightStart, including
    // FightTeam.PrepareActors, before CreateQuadtree. Fixed towers retain
    // their loader order; the other actors have the prepared comparer order,
    // which differs from recording identities when z is nearly equal.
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

/// `ScoreRatingTargetSelector.invisibleActorDistanceScoreOffset`, negated,
/// millimetres: a candidate that is not visible is scored as if it stood 40
/// metres further off, by `DistanceScoreCalculator.Calculate`. It is offered
/// all the same: a Rhino searching while the Sandworm it locked is burrowed
/// keeps it.
pub(in crate::fight) const INVISIBLE_DISTANCE_SCORE_OFFSET: i64 = 40_000;

/// What a selector's `IDistanceCalculator` measures from a source to a
/// candidate: centre to centre, less both radii, never below zero.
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

/// Source data shared by all candidates of a `ScoreRatingTargetSelector` search.
pub(in crate::fight) struct TargetScorer {
    x: i64,
    z: i64,
    radius: i64,
    rotation: i64,
    min_range: i64,
    max_range: i64,
    window: Option<(i64, i64)>,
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
        }
    }

    /// The nearest-actor query needs the edge distance even when this
    /// candidate cannot improve either score retained by `CheckResultTarget`.
    pub(in crate::fight) fn score(
        &self,
        x: i64,
        z: i64,
        radius: i64,
        offset: i64,
        cutoff: Option<i64>,
    ) -> (i64, Option<i64>) {
        // The angular weight is below one, so even a full angle limit
        // added to the base is a conservative cap on the multiplier.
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
        // With a normalized rotation the smallest possible angle is -43
        // raw (ClampRotation's tolerance). Ignoring the window penalty
        // gives a lower bound. Only use it where the largest possible
        // multiplier cannot wrap the fixed-point product.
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

/// The window `CalculateScore` is handed for a source whose window is its
/// rotation widened by `half_width_q32` either side, if it checks it: it
/// checks a window only when it starts above `Angle0` and ends below
/// `Angle360`.
fn rotation_window(rotation_q32: i64, left_q32: i64, right_q32: i64) -> Option<(i64, i64)> {
    let less = fpoint_less_than;
    let full_rotation = 360_i64 << 32;
    let min_q32 = clamp_rotation(rotation_q32.saturating_sub(left_q32));
    let max_q32 = clamp_rotation(rotation_q32.saturating_add(right_q32));
    (less(0, min_q32) && less(max_q32, full_rotation)).then_some((min_q32, max_q32))
}

/// `ScoreRatingTargetSelector.Selector.CalculateRotationData` only widens
/// an arc by the attack angle when its original endpoints differ from
/// `Angle0` and `Angle360`. Otherwise the scorer ignores the window.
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

/// `FightUtility.ClampRotation`: one turn added below `Angle0`, one taken off
/// from `Angle360`, with `FPoint`'s tolerant comparisons.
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

/// `FightUtility.IsInRangeRotation`: whether a rotation lies between two
/// others, clockwise from the first, the window wrapping through 0 when the
/// first is not below the second; every comparison is `FPoint`'s tolerant one.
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
    // `DistanceScoreCalculator.Calculate`: the offset counted off.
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
    // One penalty for a candidate out of range, or in range but outside the
    // rotation window.
    if distance_q32 > max_range_q32 || outside_rotation_window {
        score_q32 = score_q32.saturating_add(TARGET_SCORE_OUT_OF_RANGE_PENALTY_Q32);
    }
    Some(score_q32.saturating_add(distance_q32))
}

/// A skill's search looks at least this far around its searcher, in space
/// units, whatever its reach: the 400 of `max(range, 400)`. Recorded in
/// replay 134266831 round 3: a Crawler's first search scores the 13
/// candidates, 11 units and 2 towers, that a square 800 m wide around it
/// holds, and not the enemy straight ahead 538 m off.
const SEARCH_MIN_RADIUS: i64 = 400_000;

/// What `ScoreRatingTargetSelector.Selector.CheckResultTarget` keeps of the
/// candidates it scores: the lowest score, and the lowest-scored visible one
/// other than it (`nextTarget`), which a lower score that is visible hands
/// its place to.
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::fight) struct Scoring {
    best: Option<(FightActorRef, i64, bool)>,
    next: Option<(FightActorRef, i64)>,
}

impl Scoring {
    /// Offer one candidate to the selector and return its distance for
    /// the independent nearest-actor query.
    pub(in crate::fight) fn consider_target(
        &mut self,
        scorer: &TargetScorer,
        candidate: FightActorRef,
        target: FightActorView,
        offsets: ScoreOffsets,
        live: bool,
    ) -> i64 {
        let (x, z, visible) = if live {
            (target.x_q32, target.z_q32, target.visible)
        } else {
            (target.query_x_q32, target.query_z_q32, target.query_visible)
        };
        let (distance, score) = scorer.score(
            x,
            z,
            target.radius,
            offsets.for_candidate(target.domain, visible),
            self.cutoff(visible),
        );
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

    /// `ScoreRatingTargetSelector.Select` and `TrySelect`: the lowest score,
    /// unless it is not visible and the visible one after it is in the
    /// attacker's range (`IsActorInAttackRange`). A Marksman whose Sandworm
    /// burrows takes a visible unit as soon as one is in its reach, and the
    /// burrowed one while none is.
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
/// selector so future parallel prepared searches can own one per worker.
#[derive(Default)]
pub(in crate::fight) struct SearchScratch {
    nearby: CandidateStampSet,
    admitted: Vec<(FightActorRef, FightActorView)>,
    /// Indexed by unit ID during deployment presearch only. Buildings and
    /// sparse IDs beyond the initial units still use the regular lookup.
    pub(in crate::fight) presearch_units: Vec<Option<FightActorView>>,
}

/// Standalone weapons share the owner's main skill reference. Each
/// scores from its own facing, arc and range delta, and a unit whose
/// selector turned to life priority reads live coordinates and life
/// during the actor loop rather than the tick-start snapshot.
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

impl NearestUpdate {
    fn or(self, fallback: Self) -> Self {
        match self {
            Self::Set(_) => self,
            Self::Unchanged => fallback,
        }
    }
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

    /// Spare workers can score eligible main skills from the tick snapshot.
    /// A team, life-priority, or weapon frame change falls back to the serial scorer.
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
                    || actor.travelling
                    || actor.life_priority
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
                if !needs_search || self.is_side_arm(SkillRef::main(FightActorRef::Unit(id))) {
                    return None;
                }
                Some(id)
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
                if !source.searches || source.life_priority {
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

    /// `MainSkillSearchTargetController.PrepareSearch` reads the skill's
    /// ranges, attacked domains and scoring offsets after the previous
    /// tick's modules. A technology disabled by Electromagnetic Impact
    /// during this tick affects the next tick's searches.
    pub(in crate::fight) fn refresh_target_query_snapshot(&mut self) {
        self.prepared_search_cache.clear();
        self.buildings_query_alive = super::standing_buildings(&self.buildings);
        self.snapshot_search_ranges(true);
    }

    /// Read the selectors before any actor updates and then install their
    /// snapshots in the same order. Deployment needs just the ranges.
    pub(in crate::fight) fn snapshot_search_ranges(&mut self, prepare_searches: bool) {
        let mut queued = Vec::with_capacity(if prepare_searches {
            self.actors.len()
        } else {
            0
        });
        let mut ranges = Vec::with_capacity(self.actors.len());
        for (&id, actor) in &self.actors {
            // `MainSkillSearchTargetController.PrepareSearch` prepares no
            // skill a `SkillGroup` holds: a Wraith's or a Raiden's search is
            // a `Select` whenever it searches. A unit with one grouped skill,
            // the Vortex, and a batch of standalone weapons have none.
            let main = &actor.skills.main;
            // Only ScoreRatingTargetSelector queues work. FightingState.Update
            // first calls PreCalculate after its modules have run.
            let eligible = self.step_now > 0
                && actor.alive()
                && !actor.travelling
                && !actor.life_priority
                && (main.group_size() <= 1 || main.standalone());

            // Idle and attack PreCalculate read the lock's life at this
            // instant, before any timer or module can change it. The same
            // value becomes query_alive in the write pass below.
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
                        | SkillState::Locked => false,
                    };
                queued.push(prepared);
            }
            ranges.push((
                (self.main_attack_range(id), self.main_min_range(id)),
                self.skill_targets(SkillRef::main(FightActorRef::Unit(id)))
                    .expect("actor exists"),
                actor.main_score_offsets(),
                slots,
            ));
        }
        let mut queued = queued.into_iter();
        for (actor, (ranges, targets, offsets, slots)) in self.actors.values_mut().zip(ranges) {
            actor.target_query_ranges = ranges;
            actor.target_query_targets = targets;
            actor.target_query_score_offsets = offsets;
            if !prepare_searches {
                continue;
            }
            // Tick-start poses stay fixed while earlier actors move.
            actor.target_query_x_q32 = actor.x_q32;
            actor.target_query_z_q32 = actor.z_q32;
            actor.target_query_source_rotation_q32 =
                // A bodyless unit scores from its root, whether or not its
                // weapons turn at a speed of their own: a Wraith's weapons,
                // at 90° a second against its body's 120°, have no transform
                // for `GetMainTransform` to return, and its search reads the
                // root's facing, as a Vortex's does in `m6-formations`.
                if actor.has_body() {
                    actor
                        .skills.main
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

    /// Whether this skill's search is one `FightCoreSystem.PreCalculate`
    /// prepared on the tick's query snapshot. It prepares the skills of the
    /// mechs in the fight as the tick opens, alive and not travelling, and no
    /// construction's: a turret's skill searches with `Select` whenever it
    /// searches, scoring candidates where they stand by then, after every
    /// unit of the sides that update before its own has moved. Every one of
    /// 565 recorded searches of a construction took that path, and the
    /// Anti-Armor Turret of replay 268477093 round 2 locks a Hound that the
    /// tick-start positions put 0.33 metres out of its reach. Only a mech's
    /// main skill is prepared (`MainSkillSearchTargetController.PrepareSearch`),
    /// and only one no `SkillGroup` holds: an extra skill's `PrepareSearch`
    /// does nothing, nor does a Wraith's, and their search is a `Select`. A summon that joins after the preparation is not among the
    /// attackers `TrySelect` answers for, and its first search is a `Select`
    /// too, which finds the summons that joined with it.
    pub(in crate::fight) fn prepared_at_tick_start(&self, skill_ref: SkillRef) -> bool {
        self.skill(skill_ref).search_prepared
    }

    /// `OpponentController.Refresh`: the teams' active actors in list order,
    /// with their shown towers first. Domain-specific lists retain that order.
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

    /// `OpponentController.Remove`: a change of team withdraws the actor
    /// from its old opponents' lists.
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

    /// `OpponentController.Add`: the old side immediately sees the turned
    /// unit as an opponent, appended to the lists for its current domain.
    pub(in crate::fight) fn add_opponent_actor(&mut self, actor: FightActorRef, team: u32) {
        self.opponent_actors.entry(team).or_default().push(actor);
        let domain = self.domain_of(actor);
        let lists = match domain {
            UnitDomain::Ground => &mut self.opponent_ground_actors,
            UnitDomain::Air => &mut self.opponent_air_actors,
        };
        lists.entry(team).or_default().push(actor);
    }

    /// `OpponentController.GetActors(AttackTargetType)`: the lists keep
    /// their domains from the refresh even if a module changes flight later.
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

    /// `RangeTargetCalculator.CalculateRangeActors` of units alone, about a
    /// point: every unit of either side, side by side in the order each
    /// side's objects are searched, that `FightCalculator.IsValidTarget`
    /// passes, alive, of a domain `domains` accepts and not underground
    /// (`ActorVisibility.Stealth`), and whose distance from the point, less
    /// its radius when `target_radius`, is within the range by
    /// `FPoint.op_LessThanOrEqual` (`IsInRange2D`).
    pub(in crate::fight) fn units_in_range(
        &self,
        (x_q32, z_q32): (i64, i64),
        range_q32: i64,
        (domains, target_radius): (crate::rules::AttackTargets, bool),
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Vec<u64> {
        self.actors_in_range(
            (x_q32, z_q32),
            range_q32,
            (domains, target_radius),
            target_search_order,
        )
        .into_iter()
        .filter_map(FightActorRef::unit_id)
        .collect()
    }

    /// The target-quadtree part of `CalculateRangeActorsInternal`. Towers
    /// are actors in that tree even with `includeBuilding` false; that flag
    /// only adds the separate `BuildingSystem` collection of constructions.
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

    /// The selector, restricted to units. A test asks for one; the fight
    /// itself takes whatever stands nearest, buildings included.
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

    /// The candidates a skill's search scores: what the other sides' target
    /// trees answer for a square around the searcher as wide as twice its
    /// reach, and never narrower than 800 metres. A search
    /// `FightCoreSystem.PreCalculate` prepared asks the trees as they stood
    /// when it was prepared, about where the searcher stood then. A unit
    /// that updates before the searcher may have moved to another node by
    /// its turn: the tree prepared for a Crawler of replay 67260372's round
    /// 4 answers a Centurion 417 metres off for its square, and the tree by
    /// the Crawler's turn on tick 42 does not. One performed when it runs
    /// asks them as they stand then, about where the searcher stands.
    fn fill_search_candidates(
        &self,
        owner: FightActorRef,
        prepared: bool,
        widening: i64,
        out: &mut CandidateStampSet,
    ) -> bool {
        let Some(source) = self.attacker(owner) else {
            return false;
        };
        self.fill_search_candidates_for(&source, prepared, widening, out);
        true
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

    /// `MainSkillSearchTargetController`: the other side's candidates around
    /// the owner (`fill_search_candidates`) in the order the target
    /// trees hold them, scored from where the owner stood and
    /// pointed at the tick's start, the lowest score taken. A unit's skill and
    /// a construction's ask the same selector.
    pub(in crate::fight) fn select_normal_target_with_order(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        use_live_candidate_positions: bool,
    ) -> Result<Option<FightActorRef>> {
        // A side arm's `SideArmSearchTargetController` overrides
        // `PerformNormalSkillSearch`.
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
            if skill_ref.slot == SkillSlot::Main {
                (found, nearest)
            } else {
                let (extra_found, extra_nearest) =
                    self.search_extra_skill(&source, target_search_order, found, &mut scratch);
                (extra_found, extra_nearest.or(nearest))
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
                && !source.life_priority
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
        passed_over: Option<FightActorRef>,
        scratch: &mut SearchScratch,
    ) -> (Option<FightActorRef>, Option<FightActorRef>) {
        let (nearest_actor, scoring) = self.score_in_square_with_scratch(
            source,
            target_search_order,
            use_live_candidate_positions,
            widening,
            passed_over,
            scratch,
        );
        (self.resolve_scoring(source, scoring), nearest_actor)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "keep the native candidate filtering, scoring and attacker fallback together"
    )]
    fn score_in_square_with_scratch(
        &self,
        source: &super::attacker::Attacker<'_>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        use_live_candidate_positions: bool,
        widening: Option<i64>,
        passed_over: Option<FightActorRef>,
        scratch: &mut SearchScratch,
    ) -> (Option<FightActorRef>, Scoring) {
        let mut scoring = Scoring::default();
        let (targets, score_offsets) = match source.owner {
            FightActorRef::Unit(id)
                if !use_live_candidate_positions && source.skill.slot == SkillSlot::Main =>
            {
                let actor = &self.actors[&id];
                (actor.target_query_targets, actor.target_query_score_offsets)
            }
            _ => (source.targets, source.score_offsets),
        };
        // The job scores with its prepared ranges, but TrySelect asks the
        // live IAttacker whether a visible replacement is still in range.
        let (attack_range, min_range) = match source.owner {
            FightActorRef::Unit(id) if !use_live_candidate_positions => {
                let (attack_range, min_range) = self.actors[&id].target_query_ranges;
                // A batch child adds its own row to the parent's range.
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
        // `Selector.Calculate`: the first candidate strictly nearer than any
        // before it, under the skill's minimum range or not.
        let mut nearest: Option<(FightActorRef, i64)> = None;
        let life_priority = source.life_priority;
        if life_priority {
            scratch.admitted.clear();
        }

        let scorer = TargetScorer::new(
            source.query_x_q32,
            source.query_z_q32,
            source.radius,
            source.query_rotation_q32,
            min_range,
            attack_range,
            source.rotation_window_q32,
        );
        let score_one = |candidate: FightActorRef,
                         target: FightActorView,
                         nearest: &mut Option<(FightActorRef, i64)>,
                         scoring: &mut Scoring| {
            let distance = scoring.consider_target(
                &scorer,
                candidate,
                target,
                score_offsets,
                use_live_candidate_positions,
            );
            if nearest.is_none_or(|(_, least)| distance < least) {
                *nearest = Some((candidate, distance));
            }
        };

        let admits = |candidate: FightActorRef, target: FightActorView| -> bool {
            let (candidate_alive, candidate_targetable) = if use_live_candidate_positions {
                (target.alive, target.targetable)
            } else {
                (target.query_alive, target.query_targetable)
            };
            // The prepared job scores each unit as the tick opened, on
            // the side it stood on then, a unit a beam has turned since
            // among them. `AttackTargetFilter` passes over a unit in
            // stealth, though not one underground.
            candidate_alive
                && candidate_targetable
                && target.searchable(!use_live_candidate_positions)
                && !matches!(candidate, FightActorRef::Building(id)
                    if self.unsearchable_buildings.contains(&id))
                && !(matches!(candidate, FightActorRef::Building(_))
                    && !self.is_construction(candidate)
                    && !self.tower_attackable(source.skill, candidate))
                && targets.accepts(target.domain)
                && !passed_over.is_some_and(|passed| {
                    candidate == passed
                        || (matches!(candidate, FightActorRef::Building(_))
                            && self.shield_around(candidate).is_none())
                })
        };

        // Direct quadtree square search: `FightQuadtree::query_square_visit`
        // visits every overlapping node in exact `query_order` DFS order with no
        // duplicates. This applies to live search (`PerformSearch`) and also to
        // prepared search whenever no unit has changed team since the tick opened
        // (`team_change_epoch == prepared_team_change_epoch`), avoiding both
        // populating `scratch.nearby` and scanning every opponent on the map.
        let direct_query = if let Some(widening_m) = widening
            && (use_live_candidate_positions
                || self.team_change_epoch == self.prepared_team_change_epoch)
        {
            if source.skill.slot == SkillSlot::Main {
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
                self.attacker(source.owner).map(|owner_source| {
                    let (x_q32, z_q32) = if use_live_candidate_positions {
                        (owner_source.x_q32, owner_source.z_q32)
                    } else {
                        (owner_source.query_x_q32, owner_source.query_z_q32)
                    };
                    (
                        owner_source.team,
                        owner_source.attack_range,
                        x_q32,
                        z_q32,
                        widening_m * 1000,
                    )
                })
            }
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
                    if life_priority {
                        scratch.admitted.push((candidate, target));
                    } else {
                        score_one(candidate, target, &mut nearest, &mut scoring);
                    }
                });
            }
        } else {
            // `PerformSearch` queries the live tree again: movement can change
            // traversal order, which breaks score ties. Only `TrySelect` keeps
            // the order prepared at the tick's start. The unbounded fallback is
            // `GetActors`, not a quadtree query.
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
                if source.skill.slot == SkillSlot::Main {
                    self.fill_search_candidates_for(
                        source,
                        !use_live_candidate_positions,
                        widening_m * 1000,
                        &mut scratch.nearby,
                    );
                    true
                } else {
                    self.fill_search_candidates(
                        source.owner,
                        !use_live_candidate_positions,
                        widening_m * 1000,
                        &mut scratch.nearby,
                    )
                }
            } else {
                false
            };

            for (&team, candidates) in target_search_order {
                // The prepared trees hold each unit on the side it stood on as the
                // tick opened; a search made where everything stands now asks the
                // side it stands on, which a beam may have turned since.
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
                        // The queued job owns TargetData.isFly, not the actor's
                        // flight after this tick's timers and modules ran.
                        target.domain = target.query_domain;
                    }
                    // A unit turned since the tick opened has left the tree the
                    // job's candidates came from; the job still holds it.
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
                    if life_priority {
                        scratch.admitted.push((candidate, target));
                    } else {
                        score_one(candidate, target, &mut nearest, &mut scoring);
                    }
                }
            }
        }

        if life_priority {
            let mut admitted = self.life_priority(source, std::mem::take(&mut scratch.admitted));
            for &(candidate, target) in &admitted {
                score_one(candidate, target, &mut nearest, &mut scoring);
            }
            admitted.clear();
            scratch.admitted = admitted;
        }

        (nearest.map(|(candidate, _)| candidate), scoring)
    }

    /// `LifePriorityTargetSelector.Select` of `CurrentLifeHighestFirst`
    /// before it hands its choice to the `ScoreRatingTargetSelector` it
    /// holds: of the candidates its filters pass, those whose edge stands
    /// beyond the skill's minimum range and within its range of the
    /// searcher's (`FightTransform.Distance2D`, less both radii), and of them
    /// the ones of the
    /// most life, every one tied at it (`SelectBySearchTargetType`); when no
    /// candidate stands in that ring, every one it passed, in order.
    fn life_priority(
        &self,
        source: &super::attacker::Attacker<'_>,
        admitted: Vec<(FightActorRef, FightActorView)>,
    ) -> Vec<(FightActorRef, FightActorView)> {
        let min_q32 = space_to_q32(source.min_range);
        let range_q32 = space_to_q32(source.attack_range);
        let mut most = 0;
        let mut in_range = Vec::new();
        let mut others = Vec::new();
        for (candidate, target) in admitted {
            let distance_q32 = target_edge_distance_q32(
                source.query_x_q32,
                source.query_z_q32,
                source.radius,
                target.x_q32,
                target.z_q32,
                target.radius,
            );
            if distance_q32 > min_q32 && distance_q32 <= range_q32 {
                let life = self.actor_life(candidate);
                if life < most {
                    continue;
                }
                if life > most {
                    in_range.clear();
                }
                most = life;
                in_range.push((candidate, target));
            } else {
                others.push((candidate, target));
            }
        }
        if in_range.is_empty() {
            others
        } else {
            in_range
        }
    }

    /// `FightActor.GetLife`: a unit's whole life, or a building's.
    fn actor_life(&self, actor: FightActorRef) -> i64 {
        match actor {
            FightActorRef::Unit(id) => self.actors.get(&id).map_or(0, |actor| actor.life),
            FightActorRef::Building(id) => self
                .buildings
                .iter()
                .find(|building| building.building_id == id)
                .map_or(0, |building| i64::from(building.life.current)),
        }
    }

    /// `MechSearchTargetController.Update`, before the unit's skills: while
    /// the main skill's first skill is in `Attack` state, or while the lock
    /// lives and the search is not due, the controller counts down
    /// (`RefreshSearchTargetTime`) and keeps its lock; otherwise it searches
    /// (`MechSearchTargetController.SearchLockTarget`) and waits ten updates.
    /// Its search scores from where the unit stands and its root points as
    /// it updates (`FightMech`'s `GetMainTransform`), over the whole turn,
    /// and falls back on any live enemy.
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

    /// `FightSkillBase.IsMainSearcher`: the main skill's slots but a joined
    /// row's, or, while it is active, the permanent preemptive skill.
    fn searches_for_owner(&self, skill_ref: SkillRef, slot: Option<usize>) -> bool {
        match skill_ref.slot {
            SkillSlot::Main => slot.is_none_or(|slot| self.skill(skill_ref).joined(slot).is_none()),
            SkillSlot::Extra(index) => {
                let skills = self.skills(skill_ref.owner);
                skills.preemptive_active && skills.extras[index].rules.preemptive.is_some()
            }
        }
    }

    /// `SkillSearchTargetController.TrySearchAliveTarget`, which
    /// `SearchLockTarget` falls back on when the skill's own search answers
    /// nothing, leaving the skill idle.
    ///
    /// The skill that searches for its owner (`FightSkillBase.IsMainSearcher`,
    /// every slot of the main skill) is offered every actor of the other side
    /// in either domain (`OpponentController.GetActors(Both)`) through
    /// `aliveTargetSelector`, a selector like its own that filters on nothing
    /// but `IsAlive`, scoring candidates where they stand when it runs. The
    /// other side's blocking constructions are offered only when nothing
    /// else answers. So a Vortex, which cannot fire at aircraft, that fells
    /// the last tower with only aircraft left locks onto one and walks on it.
    pub(in crate::fight) fn select_alive_target(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> Result<Option<FightActorRef>> {
        // It answers nothing for a skill that is no main searcher: an extra
        // skill's, unless it is the active permanent preemptive one, and a
        // slot of a row that joined the main skill's group.
        if !self.searches_for_owner(skill_ref, slot) {
            return Ok(None);
        }
        let source = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("target selector source is absent"))?;
        Ok(self.select_alive_target_from(&source, skill_ref, slot, true))
    }

    /// The alive selector scores the collection its controller supplies.
    /// A skill supplies blocking constructions only after its actor search
    /// fails; `MechSearchTargetController` supplies the complete actor list.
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
                    {
                        continue;
                    }
                    // The controller keeps its initial `aliveTargetSelector`
                    // through changes of search type.
                    scoring.consider_target(
                        &scorer,
                        candidate,
                        target,
                        ScoreOffsets::default(),
                        true,
                    );
                }
            }
            scoring.chosen(|next| self.slot_target_in_attack_range(skill_ref, slot, next))
        };
        select(false).or_else(|| separate_blocks.then(|| select(true)).flatten())
    }
}

impl Simulation {
    /// `PerformGroupedSkillSearch` for a fusillade's core that fell back on
    /// what its siblings hold: every skill of the group whose lock is what
    /// the core found drops it (`ChangeLockTarget(null)`), before the core
    /// takes it.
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
                // `ChangeAttackTarget(null, shield)` left the skill no attack
                // target while it fired at a shield.
                sibling.attack_target_left = sibling
                    .attack_target()
                    .filter(|_| sibling.shield_target().is_none());
                sibling.lock_target = None;
                group.mech_lock = None;
            }
        }
    }

    /// `PerformGroupedSkillSearch` excludes the other slots' locks before
    /// scoring opponents. If sharing is allowed and that answer cannot be
    /// attacked, the same selector is asked about the held targets instead.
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

    #[allow(
        clippy::too_many_lines,
        reason = "keep the native prepared, live and shared-target search branches together"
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
        // A standalone weapon's skill searches as a skill of its own: no
        // group keeps it off what the others hold.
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
        // A grouped slot whose siblings hold nothing searches as the core
        // does.
        if held.is_empty() {
            if slot == 0 {
                return self.select_lock_replacement(skill_ref, target_search_order);
            }
            // `PerformGroupedSkillSearch` hands the slot's own search
            // controller to `PerformNormalSkillSearch`: the slot's skill is
            // the attacker, scoring from its own weapon and reaching its own
            // range. A Raiden's second gun whose Crawler died with its core's
            // takes the Crawler in its own reach that the core's would not.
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
        // The group's skill searches with its own selector, which a
        // technology may have turned to `DistanceIntensify`.
        let (score_offsets, targets) = self
            .skill_attacker(skill_ref)
            .map(|attacker| (attacker.score_offsets, attacker.targets))
            .ok_or_else(|| Error::new("a grouped skill's owner is absent"))?;
        // PerformGroupedSkillSearch falls back to the other skills' locks
        // in skill order, including duplicates, rather than filtering the
        // opponent list. Equal scores therefore keep the first held lock.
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
            attack.min_range(),
            self.slot_attack_range(skill_ref, Some(slot)),
            window,
        );
        let select = |shared: bool| {
            let candidates = if shared {
                &shared_candidates
            } else {
                self.opponent_actor_order(targets)
            };
            let mut scoring = Scoring::default();
            for (&team, candidates) in candidates {
                if team == source.placement.team {
                    continue;
                }
                for &candidate in candidates {
                    // An enemy tower is an opponent too: a slot with no unit
                    // left to it is allocated one.
                    let Some(target) = self.fight_actor(candidate) else {
                        continue;
                    };
                    // A grouped slot searches as it updates, where everything
                    // stands now: a unit a beam turned since the tick opened
                    // stands on its own side, though the prepared trees
                    // still hold it on the other.
                    if (held.contains(&candidate) != shared)
                        || target.team != team
                        || !target.alive
                        || !target.targetable
                        || !target.searchable(false)
                        || matches!(candidate, FightActorRef::Building(id)
                            if self.unsearchable_buildings.contains(&id))
                        || !targets.accepts(target.domain)
                    {
                        continue;
                    }
                    scoring.consider_target(&scorer, candidate, target, score_offsets, true);
                }
            }
            // `ITargetSelector.Select` receives this slot's attacker, so
            // visible fallback uses its range, not the group's first gun.
            scoring.chosen(|next| self.slot_actor_in_attack_range(skill_ref, Some(slot), next))
        };
        // A fusillade's core falls back on what its siblings hold as a
        // group that shares does, and takes what it finds from them
        // (`take_from_siblings`).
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

#[cfg(all(test, feature = "mechabellum-tests"))]
mod cache_tests {
    use super::*;

    #[cfg(feature = "parallel")]
    #[test]
    fn standalone_searches_use_their_own_rotation_and_window() {
        use crate::fight::tests::{
            raw_test_simulation, set_actor_position, test_placement, unit_target,
        };

        let config = SimulationConfig::load().unwrap();
        let layout = CompiledLayout::of_units(
            1,
            vec![
                test_placement(0, 0, 0, 0),
                test_placement(1, 0, 0, 50),
                test_placement(1, 1, 40, 40),
            ],
        );
        let mut sim = raw_test_simulation(&layout, &config, 7);
        for (id, x, z) in [(1, 0, 0), (2, 0, 50_000), (3, 40_000, 40_000)] {
            set_actor_position(sim.actors.get_mut(&id).unwrap(), x, z);
        }
        sim.refresh_target_query_snapshot();
        sim.prepared_target_quadtrees
            .clone_from(&sim.target_quadtrees);
        let order = sim.target_search_order();
        let mut scratch = SearchScratch::default();
        let mut source = sim.attacker(unit_target(1)).unwrap();
        source.query_rotation_q32 = 30 * Q32_ONE;
        let (nearest_actor, scoring) =
            sim.score_prepared_main_with_scratch(&source, &order, &mut scratch);
        assert_eq!(scoring.best.unwrap().0, unit_target(2));
        let entry = PreparedSearchResult {
            nearest_actor,
            scoring,
            source: sim.prepared_search_source(1, &source),
        };
        sim.prepared_search_cache.insert(1, entry);
        // The other slots share the main skill reference and range. One
        // faces the diagonal target, another excludes the nearer target.
        for (rotation, window) in [(45, None), (30, Some((20 * Q32_ONE, 20 * Q32_ONE)))] {
            let mut slot = sim.attacker(unit_target(1)).unwrap();
            slot.query_rotation_q32 = rotation * Q32_ONE;
            slot.rotation_window_q32 = window;
            let (chosen, _) = sim.perform_normal_skill_search(&slot, &order, true, &mut scratch);
            assert_eq!(chosen, Some(unit_target(3)), "rotation {rotation}");
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn prepared_search_cache_skips_life_priority_and_checks_standalone_child_range() {
        use crate::fight::tests::{
            placement, raw_test_simulation, set_actor_position, test_placement, unit_target,
        };

        let config = SimulationConfig::load().unwrap();
        let layout = CompiledLayout::of_units(
            1,
            vec![
                placement(0, "war_factory", 0, 0, 0),
                test_placement(1, 0, 0, 50),
                test_placement(1, 1, 0, 60),
            ],
        );
        let mut sim = raw_test_simulation(&layout, &config, 7);
        for (id, x, z) in [(1, 0, 0), (2, 0, 50_000), (3, 0, 60_000)] {
            set_actor_position(sim.actors.get_mut(&id).unwrap(), x, z);
        }
        sim.actors.get_mut(&2).unwrap().life = 100;
        sim.actors.get_mut(&3).unwrap().life = 10_000;
        sim.refresh_target_query_snapshot();
        sim.prepared_target_quadtrees
            .clone_from(&sim.target_quadtrees);
        let order = sim.target_search_order();
        let mut scratch = SearchScratch::default();

        // Populate cache while life_priority is false (picks nearer unit 2).
        let cached = {
            let source = sim.attacker(unit_target(1)).unwrap();
            let (nearest_actor, scoring) =
                sim.score_prepared_main_with_scratch(&source, &order, &mut scratch);
            assert_eq!(scoring.best.unwrap().0, unit_target(2));
            PreparedSearchResult {
                nearest_actor,
                scoring,
                source: sim.prepared_search_source(1, &source),
            }
        };
        sim.prepared_search_cache.insert(1, cached);

        // Once life_priority activates, lookup must bypass the cache and pick
        // the higher-life in-range target (unit 3).
        let mut lp_source = sim.attacker(unit_target(1)).unwrap();
        lp_source.life_priority = true;
        let (chosen, _) = sim.perform_normal_skill_search(&lp_source, &order, true, &mut scratch);
        assert_eq!(chosen, Some(unit_target(3)));

        // Standalone child_range mismatch must also miss a slot-0 cache entry
        // even if the slot's attack_range equals the cached slot-0 attack_range.
        let mut child_entry = cached;
        child_entry.source.child_range = 10_000;
        sim.prepared_search_cache.insert(1, child_entry);
        let source = sim.attacker(unit_target(1)).unwrap();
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
