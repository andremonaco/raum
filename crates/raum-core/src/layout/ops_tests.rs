//! Tests for the store-level layout operations.
//!
//! Each test named after a `frontend/src/stores/runtimeLayoutStore.test.ts`
//! case ports the layout part of that case (the web store's `cells` are the
//! tree projected with `project_to_rects`). Pane content, focus, maximize and
//! undo assertions stay in the TypeScript suite. The tests at the end cover
//! behaviour the TypeScript suite does not.

use super::{
    Axis, BoundaryMove, Direction, LAYOUT_UNIT, LayoutNode, PaneRect, TilePriority, compact_tree,
    cycle_leaf, equalize_all_ratios, insert_pane_near_focus, move_pane_directional,
    move_pane_to_edge, move_pane_to_root_edge, neighbor_in_direction, nudge_divider,
    project_to_rects, remove_pane, retain_leaves, set_split_ratios, set_split_ratios_by_boundary,
    split_pane, swap_panes, tile_all, tree_from_cells,
};
use crate::agent::AgentKind;
use crate::config::ActiveLayoutCell;

type Tree = Option<LayoutNode>;

/// The web store's `cells` geometry: the tree projected on the layout grid.
fn rects(tree: Option<&LayoutNode>) -> Vec<PaneRect> {
    tree.map_or_else(Vec::new, |root| project_to_rects(root, LAYOUT_UNIT))
}

fn rect(tree: Option<&LayoutNode>, id: &str) -> PaneRect {
    rects(tree)
        .into_iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("no pane {id}"))
}

fn ids(tree: Option<&LayoutNode>) -> Vec<String> {
    rects(tree).into_iter().map(|r| r.id).collect()
}

fn sorted_ids(tree: Option<&LayoutNode>) -> Vec<String> {
    let mut out = ids(tree);
    out.sort();
    out
}

/// vitest `toBeCloseTo(expected, -1)`: within 5 units.
fn assert_near(actual: u32, expected: f64) {
    assert!(
        (f64::from(actual) - expected).abs() < 5.0,
        "expected {actual} to be within 5 of {expected}"
    );
}

/// `splitPane(first, null, "right")`, then each next pane right of the
/// previous one: a horizontal strip.
fn strip(panes: &[&str]) -> Tree {
    let mut tree = None;
    let mut previous: Option<&str> = None;
    for &pane in panes {
        assert!(split_pane(&mut tree, pane, previous, Direction::Right));
        previous = Some(pane);
    }
    tree
}

fn boundary(axis: Axis, left: &[&str], right: &[&str], visible: &[&str], at: f64) -> BoundaryMove {
    let owned = |list: &[&str]| -> Vec<String> { list.iter().map(|id| (*id).to_owned()).collect() };
    BoundaryMove {
        axis,
        left_leaf_ids: owned(left),
        right_leaf_ids: owned(right),
        visible_leaf_ids: owned(visible),
        boundary: at,
    }
}

fn cell(id: &str, geometry: [u32; 4], minimized: bool) -> ActiveLayoutCell {
    let [x, y, w, h] = geometry;
    ActiveLayoutCell {
        id: id.into(),
        x,
        y,
        w,
        h,
        kind: AgentKind::Shell,
        title: None,
        project_slug: None,
        worktree_id: None,
        active_tab_id: format!("tab-{id}"),
        tabs: Vec::new(),
        minimized,
    }
}

const HALF: u32 = LAYOUT_UNIT / 2;

// ---- runtimeLayoutStore (BSP) ------------------------------------------------

#[test]
fn set_runtime_layout_builds_a_tree_from_flat_cells() {
    let tree = tree_from_cells(&[
        cell("a", [0, 0, HALF, LAYOUT_UNIT], false),
        cell("b", [HALF, 0, HALF, LAYOUT_UNIT], false),
    ]);
    assert!(tree.is_some());
    assert_eq!(sorted_ids(tree.as_ref()), ["a", "b"]);
    assert_eq!(rect(tree.as_ref(), "b").x, HALF);
}

