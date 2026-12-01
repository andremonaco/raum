//! Tests for the tree primitives and projection.
//!
//! The first block ports `frontend/src/lib/layoutTree.test.ts` one for one,
//! in the same order and under the same names; the rest covers what the
//! TypeScript suite does not (serde shape, validation, dividers, malformed
//! input).

use super::{
    Axis, Direction, LAYOUT_UNIT, LayoutError, LayoutNode, MIN_RATIO, PaneRect, Split,
    TilePriority, build_from_rects, compact, dividers, equalize_ratios, find_boundary_lca,
    normalize_ratios, project_to_rects, remove_leaf, set_ratios_at, split_at_leaf, split_at_root,
    swap_leaves, tile_leaves,
};

fn leaf(id: &str) -> LayoutNode {
    LayoutNode::leaf(id)
}

fn split(axis: Axis, children: Vec<LayoutNode>) -> LayoutNode {
    LayoutNode::split(axis, children).expect("valid split")
}

fn split_with(axis: Axis, children: Vec<LayoutNode>, ratios: &[f64]) -> LayoutNode {
    LayoutNode::split_with_ratios(axis, children, ratios).expect("valid split")
}

fn as_split(node: &LayoutNode) -> &Split {
    node.as_split().expect("expected a split")
}

/// vitest `toBeCloseTo(expected, digits)`: `|actual - expected| < 10^-digits / 2`.
fn assert_close(actual: f64, expected: f64, digits: i32) {
    let tolerance = 10f64.powi(-digits) / 2.0;
    assert!(
        (actual - expected).abs() < tolerance,
        "expected {actual} to be within {tolerance} of {expected}"
    );
}

/// Element-wise `assert_close` to 12 digits, with equal lengths.
fn assert_all_close(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for (got, want) in actual.iter().zip(expected) {
        assert_close(*got, *want, 12);
    }
}

fn sum(values: &[f64]) -> f64 {
    values.iter().sum()
}

// ---- layoutTree: basics ------------------------------------------------------

#[test]
fn normalize_ratios_enforces_min_and_sums_to_1() {
    let r = normalize_ratios(&[0.01, 0.99]);
    assert!(r[0] >= MIN_RATIO - 1e-9);
    assert_close(r[0] + r[1], 1.0, 9);
}

#[test]
fn leaf_ids_yields_in_order_traversal() {
    let tree = split(
        Axis::Row,
        vec![
            leaf("a"),
            split(Axis::Col, vec![leaf("b"), leaf("c")]),
            leaf("d"),
        ],
    );
    assert_eq!(tree.leaf_ids(), ["a", "b", "c", "d"]);
}

#[test]
fn has_leaf_and_path_to_leaf_find_nested_leaves() {
    let tree = split(
        Axis::Row,
        vec![leaf("a"), split(Axis::Col, vec![leaf("b"), leaf("c")])],
    );
    assert!(tree.has_leaf("c"));
    assert!(!tree.has_leaf("zz"));
    assert_eq!(tree.path_to_leaf("c"), Some(vec![1, 1]));
    assert_eq!(tree.path_to_leaf("a"), Some(vec![0]));
}

// ---- splitAtLeaf -------------------------------------------------------------

#[test]
fn split_at_leaf_wraps_a_root_leaf_into_a_2_split() {
    let out = split_at_leaf(&leaf("a"), "a", Direction::Right, "b").unwrap();
    assert_eq!(as_split(&out).axis, Axis::Row);
    assert_eq!(out.leaf_ids(), ["a", "b"]);
}

#[test]
fn split_at_leaf_inserts_before_target_for_left_top() {
    let out = split_at_leaf(&leaf("a"), "a", Direction::Left, "b").unwrap();
    assert_eq!(out.leaf_ids(), ["b", "a"]);
    let out = split_at_leaf(&leaf("a"), "a", Direction::Top, "b").unwrap();
    assert_eq!(as_split(&out).axis, Axis::Col);
    assert_eq!(out.leaf_ids(), ["b", "a"]);
}

