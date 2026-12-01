//! Layout operations on the grid's tree slot.
//!
//! Port of the pure layout half of `frontend/src/stores/runtimeLayoutStore.ts`.
//! Each operation takes the current tree (`None` = empty grid) by `&mut` and
//! returns whether it replaced it. `false` means the operation did not apply
//! (unknown pane, nothing to do) and the tree is untouched; a caller should
//! then record no undo step and schedule no save. `true` can come with a tree
//! equal to the old one (compacting a compact tree, for instance).
//!
//! Pane content, focus, maximize, minimize, undo history and persistence stay
//! with the caller. The functions that need the focused pane take its id.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::geometry::{LAYOUT_UNIT, PaneRect, project_to_rects};
use super::tree::{
    Axis, Direction, LayoutNode, MIN_RATIO, TilePriority, compact, equalize_ratios,
    find_boundary_lca, remove_leaf, set_ratios_at, split_at_leaf, split_at_root, swap_leaves,
    tile_leaves,
};

/// A focused pane whose width exceeds this multiple of its height is split
/// to the right by [`insert_pane_near_focus`]; otherwise below.
const WIDE_PANE_ASPECT: f64 = 1.6;

/// Insert pane `new_id` beside `target_id` on the `direction` side (see
/// [`split_at_leaf`]). An empty grid gets `new_id` as its only pane. When
/// `target_id` is `None` or not in the tree, the pane goes along that edge of
/// the whole grid instead (see [`split_at_root`]).
///
/// Does nothing when `new_id` is already in the tree, so leaf ids stay
/// unique.
pub fn split_pane(
    tree: &mut Option<LayoutNode>,
    new_id: &str,
    target_id: Option<&str>,
    direction: Direction,
) -> bool {
    let next = match tree.as_ref() {
        None => LayoutNode::leaf(new_id),
        Some(root) if root.has_leaf(new_id) => return false,
        Some(root) => target_id
            .and_then(|target| split_at_leaf(root, target, direction, new_id))
            .unwrap_or_else(|| split_at_root(root, direction, new_id)),
    };
    *tree = Some(next);
    true
}

/// Place pane `pane_id` the way spawning a new pane or restoring one from the
/// dock does.
///
/// - Empty grid: it becomes the only pane.
/// - A focused pane in the tree (other than `pane_id`): split that pane
///   toward `direction_hint`, or, without a hint, to the right when the
///   focused pane is more than 1.6 times as wide as tall in layout units and
///   below otherwise.
/// - No usable focus: along the `direction_hint` edge of the grid (right by
///   default).
///
/// Layout units are square whatever the window's shape, so a single
/// full-grid pane counts as square here and is split below. That matches the
/// web store, which compares the same projected units.
///
/// Does nothing when `pane_id` is already in the tree.
pub fn insert_pane_near_focus(
    tree: &mut Option<LayoutNode>,
    pane_id: &str,
    focused_id: Option<&str>,
    direction_hint: Option<Direction>,
) -> bool {
    let next = match tree.as_ref() {
        None => LayoutNode::leaf(pane_id),
        Some(root) if root.has_leaf(pane_id) => return false,
        Some(root) => {
            let focus = focused_id.filter(|&focus| focus != pane_id && root.has_leaf(focus));
            let near_focus = focus.and_then(|focus| {
                let direction = direction_hint.unwrap_or_else(|| auto_direction(root, focus));
                split_at_leaf(root, focus, direction, pane_id)
            });
            near_focus.unwrap_or_else(|| {
                split_at_root(root, direction_hint.unwrap_or(Direction::Right), pane_id)
            })
        }
    };
    *tree = Some(next);
    true
}

/// Right for a wide pane, bottom otherwise (see [`insert_pane_near_focus`]).
fn auto_direction(root: &LayoutNode, pane_id: &str) -> Direction {
    let rects = project_to_rects(root, LAYOUT_UNIT);
    match rects.iter().find(|rect| rect.id == pane_id) {
        Some(rect) if f64::from(rect.w) > f64::from(rect.h) * WIDE_PANE_ASPECT => Direction::Right,
        _ => Direction::Bottom,
    }
}