#[test]
fn split_pane_on_empty_tree_installs_root_leaf() {
    let mut tree = None;
    assert!(split_pane(&mut tree, "a", None, Direction::Right));
    assert_eq!(ids(tree.as_ref()), ["a"]);
    assert_eq!(rects(tree.as_ref())[0].w, LAYOUT_UNIT);
}

#[test]
fn split_pane_adjacent_grows_the_tree_without_disturbing_other_leaves() {
    let tree = strip(&["a", "b"]);
    assert_eq!(sorted_ids(tree.as_ref()), ["a", "b"]);
    // Both panes share the grid: widths sum to LAYOUT_UNIT.
    let total: u32 = rects(tree.as_ref()).iter().map(|r| r.w).sum();
    assert_eq!(total, LAYOUT_UNIT);
}

#[test]
fn remove_pane_collapses_the_tree() {
    let mut tree = strip(&["a", "b"]);
    assert!(remove_pane(&mut tree, "a"));
    assert_eq!(ids(tree.as_ref()), ["b"]);
    // The surviving pane gets the full grid back.
    assert_eq!(rects(tree.as_ref())[0].w, LAYOUT_UNIT);
}

#[test]
fn swap_panes_exchanges_content_without_changing_layout() {
    let mut tree = strip(&["a", "b"]);
    let before = rects(tree.as_ref());
    assert!(swap_panes(&mut tree, "a", "b"));
    let after = rects(tree.as_ref());
    assert_eq!(after.len(), before.len());
    for (was, now) in before.iter().zip(&after) {
        assert_eq!((now.x, now.w), (was.x, was.w));
        assert_ne!(now.id, was.id);
    }
}

#[test]
fn move_pane_to_edge_moves_a_pane_beside_another_without_losing_panes() {
    let mut tree = strip(&["a", "b", "c"]);
    assert!(move_pane_to_edge(&mut tree, "a", "c", Direction::Bottom));
    assert_eq!(sorted_ids(tree.as_ref()), ["a", "b", "c"]);
    // `a` now sits under `c`.
    let (pane_a, pane_c) = (rect(tree.as_ref(), "a"), rect(tree.as_ref(), "c"));
    assert_eq!(pane_a.x, pane_c.x);
    assert!(pane_a.y > pane_c.y);
}

#[test]
fn persists_an_empty_layout_when_the_last_pane_is_removed() {
    let mut tree = strip(&["a"]);
    assert!(remove_pane(&mut tree, "a"));
    assert_eq!(tree, None);
    assert!(rects(tree.as_ref()).is_empty());
}

#[test]
fn equalize_all_ratios_snaps_skewed_dividers_back_to_even_positions() {
    let mut tree = strip(&["a", "b"]);
    // Skew the divider heavily toward the left pane.
    assert!(set_split_ratios(&mut tree, &[], &[0.9, 0.1]));
    assert!(f64::from(rect(tree.as_ref(), "a").w) > f64::from(LAYOUT_UNIT) * 0.8);
    assert!(equalize_all_ratios(&mut tree));
    assert_near(rect(tree.as_ref(), "a").w, f64::from(HALF));
    assert_near(rect(tree.as_ref(), "b").w, f64::from(HALF));
}

#[test]
fn set_split_ratios_by_boundary_resizes_the_runtime_split_past_a_hidden_sibling() {
    // Runtime tree: row[a, b, c]. The pruned tree hides `b`, so the user sees
    // row[a, c]. Dragging the a|c divider must change a and c and leave b.
    let mut tree = strip(&["a", "b", "c"]);
    // Sequential splits halve slots: a = 0.5, b = 0.25, c = 0.25.
    let unit = f64::from(LAYOUT_UNIT);
    assert_near(rect(tree.as_ref(), "a").w, unit * 0.5);
    assert_near(rect(tree.as_ref(), "b").w, unit * 0.25);
    assert_near(rect(tree.as_ref(), "c").w, unit * 0.25);

    // Visible a and c share 0.75; the user drags their divider to 70 %.
    let mv = boundary(Axis::Row, &["a"], &["c"], &["a", "c"], 0.7);
    assert!(set_split_ratios_by_boundary(&mut tree, &mv));

    // b keeps its share: the user cannot see it.
    assert_near(rect(tree.as_ref(), "b").w, unit * 0.25);
    // a and c divide the remaining 0.75 as 0.7 : 0.3.
    assert_near(rect(tree.as_ref(), "a").w, unit * 0.75 * 0.7);
    assert_near(rect(tree.as_ref(), "c").w, unit * 0.75 * 0.3);
}