#[test]
fn split_at_leaf_extends_same_axis_parent_without_nesting() {
    let tree = split(Axis::Row, vec![leaf("a"), leaf("b")]);
    let out = split_at_leaf(&tree, "b", Direction::Right, "c").unwrap();
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Row);
    assert_eq!(root.children.len(), 3);
    assert_eq!(out.leaf_ids(), ["a", "b", "c"]);
    assert_close(sum(&root.ratios), 1.0, 2);
    // The target's half is shared between target and new leaf.
    assert_close(root.ratios[0], 0.5, 9);
    assert_close(root.ratios[1], 0.25, 9);
    assert_close(root.ratios[2], 0.25, 9);
}

#[test]
fn split_at_leaf_nests_when_parent_axis_differs() {
    let tree = split(Axis::Row, vec![leaf("a"), leaf("b")]);
    let out = split_at_leaf(&tree, "b", Direction::Bottom, "c").unwrap();
    // Root is still row; b is replaced by col(b, c).
    assert_eq!(out.leaf_ids(), ["a", "b", "c"]);
    let right = as_split(&as_split(&out).children[1]);
    assert_eq!(right.axis, Axis::Col);
}

#[test]
fn split_at_leaf_supports_the_o_u_i_layout_via_root_edge_drop() {
    // Build row(col(o, u), i).
    let tree = leaf("o");
    let tree = split_at_leaf(&tree, "o", Direction::Bottom, "u").unwrap();
    let tree = split_at_root(&tree, Direction::Right, "i");
    let root = as_split(&tree);
    assert_eq!(root.axis, Axis::Row);
    assert_eq!(root.children.len(), 2);
    let left = as_split(&root.children[0]);
    assert_eq!(left.axis, Axis::Col);
    assert_eq!(root.children[0].leaf_ids(), ["o", "u"]);
    assert_eq!(root.children[1], leaf("i"));
}

// ---- removeLeaf --------------------------------------------------------------

#[test]
fn remove_leaf_collapses_unary_parent() {
    let tree = split(Axis::Row, vec![leaf("a"), leaf("b")]);
    assert_eq!(remove_leaf(&tree, "b"), Some(leaf("a")));
}

#[test]
fn remove_leaf_normalizes_remaining_ratios() {
    let tree = split_with(
        Axis::Row,
        vec![leaf("a"), leaf("b"), leaf("c")],
        &[0.5, 0.25, 0.25],
    );
    let out = remove_leaf(&tree, "a").unwrap();
    let root = as_split(&out);
    assert_eq!(root.children.len(), 2);
    assert_close(sum(&root.ratios), 1.0, 2);
}

#[test]
fn remove_leaf_returns_none_when_emptying_tree() {
    assert_eq!(remove_leaf(&leaf("a"), "a"), None);
}

// ---- swapLeaves --------------------------------------------------------------

#[test]
fn swap_leaves_swaps_ids_without_changing_structure() {
    let tree = split(
        Axis::Row,
        vec![leaf("a"), split(Axis::Col, vec![leaf("b"), leaf("c")])],
    );
    let out = swap_leaves(&tree, "a", "c");
    assert_eq!(out.leaf_ids(), ["c", "b", "a"]);
    assert_eq!(as_split(&out).axis, Axis::Row);
}

// ---- compact -----------------------------------------------------------------

#[test]
fn compact_merges_same_axis_nested_splits() {
    let nested = LayoutNode::Split(Split {
        axis: Axis::Row,
        ratios: vec![0.5, 0.5],
        children: vec![
            LayoutNode::Split(Split {
                axis: Axis::Row,
                ratios: vec![0.5, 0.5],
                children: vec![leaf("a"), leaf("b")],
            }),
            leaf("c"),
        ],
    });
    let out = compact(&nested);
    let root = as_split(&out);
    assert_eq!(root.children.len(), 3);
    assert_eq!(out.leaf_ids(), ["a", "b", "c"]);
    // a = 0.5 * 0.5, b = 0.5 * 0.5, c = 0.5
    assert_close(root.ratios[0], 0.25, 2);
    assert_close(root.ratios[1], 0.25, 2);
    assert_close(root.ratios[2], 0.5, 2);
}

#[test]
fn compact_collapses_unary_split() {
    let unary = LayoutNode::Split(Split {
        axis: Axis::Row,
        ratios: vec![1.0],
        children: vec![leaf("a")],
    });
    assert_eq!(compact(&unary), leaf("a"));
}

// ---- equalizeRatios ----------------------------------------------------------

