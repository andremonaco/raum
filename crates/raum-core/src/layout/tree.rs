//! Split-tree types and the pure primitives over them.
//!
//! Port of `frontend/src/lib/layoutTree.ts`. Every function here takes the
//! tree by reference and returns a new tree; nothing mutates its input. The
//! arithmetic follows the TypeScript operation for operation, so the same
//! input produces the same ratios on both sides.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::LayoutError;

/// Smallest share a split child is normalized up to. Keeps a pane from
/// vanishing during a divider drag; it can still be closed explicitly.
///
/// A split with 20 or more children cannot give every child this share, so
/// such a split gets even ratios (`1 / n`) instead.
pub const MIN_RATIO: f64 = 0.05;

/// Tolerance used by [`LayoutNode::validate`] for ratio sums and the floor.
const RATIO_EPSILON: f64 = 1e-9;

/// The axis a split lays its children out along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    /// Children left to right; the dividers between them are vertical lines.
    Row,
    /// Children top to bottom; the dividers between them are horizontal lines.
    Col,
}

/// A side of a pane or of the whole grid.
///
/// Also used for keyboard directions: `Top` is "up", `Bottom` is "down".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Top,
    Right,
    Bottom,
    Left,
}

impl Direction {
    /// The axis a split in this direction runs along: top/bottom split on
    /// [`Axis::Col`], left/right on [`Axis::Row`].
    pub fn axis(self) -> Axis {
        match self {
            Self::Top | Self::Bottom => Axis::Col,
            Self::Left | Self::Right => Axis::Row,
        }
    }

    /// True when a pane inserted in this direction lands *before* its target
    /// along the axis (top or left).
    pub fn is_before(self) -> bool {
        matches!(self, Self::Top | Self::Left)
    }

    /// The direction pointing the other way.
    pub fn opposite(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Right => Self::Left,
            Self::Bottom => Self::Top,
            Self::Left => Self::Right,
        }
    }
}

/// A node of the layout tree: a pane ([`Leaf`]) or a [`Split`] of two or more
/// children along one axis.
///
/// Serializes to the same JSON as the TypeScript `LayoutNode`:
/// `{"kind":"leaf","id":…}` and
/// `{"kind":"split","axis":"row","ratios":[…],"children":[…]}`. Unknown keys
/// are ignored when deserializing.
///
/// Invariants the mutators in this module maintain (check an untrusted tree
/// with [`LayoutNode::validate`]):
///
/// - every split has at least 2 children and one ratio per child;
/// - ratios sum to 1 and each is at least [`MIN_RATIO`] (or `1 / n` for a
///   split with 20 or more children);
/// - leaf ids are unique.
///
/// Functions here never panic on a tree that breaks these rules: a missing
/// ratio counts as 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum LayoutNode {
    Leaf(Leaf),
    Split(Split),
}

/// A pane slot, identified by its pane id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Leaf {
    pub id: String,
}

/// Children laid out along `axis`, child `i` taking `ratios[i]` of the
/// split's extent on that axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Split {
    pub axis: Axis,
    pub ratios: Vec<f64>,
    pub children: Vec<LayoutNode>,
}

impl Split {
    /// Ratio of child `index`, or 0 when the split has fewer ratios than
    /// children.
    pub fn ratio(&self, index: usize) -> f64 {
        self.ratios.get(index).copied().unwrap_or(0.0)
    }

    /// One ratio per child, padding missing ratios with 0 and dropping extra
    /// ones.
    fn aligned_ratios(&self) -> Vec<f64> {
        (0..self.children.len()).map(|i| self.ratio(i)).collect()
    }
}

// ---- constructors ----------------------------------------------------------

impl LayoutNode {
    /// A leaf for pane `id`.
    pub fn leaf(id: impl Into<String>) -> Self {
        Self::Leaf(Leaf { id: id.into() })
    }

    /// A split with even ratios. Fails with fewer than 2 children.
    pub fn split(axis: Axis, children: Vec<LayoutNode>) -> Result<Self, LayoutError> {
        let ratios = even_ratios(children.len());
        Self::split_with_ratios(axis, children, &ratios)
    }