#[test]
fn set_split_ratios_by_boundary_lands_on_target_when_pruning_compacts_nested_splits() {
    // Runtime: row[a, col[row[b, c], x]] with `x` hidden. Pruning drops x,
    // collapses the col and merges the nested row into row[a, b, c], so the
    // a|b divider is not between runtime siblings.
    let mut tree = strip(&["a", "b"]);
    assert!(split_pane(&mut tree, "x", Some("b"), Direction::Bottom));
    assert!(split_pane(&mut tree, "c", Some("b"), Direction::Right));
    let unit = f64::from(LAYOUT_UNIT);
    assert_near(rect(tree.as_ref(), "b").w, unit * 0.25);

    // Drag the a|b boundary to 60 % of the grid.
    let mv = boundary(Axis::Row, &["a"], &["b"], &["a", "b", "c"], 0.6);
    assert!(set_split_ratios_by_boundary(&mut tree, &mv));
    // The boundary sits at 60 %; b and c share the remaining 40 %.
    assert_near(rect(tree.as_ref(), "a").w, unit * 0.6);
    assert_near(rect(tree.as_ref(), "b").x, unit * 0.6);
    assert_near(rect(tree.as_ref(), "b").w, unit * 0.2);
    assert_near(rect(tree.as_ref(), "c").w, unit * 0.2);
}

#[test]
fn set_split_ratios_by_boundary_is_a_no_op_for_missing_leaves_or_the_wrong_axis() {
    let mut tree = strip(&["a", "b"]);
    let before = tree.clone();

    // Wrong axis: the only split is a row.
    let wrong_axis = boundary(Axis::Col, &["a"], &["b"], &["a", "b"], 0.9);
    assert!(!set_split_ratios_by_boundary(&mut tree, &wrong_axis));
    assert_eq!(tree, before);

    // Unknown leaves.
    let ghost = boundary(Axis::Row, &["ghost"], &["b"], &["a", "b"], 0.9);
    assert!(!set_split_ratios_by_boundary(&mut tree, &ghost));
    assert_eq!(tree, before);
}

#[test]
fn equalize_all_ratios_is_a_safe_no_op_on_a_single_leaf_tree() {
    let mut tree = strip(&["a"]);
    assert!(!equalize_all_ratios(&mut tree));
    assert_eq!(ids(tree.as_ref()), ["a"]);
}

#[test]
fn tile_all_rebuilds_any_topology_into_a_near_square_grid() {
    // A strip of four panes becomes 2x2.
    let mut tree = strip(&["a", "b", "c", "d"]);
    assert!(tile_all(&mut tree, TilePriority::Cols));
    let all = rects(tree.as_ref());
    assert_eq!(all.len(), 4);
    for r in &all {
        assert_eq!((r.w, r.h), (HALF, HALF));
    }
}

#[test]
fn tile_all_is_a_no_op_on_a_single_leaf_tree() {
    let mut tree = strip(&["a"]);
    assert!(!tile_all(&mut tree, TilePriority::Cols));
    assert_eq!(ids(tree.as_ref()), ["a"]);
    assert_eq!(rects(tree.as_ref())[0].w, LAYOUT_UNIT);
}

#[test]
fn compact_tree_is_idempotent_on_a_healthy_tree() {
    let mut tree = strip(&["a", "b"]);
    let before = rects(tree.as_ref());
    assert!(compact_tree(&mut tree));
    assert_eq!(rects(tree.as_ref()), before);
}

#[test]
fn minimize_pane_removes_the_leaf_and_the_survivor_absorbs_the_space() {
    let mut tree = strip(&["a", "b"]);
    assert!(remove_pane(&mut tree, "a"));
    assert_eq!(ids(tree.as_ref()), ["b"]);
    assert_eq!(rects(tree.as_ref())[0].w, LAYOUT_UNIT);
}