#[test]
fn equalize_ratios_leaves_a_bare_leaf_untouched() {
    assert_eq!(equalize_ratios(&leaf("a")), leaf("a"));
}

#[test]
fn equalize_ratios_resets_a_skewed_binary_split_to_50_50() {
    let tree = split_with(Axis::Row, vec![leaf("a"), leaf("b")], &[0.9, 0.1]);
    let out = equalize_ratios(&tree);
    let root = as_split(&out);
    assert_close(root.ratios[0], 0.5, 2);
    assert_close(root.ratios[1], 0.5, 2);
    assert_eq!(out.leaf_ids(), ["a", "b"]);
}

#[test]
fn equalize_ratios_equalizes_nested_splits_recursively() {
    let tree = split_with(
        Axis::Row,
        vec![
            split_with(Axis::Col, vec![leaf("a"), leaf("b")], &[0.8, 0.2]),
            leaf("c"),
        ],
        &[0.3, 0.7],
    );
    let out = equalize_ratios(&tree);
    let root = as_split(&out);
    assert!(root.ratios.iter().all(|r| (r - 0.5).abs() < 1e-9));
    let left = as_split(&root.children[0]);
    assert!(left.ratios.iter().all(|r| (r - 0.5).abs() < 1e-9));
}

#[test]
fn equalize_ratios_equalizes_n_ary_splits() {
    let tree = split_with(
        Axis::Row,
        vec![leaf("a"), leaf("b"), leaf("c"), leaf("d")],
        &[0.1, 0.2, 0.3, 0.4],
    );
    let out = equalize_ratios(&tree);
    assert!(
        as_split(&out)
            .ratios
            .iter()
            .all(|r| (r - 0.25).abs() < 1e-9)
    );
}

#[test]
fn equalize_ratios_preserves_split_axes_and_child_order() {
    let tree = split_with(
        Axis::Row,
        vec![
            split(Axis::Col, vec![leaf("a"), leaf("b")]),
            split(Axis::Col, vec![leaf("c"), leaf("d"), leaf("e")]),
        ],
        &[0.3, 0.7],
    );
    let out = equalize_ratios(&tree);
    assert_eq!(out.leaf_ids(), ["a", "b", "c", "d", "e"]);
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Row);
    assert_eq!(as_split(&root.children[0]).axis, Axis::Col);
    assert_eq!(as_split(&root.children[1]).axis, Axis::Col);
}

// ---- tileLeaves --------------------------------------------------------------

#[test]
fn tile_leaves_returns_none_for_an_empty_id_list() {
    assert_eq!(tile_leaves::<&str>(&[], TilePriority::Cols), None);
}

#[test]
fn tile_leaves_returns_a_single_leaf_for_n_1() {
    assert_eq!(tile_leaves(&["a"], TilePriority::Cols), Some(leaf("a")));
}

#[test]
fn tile_leaves_returns_a_2_child_row_split_for_n_2() {
    let out = tile_leaves(&["a", "b"], TilePriority::Cols).unwrap();
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Row);
    assert_close(root.ratios[0], 0.5, 2);
    assert_eq!(out.leaf_ids(), ["a", "b"]);
}

#[test]
fn tile_leaves_tiles_4_leaves_into_a_2x2_grid() {
    let out = tile_leaves(&["a", "b", "c", "d"], TilePriority::Cols).unwrap();
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Col);
    assert_eq!(root.children.len(), 2);
    for row in &root.children {
        let row = as_split(row);
        assert_eq!(row.axis, Axis::Row);
        assert_eq!(row.children.len(), 2);
    }
    assert_eq!(out.leaf_ids(), ["a", "b", "c", "d"]);
}

#[test]
fn tile_leaves_tiles_5_leaves_into_a_3_plus_2_layout() {
    let out = tile_leaves(&["a", "b", "c", "d", "e"], TilePriority::Cols).unwrap();
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Col);
    assert_eq!(root.children.len(), 2);
    assert_eq!(out.leaf_ids(), ["a", "b", "c", "d", "e"]);
    assert_eq!(as_split(&root.children[0]).children.len(), 3);
    assert_eq!(as_split(&root.children[1]).children.len(), 2);
}