/// Take pane `id` out of the grid (closing or minimizing it). Its siblings
/// grow to fill the space, keeping their relative shares (see
/// [`remove_leaf`]). The tree becomes `None` when it was the last pane.
/// Does nothing when `id` is not in the tree.
pub fn remove_pane(tree: &mut Option<LayoutNode>, id: &str) -> bool {
    let Some(root) = tree.as_ref().filter(|root| root.has_leaf(id)) else {
        return false;
    };
    *tree = remove_leaf(root, id);
    true
}

/// Exchange the slots of panes `a` and `b`; the geometry stays the same (the
/// drop-on-centre gesture). Does nothing when `a == b` or either pane is not
/// in the tree.
pub fn swap_panes(tree: &mut Option<LayoutNode>, a: &str, b: &str) -> bool {
    let Some(root) = tree.as_ref() else {
        return false;
    };
    if a == b || !root.has_leaf(a) || !root.has_leaf(b) {
        return false;
    }
    *tree = Some(swap_leaves(root, a, b));
    true
}

/// Move pane `source_id` next to pane `target_id`, on the `direction` side
/// (the drop-on-edge gesture): remove it, then insert it as
/// [`split_at_leaf`] does. The result is compacted.
///
/// Does nothing when the two ids are equal, either is not in the tree, or the
/// source is the only pane.
pub fn move_pane_to_edge(
    tree: &mut Option<LayoutNode>,
    source_id: &str,
    target_id: &str,
    direction: Direction,
) -> bool {
    if source_id == target_id {
        return false;
    }
    let Some(root) = tree.as_ref() else {
        return false;
    };
    if !root.has_leaf(source_id) || !root.has_leaf(target_id) {
        return false;
    }
    let Some(stripped) = remove_leaf(root, source_id) else {
        return false;
    };
    let Some(reinserted) = split_at_leaf(&stripped, target_id, direction, source_id) else {
        return false;
    };
    *tree = Some(compact(&reinserted));
    true
}

/// Move pane `source_id` to the `direction` edge of the whole grid (the
/// drop-on-grid-edge gesture): remove it, then insert it as
/// [`split_at_root`] does. The result is compacted.
///
/// Does nothing when the pane is not in the tree or is the only pane.
pub fn move_pane_to_root_edge(
    tree: &mut Option<LayoutNode>,
    source_id: &str,
    direction: Direction,
) -> bool {
    let Some(root) = tree.as_ref().filter(|root| root.has_leaf(source_id)) else {
        return false;
    };
    let Some(stripped) = remove_leaf(root, source_id) else {
        return false;
    };
    *tree = Some(compact(&split_at_root(&stripped, direction, source_id)));
    true
}

/// Set the ratios of the split at `path` (child indices from the root),
/// normalized. Does nothing when `path` does not lead to a split or `ratios`
/// does not have one entry per child.
pub fn set_split_ratios(tree: &mut Option<LayoutNode>, path: &[usize], ratios: &[f64]) -> bool {
    let Some(root) = tree.as_ref() else {
        return false;
    };
    let fits = root
        .node_at(path)
        .and_then(LayoutNode::as_split)
        .is_some_and(|split| split.children.len() == ratios.len());
    if !fits {
        return false;
    }
    *tree = Some(set_ratios_at(root, path, ratios));
    true
}

/// A divider drag or nudge, in the visible geometry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundaryMove {
    /// Axis of the split the divider belongs to.
    pub axis: Axis,
    /// Visible leaves before the boundary (left or above).
    pub left_leaf_ids: Vec<String>,
    /// Visible leaves after the boundary (right or below).
    pub right_leaf_ids: Vec<String>,
    /// Every visible leaf. Leaves of the tree not listed here are hidden
    /// (pruned out of the view) and keep their shares.
    pub visible_leaf_ids: Vec<String>,
    /// Where the boundary should land, as a fraction (0..1) of the grid
    /// along `axis`, measured in the visible geometry.
    pub boundary: f64,
}