#[test]
fn restore_pane_re_inserts_the_existing_pane_next_to_the_focused_one() {
    let mut tree = strip(&["a", "b"]);
    assert!(remove_pane(&mut tree, "a"));
    assert!(insert_pane_near_focus(&mut tree, "a", Some("b"), None));
    assert_eq!(sorted_ids(tree.as_ref()), ["a", "b"]);
}

#[test]
fn restore_pane_installs_the_pane_as_root_when_the_tree_is_empty() {
    let mut tree = strip(&["a"]);
    assert!(remove_pane(&mut tree, "a"));
    assert_eq!(tree, None);
    assert!(insert_pane_near_focus(&mut tree, "a", None, None));
    assert_eq!(ids(tree.as_ref()), ["a"]);
}

#[test]
fn detach_cell_tab_splits_the_new_pane_right_of_the_source() {
    let mut tree = strip(&["a"]);
    assert!(split_pane(&mut tree, "n", Some("a"), Direction::Right));
    assert_eq!(ids(tree.as_ref()), ["a", "n"]);
    assert!(rect(tree.as_ref(), "n").x > rect(tree.as_ref(), "a").x);
}

#[test]
fn set_runtime_layout_rehydrates_minimized_cells_off_tree() {
    let tree = tree_from_cells(&[
        cell("a", [0, 0, LAYOUT_UNIT, LAYOUT_UNIT], false),
        cell("b", [0, 0, 0, 0], true),
    ]);
    assert_eq!(ids(tree.as_ref()), ["a"]);
    assert_eq!(tree_from_cells(&[cell("b", [0, 0, 0, 0], true)]), None);
}

#[test]
fn cycle_focus_wraps_around_in_both_directions() {
    let tree = strip(&["a", "b", "c"]).unwrap();
    assert_eq!(cycle_leaf(&tree, Some("c"), true).as_deref(), Some("a"));
    assert_eq!(cycle_leaf(&tree, Some("a"), false).as_deref(), Some("c"));
    assert_eq!(cycle_leaf(&tree, Some("a"), true).as_deref(), Some("b"));
    // No current pane counts as position -1, as in the web store: forward
    // gives the first pane, backward (-2 mod 3) the second-to-last.
    assert_eq!(cycle_leaf(&tree, None, true).as_deref(), Some("a"));
    assert_eq!(cycle_leaf(&tree, None, false).as_deref(), Some("b"));
    assert_eq!(
        cycle_leaf(&LayoutNode::leaf("solo"), Some("solo"), false).as_deref(),
        Some("solo")
    );
}

// ---- layout undo (Contract B): layout half only ------------------------------

#[test]
fn undo_layout_spawn_split_places_the_new_pane_beside_the_focused_one() {
    // `splitFocusedOrRoot(a)`, focus a, `splitFocusedOrRoot(b)`.
    let mut tree = None;
    assert!(insert_pane_near_focus(&mut tree, "a", None, None));
    assert_eq!(ids(tree.as_ref()), ["a"]);
    assert!(insert_pane_near_focus(&mut tree, "b", Some("a"), None));
    assert_eq!(sorted_ids(tree.as_ref()), ["a", "b"]);
}

// ---- spatial keyboard primitives (Contract B) --------------------------------

#[test]
fn focus_by_direction_moves_to_the_nearest_pane_on_that_side() {
    let tree = strip(&["a", "b", "c"]).unwrap();
    assert_eq!(
        neighbor_in_direction(&tree, "a", Direction::Right).as_deref(),
        Some("b")
    );
    assert_eq!(
        neighbor_in_direction(&tree, "b", Direction::Right).as_deref(),
        Some("c")
    );
    // Nothing further right.
    assert_eq!(neighbor_in_direction(&tree, "c", Direction::Right), None);
    assert_eq!(
        neighbor_in_direction(&tree, "c", Direction::Left).as_deref(),
        Some("b")
    );
}

#[test]
fn focus_by_direction_is_a_no_op_with_no_focused_pane() {
    let tree = strip(&["a", "b"]).unwrap();
    assert_eq!(
        neighbor_in_direction(&tree, "ghost", Direction::Right),
        None
    );
}