    /// A split with the given ratios, normalized with [`normalize_ratios`].
    /// Fails with fewer than 2 children or when the ratio count differs from
    /// the child count.
    pub fn split_with_ratios(
        axis: Axis,
        children: Vec<LayoutNode>,
        ratios: &[f64],
    ) -> Result<Self, LayoutError> {
        if children.len() < 2 {
            return Err(LayoutError::TooFewChildren {
                path: Vec::new(),
                count: children.len(),
            });
        }
        if ratios.len() != children.len() {
            return Err(LayoutError::RatioCountMismatch {
                path: Vec::new(),
                children: children.len(),
                ratios: ratios.len(),
            });
        }
        Ok(Self::Split(Split {
            axis,
            ratios: normalize_ratios(ratios),
            children,
        }))
    }

    /// Two children with even ratios: `[new, existing]` when `before`, else
    /// `[existing, new]`. Infallible because it always has two children.
    fn pair(axis: Axis, before: bool, new: LayoutNode, existing: LayoutNode) -> Self {
        let children = if before {
            vec![new, existing]
        } else {
            vec![existing, new]
        };
        Self::Split(Split {
            axis,
            ratios: normalize_ratios(&even_ratios(2)),
            children,
        })
    }
}

// ---- ratios ----------------------------------------------------------------

/// `n` equal shares of `1 / n`.
pub fn even_ratios(n: usize) -> Vec<f64> {
    vec![1.0 / n as f64; n]
}

/// Scale `ratios` so they sum to 1 with every entry at least [`MIN_RATIO`].
///
/// Entries below the floor are pinned to it and the remaining share is
/// redistributed proportionally across the free entries, repeating until no
/// entry falls below the floor. Negative and non-finite entries count as 0;
/// all-zero input gives even ratios, and so does a length of 20 or more
/// (where the floor cannot be met). The output has the input's length.
pub fn normalize_ratios(ratios: &[f64]) -> Vec<f64> {
    let n = ratios.len();
    if n == 0 {
        return Vec::new();
    }
    if n as f64 * MIN_RATIO >= 1.0 {
        return even_ratios(n);
    }
    let positive: Vec<f64> = ratios
        .iter()
        .map(|&v| if v.is_finite() && v > 0.0 { v } else { 0.0 })
        .collect();
    let sum: f64 = positive.iter().sum();
    let mut out: Vec<f64> = if sum > 0.0 {
        positive.iter().map(|v| v / sum).collect()
    } else {
        even_ratios(n)
    };
    let mut pinned = vec![false; n];
    for _ in 0..n {
        let mut pinned_sum = 0.0;
        let mut free_sum = 0.0;
        let mut any_new = false;
        for (value, is_pinned) in out.iter_mut().zip(pinned.iter_mut()) {
            if *is_pinned {
                pinned_sum += *value;
            } else if *value < MIN_RATIO {
                *value = MIN_RATIO;
                *is_pinned = true;
                pinned_sum += MIN_RATIO;
                any_new = true;
            } else {
                free_sum += *value;
            }
        }
        if !any_new {
            break;
        }
        let remaining = 1.0 - pinned_sum;
        if remaining <= 0.0 || free_sum <= 0.0 {
            // No room left for the free entries: share what is left evenly.
            let free_count = pinned.iter().filter(|p| !**p).count();
            let share = if free_count > 0 {
                (remaining / free_count as f64).max(0.0)
            } else {
                0.0
            };
            for (value, _) in out.iter_mut().zip(&pinned).filter(|(_, p)| !**p) {
                *value = share;
            }
            break;
        }
        let scale = remaining / free_sum;
        for (value, _) in out.iter_mut().zip(&pinned).filter(|(_, p)| !**p) {
            *value *= scale;
        }
    }
    // Final re-normalize against float drift.
    let sum: f64 = out.iter().sum();
    if sum > 0.0 {
        out.iter().map(|v| v / sum).collect()
    } else {
        even_ratios(n)
    }
}

// ---- queries ---------------------------------------------------------------

impl LayoutNode {
    /// True for a leaf.
    pub fn is_leaf(&self) -> bool {
        matches!(self, Self::Leaf(_))
    }

    /// The split, when this node is one.
    pub fn as_split(&self) -> Option<&Split> {
        match self {
            Self::Split(split) => Some(split),
            Self::Leaf(_) => None,
        }
    }

    /// Every leaf id in in-order traversal: left to right, top to bottom.
    /// Stable for a given tree.
    pub fn leaf_ids(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.collect_leaf_ids(&mut out);
        out
    }