#[test]
fn tile_leaves_tiles_9_leaves_into_a_3x3_grid() {
    let ids = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    let out = tile_leaves(&ids, TilePriority::Cols).unwrap();
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Col);
    assert_eq!(root.children.len(), 3);
    for row in &root.children {
        assert_eq!(as_split(row).children.len(), 3);
    }
    assert_eq!(out.leaf_ids(), ids);
}

#[test]
fn tile_leaves_handles_a_lone_trailing_leaf_as_a_bottom_band_n_7() {
    let ids = ["a", "b", "c", "d", "e", "f", "g"];
    let out = tile_leaves(&ids, TilePriority::Cols).unwrap();
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Col);
    // cols = ceil(sqrt(7)) = 3, rows = ceil(7 / 3) = 3: rows of 3, 3, 1.
    assert_eq!(root.children.len(), 3);
    assert_eq!(root.children[2], leaf("g"));
    assert_eq!(out.leaf_ids(), ids);
}

// ---- tileLeaves with priority: rows ------------------------------------------

#[test]
fn tile_leaves_rows_n_4_is_2x2() {
    let out = tile_leaves(&["a", "b", "c", "d"], TilePriority::Rows).unwrap();
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Col);
    assert_eq!(root.children.len(), 2);
    for row in &root.children {
        assert_eq!(as_split(row).children.len(), 2);
    }
}

#[test]
fn tile_leaves_rows_n_5_is_2_2_1_with_full_width_tail() {
    let out = tile_leaves(&["a", "b", "c", "d", "e"], TilePriority::Rows).unwrap();
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Col);
    assert_eq!(root.children.len(), 3);
    assert_eq!(as_split(&root.children[0]).children.len(), 2);
    assert_eq!(as_split(&root.children[1]).children.len(), 2);
    assert_eq!(root.children[2], leaf("e"));
    assert_eq!(out.leaf_ids(), ["a", "b", "c", "d", "e"]);
}

#[test]
fn tile_leaves_rows_n_9_is_3x3() {
    let ids = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    let out = tile_leaves(&ids, TilePriority::Rows).unwrap();
    let root = as_split(&out);
    assert_eq!(root.children.len(), 3);
    for row in &root.children {
        assert_eq!(as_split(row).children.len(), 3);
    }
}

#[test]
fn tile_leaves_rows_n_10_is_3_3_3_1_with_full_width_tail() {
    let ids = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
    let out = tile_leaves(&ids, TilePriority::Rows).unwrap();
    let root = as_split(&out);
    assert_eq!(root.children.len(), 4);
    assert_eq!(root.children[3], leaf("j"));
}

// ---- projection round-trip ---------------------------------------------------

fn rect_key(rect: &PaneRect) -> String {
    format!("{}:{},{},{},{}", rect.id, rect.x, rect.y, rect.w, rect.h)
}

#[test]
fn projection_rects_reconstruct_to_an_equivalent_tree() {
    let tree = split_with(
        Axis::Row,
        vec![
            split_with(Axis::Col, vec![leaf("o"), leaf("u")], &[0.4, 0.6]),
            leaf("i"),
        ],
        &[0.35, 0.65],
    );
    let rects = project_to_rects(&tree, LAYOUT_UNIT);
    let rebuilt = build_from_rects(&rects, LAYOUT_UNIT).unwrap();
    assert_eq!(rebuilt.leaf_ids(), tree.leaf_ids());
    let rects2 = project_to_rects(&rebuilt, LAYOUT_UNIT);
    // Same rectangles regardless of axis-labelling drift in the rebuilt tree.
    let mut expected: Vec<String> = rects.iter().map(rect_key).collect();
    let mut actual: Vec<String> = rects2.iter().map(rect_key).collect();
    expected.sort();
    actual.sort();
    assert_eq!(actual, expected);
}