/// Move a divider the user sees so that it lands at `mv.boundary`.
///
/// The user sees a pruned tree (hidden panes removed with
/// [`retain_leaves`]), so the visible pair of neighbours need not be siblings
/// in the full tree. The split that owns the boundary is found by leaf id
/// ([`find_boundary_lca`]); only the two children on either side of it
/// change, and their combined share stays the same, so hidden siblings keep
/// their shares. Each side keeps at least [`MIN_RATIO`] of the split (or half
/// the pair, when the pair is smaller than twice that).
///
/// The visible position is measured by pruning and projecting, and the left
/// share is found by bisection (at most 16 steps, to 1e-5), because pruning
/// and compaction have no closed form. Positions beyond what the floor
/// allows clamp to the nearest reachable one.
///
/// Does nothing when the tree is empty or a single pane, no split separates
/// the two groups, that split is on the other axis, or nothing visible
/// remains after pruning.
pub fn set_split_ratios_by_boundary(tree: &mut Option<LayoutNode>, mv: &BoundaryMove) -> bool {
    let Some(root @ LayoutNode::Split(_)) = tree.as_ref() else {
        return false;
    };
    let Some(lca) = find_boundary_lca(root, &mv.left_leaf_ids, &mv.right_leaf_ids) else {
        return false;
    };
    if lca.node.axis != mv.axis {
        return false;
    }
    let visible: HashSet<&str> = mv.visible_leaf_ids.iter().map(String::as_str).collect();
    let right: HashSet<&str> = mv.right_leaf_ids.iter().map(String::as_str).collect();

    let ratios: Vec<f64> = (0..lca.node.children.len())
        .map(|i| lca.node.ratio(i))
        .collect();
    let (left_index, right_index) = (lca.left_index, lca.right_index);
    let old_combined = ratios[left_index] + ratios[right_index];
    // Floor both sides; keeping the pair sum leaves hidden siblings alone.
    let lo = MIN_RATIO.min(old_combined / 2.0);
    let hi = old_combined - lo;
    let with_left = |left_share: f64| {
        let mut next = ratios.clone();
        next[left_index] = left_share;
        next[right_index] = old_combined - left_share;
        set_ratios_at(root, &lca.path, &next)
    };
    let measure =
        |left_share: f64| pruned_boundary(&with_left(left_share), &visible, &right, mv.axis);

    let (Some(p_lo), Some(p_hi)) = (measure(lo), measure(hi)) else {
        return false;
    };
    let (mut a, mut b) = (lo, hi);
    if mv.boundary <= p_lo {
        b = lo;
    } else if mv.boundary >= p_hi {
        a = hi;
    } else {
        // The visible position is monotone in the left share.
        for _ in 0..16 {
            if b - a <= 1e-5 {
                break;
            }
            let mid = f64::midpoint(a, b);
            let Some(position) = measure(mid) else {
                return false;
            };
            if position < mv.boundary {
                a = mid;
            } else {
                b = mid;
            }
        }
    }
    let next = with_left(f64::midpoint(a, b));
    *tree = Some(next);
    true
}

/// Along-axis start (0..1 of the grid) of the `right` group once `tree` is
/// pruned to `visible`. `None` when nothing visible remains or no `right`
/// leaf is visible.
fn pruned_boundary(
    tree: &LayoutNode,
    visible: &HashSet<&str>,
    right: &HashSet<&str>,
    axis: Axis,
) -> Option<f64> {
    let pruned = retain_leaves(tree, |id| visible.contains(id))?;
    project_to_rects(&pruned, LAYOUT_UNIT)
        .iter()
        .filter(|rect| right.contains(rect.id.as_str()))
        .map(|rect| match axis {
            Axis::Row => rect.x,
            Axis::Col => rect.y,
        })
        .min()
        .map(|start| f64::from(start) / f64::from(LAYOUT_UNIT))
}