#[test]
fn focus_by_direction_picks_vertically_across_a_split() {
    let mut tree = strip(&["a"]);
    assert!(split_pane(&mut tree, "b", Some("a"), Direction::Bottom));
    let tree = tree.unwrap();
    assert_eq!(
        neighbor_in_direction(&tree, "a", Direction::Bottom).as_deref(),
        Some("b")
    );
    assert_eq!(
        neighbor_in_direction(&tree, "b", Direction::Top).as_deref(),
        Some("a")
    );
}

#[test]
fn move_pane_directional_keeps_every_pane() {
    let mut tree = strip(&["a", "b", "c"]);
    assert!(move_pane_directional(&mut tree, "a", Direction::Right));
    assert_eq!(sorted_ids(tree.as_ref()), ["a", "b", "c"]);
    // `a` moved past its right neighbour.
    assert_eq!(ids(tree.as_ref()), ["b", "a", "c"]);
}

#[test]
fn nudge_focused_divider_grows_the_focused_pane_toward_its_neighbour() {
    let mut tree = strip(&["a", "b"]);
    let before = rect(tree.as_ref(), "a").w;
    assert!(nudge_divider(&mut tree, "a", Direction::Right, 0.1));
    assert!(rect(tree.as_ref(), "a").w > before);
    // The pair still fills the grid.
    let total: u32 = rects(tree.as_ref()).iter().map(|r| r.w).sum();
    assert_eq!(total, LAYOUT_UNIT);
}

#[test]
fn nudge_focused_divider_shrinks_the_focused_pane_when_pushed_inward() {
    let mut tree = strip(&["a", "b"]);
    let before = rect(tree.as_ref(), "a").w;
    assert!(nudge_divider(&mut tree, "a", Direction::Left, 0.1));
    assert!(rect(tree.as_ref(), "a").w < before);
}

#[test]
fn nudge_focused_divider_is_a_no_op_on_a_single_leaf_tree() {
    let mut tree = strip(&["a"]);
    assert!(!nudge_divider(&mut tree, "a", Direction::Right, 0.03));
    assert_eq!(rects(tree.as_ref())[0].w, LAYOUT_UNIT);
}

// ---- beyond the TypeScript suite ---------------------------------------------

#[test]
fn split_pane_falls_back_to_the_grid_edge_and_refuses_duplicate_ids() {
    let mut tree = strip(&["a", "b"]);
    // Unknown target: along the grid's bottom edge.
    assert!(split_pane(&mut tree, "c", Some("ghost"), Direction::Bottom));
    let pane_c = rect(tree.as_ref(), "c");
    assert_eq!((pane_c.x, pane_c.w), (0, LAYOUT_UNIT));
    // An id already in the tree would break leaf-id uniqueness.
    let before = tree.clone();
    assert!(!split_pane(&mut tree, "a", Some("b"), Direction::Right));
    assert!(!insert_pane_near_focus(&mut tree, "a", Some("b"), None));
    assert_eq!(tree, before);
}

#[test]
fn insert_pane_near_focus_honours_the_direction_hint_and_the_aspect_rule() {
    // The full grid is square in layout units: split below.
    let mut tree = strip(&["a"]);
    assert!(insert_pane_near_focus(&mut tree, "b", Some("a"), None));
    assert_eq!(rect(tree.as_ref(), "b").x, 0);
    assert_eq!(rect(tree.as_ref(), "b").y, HALF);
    // `b` is 10000 x 5000, more than 1.6 times as wide as tall: split right.
    assert!(insert_pane_near_focus(&mut tree, "c", Some("b"), None));
    assert_eq!(rect(tree.as_ref(), "c").y, rect(tree.as_ref(), "b").y);
    assert_eq!(rect(tree.as_ref(), "c").x, HALF);
    // An explicit hint wins; no usable focus goes to the grid edge.
    let mut tree = strip(&["a"]);
    assert!(insert_pane_near_focus(
        &mut tree,
        "b",
        Some("a"),
        Some(Direction::Right)
    ));
    assert_eq!(rect(tree.as_ref(), "b").x, HALF);
    assert!(insert_pane_near_focus(
        &mut tree,
        "c",
        Some("ghost"),
        Some(Direction::Top)
    ));
    assert_eq!(
        (rect(tree.as_ref(), "c").y, rect(tree.as_ref(), "c").w),
        (0, LAYOUT_UNIT)
    );
}