    fn collect_leaf_ids<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Self::Leaf(leaf) => out.push(&leaf.id),
            Self::Split(split) => {
                for child in &split.children {
                    child.collect_leaf_ids(out);
                }
            }
        }
    }

    /// Number of leaves.
    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Split(split) => split.children.iter().map(Self::leaf_count).sum(),
        }
    }

    /// True when a leaf with `id` is anywhere in the tree.
    pub fn has_leaf(&self, id: &str) -> bool {
        match self {
            Self::Leaf(leaf) => leaf.id == id,
            Self::Split(split) => split.children.iter().any(|child| child.has_leaf(id)),
        }
    }

    /// Child indices from the root to the leaf `id`; empty when the root is
    /// that leaf, `None` when the leaf is absent.
    pub fn path_to_leaf(&self, id: &str) -> Option<Vec<usize>> {
        match self {
            Self::Leaf(leaf) => (leaf.id == id).then(Vec::new),
            Self::Split(split) => split.children.iter().enumerate().find_map(|(i, child)| {
                child.path_to_leaf(id).map(|mut sub| {
                    sub.insert(0, i);
                    sub
                })
            }),
        }
    }

    /// The node at `path` (child indices from the root), if the path exists.
    pub fn node_at(&self, path: &[usize]) -> Option<&LayoutNode> {
        let Some((&head, rest)) = path.split_first() else {
            return Some(self);
        };
        self.as_split()?.children.get(head)?.node_at(rest)
    }

    /// True when any leaf of this subtree is in `ids`.
    fn contains_any(&self, ids: &HashSet<&str>) -> bool {
        match self {
            Self::Leaf(leaf) => ids.contains(leaf.id.as_str()),
            Self::Split(split) => split.children.iter().any(|child| child.contains_any(ids)),
        }
    }

    /// Check the invariants listed on [`LayoutNode`]. Use it on a tree that
    /// came from outside (IPC, disk) before trusting it. Nested splits on the
    /// same axis are allowed: [`super::build_from_rects`] produces them.
    pub fn validate(&self) -> Result<(), LayoutError> {
        let mut seen = HashSet::new();
        validate_node(self, &mut Vec::new(), &mut seen)
    }
}

fn validate_node<'a>(
    node: &'a LayoutNode,
    path: &mut Vec<usize>,
    seen: &mut HashSet<&'a str>,
) -> Result<(), LayoutError> {
    match node {
        LayoutNode::Leaf(leaf) => {
            if seen.insert(&leaf.id) {
                Ok(())
            } else {
                Err(LayoutError::DuplicateLeaf(leaf.id.clone()))
            }
        }
        LayoutNode::Split(split) => {
            let n = split.children.len();
            if n < 2 {
                return Err(LayoutError::TooFewChildren {
                    path: path.clone(),
                    count: n,
                });
            }
            if split.ratios.len() != n {
                return Err(LayoutError::RatioCountMismatch {
                    path: path.clone(),
                    children: n,
                    ratios: split.ratios.len(),
                });
            }
            let floor = MIN_RATIO.min(1.0 / n as f64) - RATIO_EPSILON;
            let sum: f64 = split.ratios.iter().sum();
            let bad_entry = split.ratios.iter().any(|r| !r.is_finite() || *r < floor);
            if bad_entry || (sum - 1.0).abs() > RATIO_EPSILON {
                return Err(LayoutError::InvalidRatios { path: path.clone() });
            }
            for (i, child) in split.children.iter().enumerate() {
                path.push(i);
                validate_node(child, path, seen)?;
                path.pop();
            }
            Ok(())
        }
    }
}

// ---- mutators --------------------------------------------------------------

