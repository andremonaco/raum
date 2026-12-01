//! The terminal grid's split-tree layout model.
//!
//! The grid is an n-ary split tree: every [`Leaf`] is a pane, every [`Split`]
//! lays two or more children along one [`Axis`] with ratios that sum to 1.
//! The shape always fills the grid exactly and expresses any arrangement of
//! nested rows and columns.
//!
//! This is a Rust port of the web grid's model, kept operation for operation
//! with it so the backend can take over ownership of the layout later:
//!
//! | TypeScript | Rust |
//! | --- | --- |
//! | `frontend/src/lib/layoutTree.ts` | `tree.rs` (types, primitives), `geometry.rs` (projection) |
//! | `divider-layer.tsx` divider walk | [`dividers`] in `geometry.rs` |
//! | pure layout ops in `runtimeLayoutStore.ts` | `ops.rs` |
//!
//! Everything here is pure: no I/O, no Tauri, no global state. The tree
//! primitives ([`split_at_leaf`], [`compact`], [`project_to_rects`], …) return
//! new values and never mutate their input. The store-level operations
//! ([`split_pane`], [`move_pane_to_edge`], [`set_split_ratios_by_boundary`],
//! …) update a `&mut Option<LayoutNode>` tree slot (`None` = empty grid) and
//! return whether they replaced it.
//!
//! Geometry is in layout units: the grid is a [`LAYOUT_UNIT`] × `LAYOUT_UNIT`
//! square (10 000 on each axis) whatever the window's shape, the scale the
//! persisted `state/active-layout.toml` cells use. The layout tree itself is
//! not persisted; [`tree_from_cells`] rebuilds it from those cells.

mod geometry;
mod ops;
mod tree;

#[cfg(test)]
mod ops_tests;
#[cfg(test)]
mod tree_tests;

pub use geometry::{
    Divider, LAYOUT_UNIT, PaneRect, UnitRect, build_from_rects, dividers, project_to_rects,
    tree_from_cells,
};
pub use ops::{
    BoundaryMove, compact_tree, cycle_leaf, equalize_all_ratios, insert_pane_near_focus,
    move_pane_directional, move_pane_to_edge, move_pane_to_root_edge, neighbor_in_direction,
    nudge_divider, remove_pane, retain_leaves, set_split_ratios, set_split_ratios_by_boundary,
    split_pane, swap_panes, tile_all,
};
pub use tree::{
    Axis, BoundaryLca, Direction, LayoutNode, Leaf, MIN_RATIO, Split, TilePriority, compact,
    equalize_ratios, even_ratios, find_boundary_lca, normalize_ratios, remove_leaf, set_ratios_at,
    split_at_leaf, split_at_root, swap_leaves, tile_leaves,
};

/// Why a split could not be built, or why a tree breaks the invariants
/// [`LayoutNode::validate`] checks. `path` is the child-index path from the
/// root to the offending split (empty for the root or a fresh split).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("split at {path:?} has {count} children; a split needs at least 2")]
    TooFewChildren { path: Vec<usize>, count: usize },
    #[error("split at {path:?} has {children} children but {ratios} ratios")]
    RatioCountMismatch {
        path: Vec<usize>,
        children: usize,
        ratios: usize,
    },
    #[error(
        "split at {path:?} has ratios that are not finite, fall below the minimum, \
         or do not sum to 1"
    )]
    InvalidRatios { path: Vec<usize> },
    #[error("leaf id {0:?} appears more than once")]
    DuplicateLeaf(String),
}