#[test]
fn moves_and_swaps_refuse_what_they_cannot_do() {
    let mut empty: Tree = None;
    assert!(!swap_panes(&mut empty, "a", "b"));
    assert!(!move_pane_to_edge(&mut empty, "a", "b", Direction::Left));
    assert!(!compact_tree(&mut empty));
    assert!(!remove_pane(&mut empty, "a"));

    let mut tree = strip(&["a", "b"]);
    let before = tree.clone();
    assert!(!swap_panes(&mut tree, "a", "a"));
    assert!(!swap_panes(&mut tree, "a", "ghost"));
    assert!(!move_pane_to_edge(&mut tree, "a", "a", Direction::Left));
    assert!(!move_pane_to_edge(&mut tree, "a", "ghost", Direction::Left));
    assert!(!remove_pane(&mut tree, "ghost"));
    assert_eq!(tree, before);

    let mut single = strip(&["a"]);
    assert!(!move_pane_to_root_edge(&mut single, "a", Direction::Left));
}

#[test]
fn move_pane_to_root_edge_spans_the_whole_grid_edge() {
    // row(a, col(b, c)); move c to the left edge of the whole grid.
    let mut tree = strip(&["a", "b"]);
    assert!(split_pane(&mut tree, "c", Some("b"), Direction::Bottom));
    assert!(move_pane_to_root_edge(&mut tree, "c", Direction::Left));
    assert_eq!(ids(tree.as_ref()), ["c", "a", "b"]);
    let pane_c = rect(tree.as_ref(), "c");
    assert_eq!((pane_c.x, pane_c.h), (0, LAYOUT_UNIT));
    // Keyboard move at the grid edge does the same.
    assert!(move_pane_directional(&mut tree, "b", Direction::Bottom));
    assert_eq!(rect(tree.as_ref(), "b").w, LAYOUT_UNIT);
}

#[test]
fn set_split_ratios_refuses_a_bad_path_or_ratio_count() {
    let mut tree = strip(&["a", "b"]);
    let before = tree.clone();
    assert!(!set_split_ratios(&mut tree, &[0], &[0.5, 0.5]));
    assert!(!set_split_ratios(&mut tree, &[], &[1.0]));
    assert!(!set_split_ratios(&mut tree, &[3, 1], &[0.5, 0.5]));
    assert_eq!(tree, before);
}

#[test]
fn set_split_ratios_by_boundary_clamps_to_the_minimum_share() {
    let mut tree = strip(&["a", "b"]);
    let mv = boundary(Axis::Row, &["a"], &["b"], &["a", "b"], 0.0);
    assert!(set_split_ratios_by_boundary(&mut tree, &mv));
    assert_near(rect(tree.as_ref(), "a").w, f64::from(LAYOUT_UNIT) * 0.05);
    let mv = boundary(Axis::Row, &["a"], &["b"], &["a", "b"], 1.0);
    assert!(set_split_ratios_by_boundary(&mut tree, &mv));
    assert_near(rect(tree.as_ref(), "b").w, f64::from(LAYOUT_UNIT) * 0.05);
}

#[test]
fn retain_leaves_prunes_like_the_grid_does() {
    // row(a, col(b, x)): hiding x leaves row(a, b) at the same split.
    let mut tree = strip(&["a", "b"]);
    assert!(split_pane(&mut tree, "x", Some("b"), Direction::Bottom));
    let root = tree.unwrap();
    let pruned = retain_leaves(&root, |id| id != "x").unwrap();
    assert_eq!(pruned.leaf_ids(), ["a", "b"]);
    assert_eq!(project_to_rects(&pruned, LAYOUT_UNIT)[1].h, LAYOUT_UNIT);
    // Keeping everything returns the tree untouched; keeping nothing, None.
    assert_eq!(retain_leaves(&root, |_| true), Some(root.clone()));
    assert_eq!(retain_leaves(&root, |_| false), None);
}