/// Insert a new leaf `new_id` beside the leaf `target_id`, on the side
/// `direction` names.
///
/// - When the target's parent already splits along the direction's axis, the
///   new leaf joins that split and the target's share is halved between the
///   two; no extra nesting.
/// - Otherwise the target is replaced by a two-child split (50/50) on the
///   direction's axis.
/// - A root leaf becomes a two-child split.
///
/// The result is [`compact`]ed (except for the root-leaf case, which is
/// already compact). Returns `None` when `target_id` is not in the tree.
/// The caller must make sure `new_id` is not already in the tree.
pub fn split_at_leaf(
    root: &LayoutNode,
    target_id: &str,
    direction: Direction,
    new_id: &str,
) -> Option<LayoutNode> {
    if !root.has_leaf(target_id) {
        return None;
    }
    let axis = direction.axis();
    let before = direction.is_before();
    if root.is_leaf() {
        return Some(LayoutNode::pair(
            axis,
            before,
            LayoutNode::leaf(new_id),
            root.clone(),
        ));
    }

    fn visit(
        node: &LayoutNode,
        target_id: &str,
        axis: Axis,
        before: bool,
        new_id: &str,
    ) -> LayoutNode {
        let LayoutNode::Split(split) = node else {
            return node.clone();
        };
        let target_index = split
            .children
            .iter()
            .position(|child| matches!(child, LayoutNode::Leaf(leaf) if leaf.id == target_id));
        let Some(index) = target_index else {
            return LayoutNode::Split(Split {
                axis: split.axis,
                ratios: split.ratios.clone(),
                children: split
                    .children
                    .iter()
                    .map(|child| visit(child, target_id, axis, before, new_id))
                    .collect(),
            });
        };
        let mut children = split.children.clone();
        if split.axis == axis {
            // Extend in place: the target's slot is shared by target and new
            // leaf, in insertion order.
            let slot = split.ratio(index);
            let mut ratios = split.aligned_ratios();
            children.insert(
                if before { index } else { index + 1 },
                LayoutNode::leaf(new_id),
            );
            ratios.splice(index..=index, [slot / 2.0, slot / 2.0]);
            LayoutNode::Split(Split {
                axis,
                ratios: normalize_ratios(&ratios),
                children,
            })
        } else {
            // Nest: wrap the target in a split on the other axis.
            let target = children[index].clone();
            children[index] = LayoutNode::pair(axis, before, LayoutNode::leaf(new_id), target);
            LayoutNode::Split(Split {
                axis: split.axis,
                ratios: split.aligned_ratios(),
                children,
            })
        }
    }

    Some(compact(&visit(root, target_id, axis, before, new_id)))
}

/// Insert a new leaf `new_id` along the outer edge of the whole grid.
///
/// When the root already splits along the direction's axis, the new leaf
/// becomes its first (top/left) or last (bottom/right) child with a share of
/// `1 / (n + 1)` and the existing children are scaled down proportionally.
/// Otherwise the root is wrapped in a new two-child split (50/50). The
/// internal arrangement of the existing panes is untouched; this is the "drop
/// on the grid edge" gesture that builds layouts like `col(o, u) | i`.
///
/// The caller must make sure `new_id` is not already in the tree.
pub fn split_at_root(root: &LayoutNode, direction: Direction, new_id: &str) -> LayoutNode {
    let axis = direction.axis();
    let before = direction.is_before();
    let new_leaf = LayoutNode::leaf(new_id);
    match root {
        LayoutNode::Split(split) if split.axis == axis => {
            let n = split.children.len();
            let new_share = 1.0 / (n + 1) as f64;
            let scale = 1.0 - new_share;
            let scaled = split.aligned_ratios().into_iter().map(|v| v * scale);
            let (children, ratios): (Vec<LayoutNode>, Vec<f64>) = if before {
                std::iter::once((new_leaf, new_share))
                    .chain(split.children.iter().cloned().zip(scaled))
                    .unzip()
            } else {
                split
                    .children
                    .iter()
                    .cloned()
                    .zip(scaled)
                    .chain(std::iter::once((new_leaf, new_share)))
                    .unzip()
            };
            LayoutNode::Split(Split {
                axis,
                ratios: normalize_ratios(&ratios),
                children,
            })
        }
        _ => LayoutNode::pair(axis, before, new_leaf, root.clone()),
    }
}

/// Remove the leaf `target_id`.
///
/// A split left with one child is replaced by that child, recursively; the
/// surviving siblings keep their relative shares (renormalized to sum to 1).
/// The result is [`compact`]ed. Returns `None` when the tree becomes empty.
/// When `target_id` is absent the result is the compacted, renormalized
/// input.
pub fn remove_leaf(root: &LayoutNode, target_id: &str) -> Option<LayoutNode> {
    if let LayoutNode::Leaf(leaf) = root {
        return (leaf.id != target_id).then(|| root.clone());
    }

    fn visit(node: &LayoutNode, target_id: &str) -> Option<LayoutNode> {
        match node {
            LayoutNode::Leaf(leaf) => (leaf.id != target_id).then(|| node.clone()),
            LayoutNode::Split(split) => {
                let mut children = Vec::with_capacity(split.children.len());
                let mut ratios = Vec::with_capacity(split.children.len());
                for (i, child) in split.children.iter().enumerate() {
                    if let Some(kept) = visit(child, target_id) {
                        children.push(kept);
                        ratios.push(split.ratio(i));
                    }
                }
                match children.len() {
                    0 => None,
                    1 => children.pop(),
                    _ => Some(LayoutNode::Split(Split {
                        axis: split.axis,
                        ratios: normalize_ratios(&ratios),
                        children,
                    })),
                }
            }
        }
    }

    visit(root, target_id).map(|node| compact(&node))
}