/// The tree with every leaf for which `keep` is false removed, one at a time
/// in leaf order with [`remove_leaf`]. This is how the grid prunes the full
/// tree down to the panes of the active project and worktree; the result's
/// geometry is what the user sees. Returns the tree unchanged when every leaf
/// is kept and `None` when none is.
pub fn retain_leaves(tree: &LayoutNode, keep: impl Fn(&str) -> bool) -> Option<LayoutNode> {
    let mut pruned = tree.clone();
    for id in tree.leaf_ids() {
        if !keep(id) {
            pruned = remove_leaf(&pruned, id)?;
        }
    }
    Some(pruned)
}

/// Reset every split to even ratios ([`equalize_ratios`]). Does nothing on an
/// empty grid or a single pane.
pub fn equalize_all_ratios(tree: &mut Option<LayoutNode>) -> bool {
    let Some(root @ LayoutNode::Split(_)) = tree.as_ref() else {
        return false;
    };
    *tree = Some(equalize_ratios(root));
    true
}

/// Rebuild the tree as a near-square grid of its panes in reading order
/// ([`tile_leaves`]). Pane ids are kept; only the shape changes. The web
/// store uses [`TilePriority::Cols`]. Does nothing with fewer than two panes.
pub fn tile_all(tree: &mut Option<LayoutNode>, priority: TilePriority) -> bool {
    let Some(root) = tree.as_ref() else {
        return false;
    };
    let ids = root.leaf_ids();
    if ids.len() < 2 {
        return false;
    }
    let Some(next) = tile_leaves(&ids, priority) else {
        return false;
    };
    *tree = Some(next);
    true
}

/// Run [`compact`] over the tree. Idempotent. Does nothing on an empty grid.
pub fn compact_tree(tree: &mut Option<LayoutNode>) -> bool {
    let Some(root) = tree.as_ref() else {
        return false;
    };
    *tree = Some(compact(root));
    true
}

// ---- focus and keyboard ------------------------------------------------------

/// The pane after (`forward`) or before `current_id` in reading order,
/// wrapping around. `None` only for an empty tree.
///
/// With no current pane (or one not in the tree) the position counts as -1,
/// as in the web store's `cycleFocus`: forward gives the first pane and
/// backward the second-to-last (the last when there are at most two).
pub fn cycle_leaf(tree: &LayoutNode, current_id: Option<&str>, forward: bool) -> Option<String> {
    let ids = tree.leaf_ids();
    if ids.is_empty() {
        return None;
    }
    let len = ids.len() as isize;
    let current = current_id
        .and_then(|id| ids.iter().position(|&leaf| leaf == id))
        .map_or(-1, |i| i as isize);
    let next = if forward { current + 1 } else { current - 1 };
    Some(ids[next.rem_euclid(len) as usize].to_owned())
}

/// The pane nearest to `from_id` in `direction` (`Top` = up), or `None` when
/// `from_id` is not in the tree or nothing lies that way.
///
/// Candidates are panes whose centre is strictly on that side of the source
/// pane's centre. The best one minimizes the distance along the direction
/// plus twice the sideways offset, so a pane directly in line beats a closer
/// one off to the side (the tmux and i3 heuristic). Ties go to the earlier
/// pane in reading order.
pub fn neighbor_in_direction(
    tree: &LayoutNode,
    from_id: &str,
    direction: Direction,
) -> Option<String> {
    let rects = project_to_rects(tree, LAYOUT_UNIT);
    let from = rects.iter().find(|rect| rect.id == from_id)?;
    let (cx, cy) = center(from);
    let mut best: Option<(&PaneRect, f64)> = None;
    for rect in rects.iter().filter(|rect| rect.id != from_id) {
        let (ox, oy) = center(rect);
        let (primary, perpendicular) = match direction {
            Direction::Left => (cx - ox, (oy - cy).abs()),
            Direction::Right => (ox - cx, (oy - cy).abs()),
            Direction::Top => (cy - oy, (ox - cx).abs()),
            Direction::Bottom => (oy - cy, (ox - cx).abs()),
        };
        if primary <= 0.0 {
            continue;
        }
        let score = primary + perpendicular * 2.0;
        if best.is_none_or(|(_, best_score)| score < best_score) {
            best = Some((rect, score));
        }
    }
    best.map(|(rect, _)| rect.id.clone())
}