#[test]
fn projection_tolerates_1_unit_rounding_seams_instead_of_falling_back_to_banding() {
    // Independently rounded edges: `a` ends at 2482 while `b` starts at 2481,
    // and `c`/`d` in the bottom band share the same kind of seam.
    let rect = |id: &str, x, y, w, h| PaneRect {
        id: id.into(),
        x,
        y,
        w,
        h,
    };
    let rects = [
        rect("a", 0, 0, 2482, 5000),
        rect("b", 2481, 0, 7519, 5000),
        rect("c", 0, 5000, 3001, 5000),
        rect("d", 3000, 5000, 7000, 5000),
    ];
    let rebuilt = build_from_rects(&rects, LAYOUT_UNIT).unwrap();
    let back = project_to_rects(&rebuilt, LAYOUT_UNIT);
    for want in &rects {
        let got = back.iter().find(|g| g.id == want.id).unwrap();
        assert!(got.x.abs_diff(want.x) <= 2, "{got:?} vs {want:?}");
        assert!(got.y.abs_diff(want.y) <= 2, "{got:?} vs {want:?}");
        assert!(got.w.abs_diff(want.w) <= 2, "{got:?} vs {want:?}");
        assert!(got.h.abs_diff(want.h) <= 2, "{got:?} vs {want:?}");
    }
}

// ---- beyond the TypeScript suite ---------------------------------------------

#[test]
fn split_constructors_reject_too_few_children_and_mismatched_ratios() {
    assert_eq!(
        LayoutNode::split(Axis::Row, vec![leaf("a")]),
        Err(LayoutError::TooFewChildren {
            path: vec![],
            count: 1
        })
    );
    assert_eq!(
        LayoutNode::split_with_ratios(Axis::Row, vec![leaf("a"), leaf("b")], &[1.0]),
        Err(LayoutError::RatioCountMismatch {
            path: vec![],
            children: 2,
            ratios: 1
        })
    );
}

#[test]
fn normalize_ratios_handles_degenerate_input() {
    assert!(normalize_ratios(&[]).is_empty());
    assert_all_close(&normalize_ratios(&[0.0, 0.0]), &[0.5, 0.5]);
    assert_all_close(
        &normalize_ratios(&[-1.0, f64::NAN, f64::INFINITY, 0.0]),
        &[0.25; 4],
    );
    // 20 entries cannot all reach MIN_RATIO: even split.
    let many = normalize_ratios(&[1.0; 19].iter().copied().chain([100.0]).collect::<Vec<_>>());
    assert!(many.iter().all(|r| (r - 0.05).abs() < 1e-12));
    // Scaling does not matter.
    let scaled = normalize_ratios(&[2.0, 6.0]);
    assert_close(scaled[0], 0.25, 12);
    assert_close(scaled[1], 0.75, 12);
}

#[test]
fn layout_node_serializes_to_the_typescript_shape() {
    let tree = split(
        Axis::Row,
        vec![leaf("a"), split(Axis::Col, vec![leaf("b"), leaf("c")])],
    );
    let json = serde_json::to_value(&tree).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "kind": "split",
            "axis": "row",
            "ratios": [0.5, 0.5],
            "children": [
                { "kind": "leaf", "id": "a" },
                {
                    "kind": "split",
                    "axis": "col",
                    "ratios": [0.5, 0.5],
                    "children": [{ "kind": "leaf", "id": "b" }, { "kind": "leaf", "id": "c" }]
                }
            ]
        })
    );
    let back: LayoutNode = serde_json::from_value(json).unwrap();
    assert_eq!(back, tree);
    // Unknown keys from a newer peer are ignored.
    let extra: LayoutNode =
        serde_json::from_str(r#"{"kind":"leaf","id":"x","title":"ignored"}"#).unwrap();
    assert_eq!(extra, leaf("x"));
    assert_eq!(
        serde_json::to_string(&Direction::Bottom).unwrap(),
        r#""bottom""#
    );
    assert_eq!(
        serde_json::to_string(&TilePriority::Rows).unwrap(),
        r#""rows""#
    );
}