/// Exchange the ids of leaves `a` and `b`. Shape and ratios are unchanged;
/// only which pane sits in which slot changes. With `a == b` the tree is
/// returned as is. A leaf whose partner is absent is renamed to it.
pub fn swap_leaves(root: &LayoutNode, a: &str, b: &str) -> LayoutNode {
    if a == b {
        return root.clone();
    }
    match root {
        LayoutNode::Leaf(leaf) if leaf.id == a => LayoutNode::leaf(b),
        LayoutNode::Leaf(leaf) if leaf.id == b => LayoutNode::leaf(a),
        LayoutNode::Leaf(_) => root.clone(),
        LayoutNode::Split(split) => LayoutNode::Split(Split {
            axis: split.axis,
            ratios: split.ratios.clone(),
            children: split
                .children
                .iter()
                .map(|child| swap_leaves(child, a, b))
                .collect(),
        }),
    }
}

/// Replace the ratios of the split at `path` (child indices from the root)
/// with `ratios`, normalized. Everything else is unchanged.
///
/// The tree is returned unchanged when `path` does not lead to a split or
/// `ratios` does not have one entry per child of that split.
pub fn set_ratios_at(root: &LayoutNode, path: &[usize], ratios: &[f64]) -> LayoutNode {
    let LayoutNode::Split(split) = root else {
        return root.clone();
    };
    let Some((&head, rest)) = path.split_first() else {
        if ratios.len() != split.children.len() {
            return root.clone();
        }
        return LayoutNode::Split(Split {
            axis: split.axis,
            ratios: normalize_ratios(ratios),
            children: split.children.clone(),
        });
    };
    if head >= split.children.len() {
        return root.clone();
    }
    let mut children = split.children.clone();
    children[head] = set_ratios_at(&split.children[head], rest, ratios);
    LayoutNode::Split(Split {
        axis: split.axis,
        ratios: split.ratios.clone(),
        children,
    })
}

/// The split that owns the boundary between two groups of leaves, as found by
/// [`find_boundary_lca`].
#[derive(Debug, Clone, PartialEq)]
pub struct BoundaryLca<'t> {
    /// Child indices from the root to the split.
    pub path: Vec<usize>,
    /// Index of the child holding the left (or top) group.
    pub left_index: usize,
    /// Index of the child holding the right (or bottom) group.
    pub right_index: usize,
    /// The split itself.
    pub node: &'t Split,
}

/// Find the lowest split where every leaf of `left_ids` that is in the tree
/// lives in one child and every leaf of `right_ids` lives in another.
///
/// Divider drags use this: dividers are computed on a pruned tree (visible
/// panes only), but the ratio change must land on the full tree, which can
/// have hidden siblings between the two visible neighbours. Looking the
/// boundary up by leaf id instead of by path stays correct under any pruning.
///
/// Returns `None` when either group is empty, when a group spans two
/// children of the deciding split, or when no split separates the groups.
pub fn find_boundary_lca<'t, S: AsRef<str>>(
    root: &'t LayoutNode,
    left_ids: &[S],
    right_ids: &[S],
) -> Option<BoundaryLca<'t>> {
    let left: HashSet<&str> = left_ids.iter().map(AsRef::as_ref).collect();
    let right: HashSet<&str> = right_ids.iter().map(AsRef::as_ref).collect();
    if left.is_empty() || right.is_empty() {
        return None;
    }
    lca_search(root, Vec::new(), &left, &right)
}

fn lca_search<'t>(
    node: &'t LayoutNode,
    path: Vec<usize>,
    left: &HashSet<&str>,
    right: &HashSet<&str>,
) -> Option<BoundaryLca<'t>> {
    let LayoutNode::Split(split) = node else {
        return None;
    };
    let mut left_index = None;
    let mut right_index = None;
    for (i, child) in split.children.iter().enumerate() {
        let has_left = child.contains_any(left);
        let has_right = child.contains_any(right);
        if has_left && has_right {
            // Both groups are inside this child: the boundary is deeper.
            let mut deeper = path;
            deeper.push(i);
            return lca_search(child, deeper, left, right);
        }
        if has_left {
            if left_index.is_some() {
                return None;
            }
            left_index = Some(i);
        } else if has_right {
            if right_index.is_some() {
                return None;
            }
            right_index = Some(i);
        }
    }
    Some(BoundaryLca {
        path,
        left_index: left_index?,
        right_index: right_index?,
        node: split,
    })
}