fn center(rect: &PaneRect) -> (f64, f64) {
    (
        f64::from(rect.x) + f64::from(rect.w) / 2.0,
        f64::from(rect.y) + f64::from(rect.h) / 2.0,
    )
}

/// Move pane `pane_id` one step in `direction` from the keyboard: next to its
/// neighbour that way ([`move_pane_to_edge`]), or, when it is already at
/// that edge of the grid, along the whole grid's edge
/// ([`move_pane_to_root_edge`]).
pub fn move_pane_directional(
    tree: &mut Option<LayoutNode>,
    pane_id: &str,
    direction: Direction,
) -> bool {
    let Some(root) = tree.as_ref() else {
        return false;
    };
    match neighbor_in_direction(root, pane_id, direction) {
        Some(neighbor) => move_pane_to_edge(tree, pane_id, &neighbor, direction),
        None => move_pane_to_root_edge(tree, pane_id, direction),
    }
}

/// Resize pane `pane_id` from the keyboard by moving one of its dividers by
/// `step` of the pair's combined extent. Right and bottom grow the pane, left
/// and top shrink it.
///
/// The divider is the one toward the pane's neighbour in `direction`, else
/// the one toward the opposite neighbour, else (when the pane has no
/// neighbour on that axis at all) one on the other axis. The move goes
/// through [`set_split_ratios_by_boundary`] with every leaf visible. The web
/// store's default `step` is 0.03.
///
/// Does nothing on an empty grid, a single pane, or a pane with no
/// neighbour.
pub fn nudge_divider(
    tree: &mut Option<LayoutNode>,
    pane_id: &str,
    direction: Direction,
    step: f64,
) -> bool {
    let Some(root @ LayoutNode::Split(_)) = tree.as_ref() else {
        return false;
    };
    let grow = matches!(direction, Direction::Right | Direction::Bottom);
    let near = |dir: Direction| neighbor_in_direction(root, pane_id, dir);
    let (neighbor, axis) = match near(direction).or_else(|| near(direction.opposite())) {
        Some(neighbor) => (Some(neighbor), direction.axis()),
        None => {
            let (first, second) = match direction.axis() {
                Axis::Row => (Direction::Top, Direction::Bottom),
                Axis::Col => (Direction::Left, Direction::Right),
            };
            (near(first).or_else(|| near(second)), first.axis())
        }
    };
    let Some(neighbor) = neighbor else {
        return false;
    };

    let rects = project_to_rects(root, LAYOUT_UNIT);
    let find = |id: &str| rects.iter().find(|rect| rect.id == id);
    let (Some(current), Some(other)) = (find(pane_id), find(&neighbor)) else {
        return false;
    };
    let start = |rect: &PaneRect| match axis {
        Axis::Row => rect.x,
        Axis::Col => rect.y,
    };
    let extent = |rect: &PaneRect| match axis {
        Axis::Row => rect.w,
        Axis::Col => rect.h,
    };
    let focused_is_low = start(current) < start(other);
    let (low, high) = if focused_is_low {
        (current, other)
    } else {
        (other, current)
    };
    let low_end = f64::from(start(low)) + f64::from(extent(low));
    let combined = f64::from(extent(low)) + f64::from(extent(high));
    if combined <= 0.0 {
        return false;
    }
    let toward_high = grow == focused_is_low;
    let sign = if toward_high { 1.0 } else { -1.0 };
    let boundary = (low_end + sign * step * combined) / f64::from(LAYOUT_UNIT);
    let mv = BoundaryMove {
        axis,
        left_leaf_ids: vec![low.id.clone()],
        right_leaf_ids: vec![high.id.clone()],
        visible_leaf_ids: root.leaf_ids().into_iter().map(str::to_owned).collect(),
        boundary,
    };
    set_split_ratios_by_boundary(tree, &mv)
}