#[test]
fn validate_accepts_mutator_output_and_rejects_broken_trees() {
    let tree = split_at_leaf(&leaf("a"), "a", Direction::Right, "b").unwrap();
    let tree = split_at_leaf(&tree, "b", Direction::Bottom, "c").unwrap();
    let tree = split_at_root(&tree, Direction::Left, "d");
    assert_eq!(tree.validate(), Ok(()));
    assert_eq!(equalize_ratios(&tree).validate(), Ok(()));
    let ids: Vec<String> = (0..25).map(|i| format!("p{i}")).collect();
    let wide = LayoutNode::split(Axis::Row, ids.iter().map(LayoutNode::leaf).collect()).unwrap();
    assert_eq!(
        wide.validate(),
        Ok(()),
        "1/n shares are fine past 20 children"
    );

    let duplicate = split(Axis::Row, vec![leaf("a"), leaf("a")]);
    assert_eq!(
        duplicate.validate(),
        Err(LayoutError::DuplicateLeaf("a".into()))
    );
    let short = LayoutNode::Split(Split {
        axis: Axis::Row,
        ratios: vec![0.5, 0.5],
        children: vec![
            leaf("a"),
            LayoutNode::Split(Split {
                axis: Axis::Col,
                ratios: vec![1.0],
                children: vec![leaf("b")],
            }),
        ],
    });
    assert_eq!(
        short.validate(),
        Err(LayoutError::TooFewChildren {
            path: vec![1],
            count: 1
        })
    );
    let skewed = LayoutNode::Split(Split {
        axis: Axis::Row,
        ratios: vec![0.99, 0.01],
        children: vec![leaf("a"), leaf("b")],
    });
    assert_eq!(
        skewed.validate(),
        Err(LayoutError::InvalidRatios { path: vec![] })
    );
}

#[test]
fn split_at_leaf_returns_none_for_an_unknown_target() {
    let tree = split(Axis::Row, vec![leaf("a"), leaf("b")]);
    assert_eq!(split_at_leaf(&tree, "ghost", Direction::Right, "c"), None);
}

#[test]
fn split_at_root_extends_a_matching_root_with_a_1_over_n_plus_1_share() {
    let tree = split(Axis::Row, vec![leaf("a"), leaf("b")]);
    let out = split_at_root(&tree, Direction::Left, "c");
    let root = as_split(&out);
    assert_eq!(out.leaf_ids(), ["c", "a", "b"]);
    for ratio in &root.ratios {
        assert_close(*ratio, 1.0 / 3.0, 12);
    }
    // A root on the other axis is wrapped instead.
    let out = split_at_root(&tree, Direction::Bottom, "c");
    let root = as_split(&out);
    assert_eq!(root.axis, Axis::Col);
    assert_eq!(root.children[0], tree);
    assert_eq!(root.children[1], leaf("c"));
}

#[test]
fn set_ratios_at_replaces_only_the_addressed_split() {
    let tree = split(
        Axis::Row,
        vec![leaf("a"), split(Axis::Col, vec![leaf("b"), leaf("c")])],
    );
    let out = set_ratios_at(&tree, &[1], &[3.0, 1.0]);
    let root = as_split(&out);
    assert_all_close(&root.ratios, &[0.5, 0.5]);
    let inner = as_split(&root.children[1]);
    assert_close(inner.ratios[0], 0.75, 12);
    assert_close(inner.ratios[1], 0.25, 12);
    // A path to a leaf, past the end, or the wrong ratio count changes nothing.
    assert_eq!(set_ratios_at(&tree, &[0], &[0.5, 0.5]), tree);
    assert_eq!(set_ratios_at(&tree, &[7], &[0.5, 0.5]), tree);
    assert_eq!(set_ratios_at(&tree, &[1], &[1.0]), tree);
}

#[test]
fn find_boundary_lca_finds_the_split_that_separates_two_groups() {
    // row(a, col(row(b, c), x))
    let tree = split(
        Axis::Row,
        vec![
            leaf("a"),
            split(
                Axis::Col,
                vec![split(Axis::Row, vec![leaf("b"), leaf("c")]), leaf("x")],
            ),
        ],
    );
    let lca = find_boundary_lca(&tree, &["a"], &["b", "c"]).unwrap();
    assert!(lca.path.is_empty());
    assert_eq!((lca.left_index, lca.right_index), (0, 1));
    let lca = find_boundary_lca(&tree, &["b"], &["c"]).unwrap();
    assert_eq!(lca.path, [1, 0]);
    assert_eq!((lca.left_index, lca.right_index), (0, 1));
    assert_eq!(lca.node.axis, Axis::Row);
    let lca = find_boundary_lca(&tree, &["b", "c"], &["x"]).unwrap();
    assert_eq!(lca.path, [1]);
    assert_eq!(lca.node.axis, Axis::Col);
    // An empty group, or a group with no leaf in the tree.
    assert!(find_boundary_lca::<&str>(&tree, &[], &["b"]).is_none());
    assert!(find_boundary_lca(&tree, &["ghost"], &["b"]).is_none());
    // A group split across two children of the deciding split.
    let flat = split(Axis::Row, vec![leaf("a"), leaf("b"), leaf("c")]);
    assert!(find_boundary_lca(&flat, &["a", "c"], &["b"]).is_none());
}