/// Reset every split to even ratios. Axes, child order and leaves are
/// unchanged; only divider positions move.
pub fn equalize_ratios(root: &LayoutNode) -> LayoutNode {
    match root {
        LayoutNode::Leaf(_) => root.clone(),
        LayoutNode::Split(split) => LayoutNode::Split(Split {
            axis: split.axis,
            ratios: even_ratios(split.children.len()),
            children: split.children.iter().map(equalize_ratios).collect(),
        }),
    }
}

/// How [`tile_leaves`] trades columns against rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TilePriority {
    /// `ceil(sqrt(n))` columns: wider grids. 5 → 3+2, 7 → 3+3+1.
    #[default]
    Cols,
    /// `floor(sqrt(n))` columns: taller grids with a full-width last row when
    /// `n` is not a square. 5 → 2+2+1, 10 → 3+3+3+1.
    Rows,
}

/// Arrange `ids` in a near-square grid, in the order given (row by row).
///
/// `None` for no ids, a leaf for one, a row split for two. From three on, a
/// column split of rows; a row with a single id is a plain leaf, so a lone
/// last id spans the full width. Every split has even ratios.
pub fn tile_leaves<S: AsRef<str>>(ids: &[S], priority: TilePriority) -> Option<LayoutNode> {
    let leaves = |ids: &[S]| ids.iter().map(|id| LayoutNode::leaf(id.as_ref())).collect();
    match ids.len() {
        0 => return None,
        1 => return Some(LayoutNode::leaf(ids[0].as_ref())),
        2 => return Some(even_split(Axis::Row, leaves(ids))),
        _ => {}
    }
    let root = (ids.len() as f64).sqrt();
    let cols = match priority {
        TilePriority::Rows => (root.floor() as usize).max(1),
        TilePriority::Cols => root.ceil() as usize,
    };
    let mut rows: Vec<LayoutNode> = ids
        .chunks(cols)
        .map(|row| {
            if row.len() == 1 {
                LayoutNode::leaf(row[0].as_ref())
            } else {
                even_split(Axis::Row, leaves(row))
            }
        })
        .collect();
    if rows.len() == 1 {
        return rows.pop();
    }
    Some(even_split(Axis::Col, rows))
}

/// A split with even, normalized ratios. Callers guarantee `children.len() >= 2`.
fn even_split(axis: Axis, children: Vec<LayoutNode>) -> LayoutNode {
    let ratios = normalize_ratios(&even_ratios(children.len()));
    LayoutNode::Split(Split {
        axis,
        ratios,
        children,
    })
}

/// Remove the degenerate structure the mutators can leave behind:
///
/// - a split with one child is replaced by that child;
/// - a split nested directly in a split on the same axis is merged into its
///   parent, its children's shares multiplied by its own share.
///
/// Geometry is preserved: every leaf keeps its rectangle (up to float
/// rounding and the [`MIN_RATIO`] floor). Ratios come out normalized.
pub fn compact(root: &LayoutNode) -> LayoutNode {
    let LayoutNode::Split(split) = root else {
        return root.clone();
    };
    let mut children = Vec::with_capacity(split.children.len());
    let mut ratios = Vec::with_capacity(split.children.len());
    // Inner collapses first, so the outer merge sees their result.
    for (i, child) in split.children.iter().map(compact).enumerate() {
        let parent_share = split.ratio(i);
        match child {
            LayoutNode::Split(inner) if inner.axis == split.axis => {
                let inner_ratios = inner.aligned_ratios();
                for (grandchild, share) in inner.children.into_iter().zip(inner_ratios) {
                    children.push(grandchild);
                    ratios.push(parent_share * share);
                }
            }
            other => {
                children.push(other);
                ratios.push(parent_share);
            }
        }
    }
    if children.len() == 1 {
        return children.remove(0);
    }
    LayoutNode::Split(Split {
        axis: split.axis,
        ratios: normalize_ratios(&ratios),
        children,
    })
}