#[test]
fn dividers_lists_every_boundary_in_pre_order() {
    let tree = split_with(
        Axis::Row,
        vec![split(Axis::Col, vec![leaf("a"), leaf("b")]), leaf("c")],
        &[0.4, 0.6],
    );
    let found = dividers(&tree, LAYOUT_UNIT);
    assert_eq!(found.len(), 2);

    let outer = &found[0];
    assert_eq!(outer.id, "row:a,b|c");
    assert_eq!((outer.axis, outer.index), (Axis::Row, 0));
    assert!(outer.path.is_empty());
    assert_close(outer.line.x, 4000.0, 6);
    assert_close(outer.line.w, 0.0, 6);
    assert_close(outer.line.h, 10_000.0, 6);
    assert_close(outer.pair_start, 0.0, 6);
    assert_close(outer.pair_end, 10_000.0, 6);
    assert_close(outer.parent_along, 10_000.0, 6);
    assert_eq!(outer.left_leaf_ids, ["a", "b"]);
    assert_eq!(outer.right_leaf_ids, ["c"]);

    let inner = &found[1];
    assert_eq!(inner.id, "col:a|b");
    assert_eq!((inner.axis, inner.index), (Axis::Col, 0));
    assert_eq!(inner.path, [0]);
    assert_close(inner.line.y, 5000.0, 6);
    assert_close(inner.line.w, 4000.0, 6);
    assert_close(inner.line.h, 0.0, 6);
    assert_close(inner.parent_along, 10_000.0, 6);

    assert!(dividers(&leaf("a"), LAYOUT_UNIT).is_empty());
    let json = serde_json::to_value(outer).unwrap();
    assert!(json.get("leftLeafIds").is_some() && json.get("pairStart").is_some());
}

#[test]
fn malformed_trees_do_not_panic() {
    // Fewer ratios than children: the missing share counts as 0.
    let short = LayoutNode::Split(Split {
        axis: Axis::Row,
        ratios: vec![1.0],
        children: vec![leaf("a"), leaf("b"), leaf("c")],
    });
    let rects = project_to_rects(&short, LAYOUT_UNIT);
    assert_eq!(rects.len(), 3);
    assert_eq!(rects[0].w, LAYOUT_UNIT);
    let fixed = compact(&short);
    assert_eq!(fixed.validate(), Ok(()));
    assert!(remove_leaf(&short, "b").is_some());
    assert!(split_at_leaf(&short, "c", Direction::Right, "d").is_some());
    assert!(split_at_leaf(&short, "c", Direction::Top, "d").is_some());
    let _ = split_at_root(&short, Direction::Right, "d");
    let _ = dividers(&short, LAYOUT_UNIT);
    // An empty split.
    let empty = LayoutNode::Split(Split {
        axis: Axis::Col,
        ratios: vec![],
        children: vec![],
    });
    assert!(project_to_rects(&empty, LAYOUT_UNIT).is_empty());
    assert_eq!(remove_leaf(&empty, "a"), None);
}

#[test]
fn build_from_rects_bands_rects_without_a_guillotine_cut() {
    // A pinwheel: no straight line separates these four rectangles.
    let rect = |id: &str, x, y, w, h| PaneRect {
        id: id.into(),
        x,
        y,
        w,
        h,
    };
    let rects = [
        rect("a", 0, 0, 6000, 4000),
        rect("b", 6000, 0, 4000, 6000),
        rect("c", 4000, 6000, 6000, 4000),
        rect("d", 0, 4000, 4000, 6000),
    ];
    let tree = build_from_rects(&rects, LAYOUT_UNIT).unwrap();
    let mut ids = tree.leaf_ids();
    ids.sort_unstable();
    assert_eq!(ids, ["a", "b", "c", "d"]);
    assert_eq!(build_from_rects(&[], LAYOUT_UNIT), None);
    assert_eq!(build_from_rects(&rects[..1], LAYOUT_UNIT), Some(leaf("a")));
}
