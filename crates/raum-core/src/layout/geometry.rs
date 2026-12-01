//! Projection between the split tree and rectangles in layout units.
//!
//! Port of the projection half of `frontend/src/lib/layoutTree.ts`
//! (`projectToRects`, `buildFromRects`) plus the divider walk from
//! `frontend/src/components/divider-layer.tsx`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::tree::{Axis, LayoutNode, Split, normalize_ratios};
use crate::config::ActiveLayoutCell;

/// Extent of the layout grid on both axes. Pane rectangles live on a
/// `LAYOUT_UNIT` × `LAYOUT_UNIT` square regardless of the window's shape; the
/// persisted `state/active-layout.toml` cells use the same scale.
pub const LAYOUT_UNIT: u32 = 10_000;

/// Edge slack, in layout units, when [`build_from_rects`] looks for a cut.
/// [`project_to_rects`] rounds every edge on its own, so a saved layout can
/// have a right edge at 482 next to a left edge at 481.
const CUT_SLACK: f64 = 2.0;

/// A pane's rectangle in layout units. Field names match
/// [`ActiveLayoutCell`]'s geometry (`id`, `x`, `y`, `w`, `h`). This is the
/// TypeScript `Rect`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PaneRect {
    pub id: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl From<&ActiveLayoutCell> for PaneRect {
    fn from(cell: &ActiveLayoutCell) -> Self {
        Self {
            id: cell.id.clone(),
            x: cell.x,
            y: cell.y,
            w: cell.w,
            h: cell.h,
        }
    }
}

/// An unrounded rectangle in layout units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UnitRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl UnitRect {
    fn square(unit: u32) -> Self {
        let side = f64::from(unit);
        Self {
            x: 0.0,
            y: 0.0,
            w: side,
            h: side,
        }
    }
}

/// The rectangles of a split's children inside `frame`, in child order.
/// Shared by projection and the divider walk so both place children with the
/// same arithmetic.
fn child_frames(split: &Split, frame: UnitRect) -> Vec<UnitRect> {
    let mut offset = 0.0;
    (0..split.children.len())
        .map(|i| {
            let ratio = split.ratio(i);
            let child = match split.axis {
                Axis::Row => {
                    let w = frame.w * ratio;
                    UnitRect {
                        x: frame.x + offset,
                        y: frame.y,
                        w,
                        h: frame.h,
                    }
                }
                Axis::Col => {
                    let h = frame.h * ratio;
                    UnitRect {
                        x: frame.x,
                        y: frame.y + offset,
                        w: frame.w,
                        h,
                    }
                }
            };
            offset += match split.axis {
                Axis::Row => child.w,
                Axis::Col => child.h,
            };
            child
        })
        .collect()
}

/// Project the tree onto a `unit` × `unit` square: one rectangle per leaf, in
/// in-order traversal.
///
/// The rectangles tile the square with no gaps or overlaps up to rounding:
/// each edge is rounded to the nearest integer on its own, so neighbours can
/// overlap or gap by one unit. Width and height are at least 1.
pub fn project_to_rects(root: &LayoutNode, unit: u32) -> Vec<PaneRect> {
    fn visit(node: &LayoutNode, frame: UnitRect, out: &mut Vec<PaneRect>) {
        match node {
            LayoutNode::Leaf(leaf) => out.push(PaneRect {
                id: leaf.id.clone(),
                // Coordinates are never negative, where `f64::round` and JS
                // `Math.round` agree.
                x: frame.x.round() as u32,
                y: frame.y.round() as u32,
                w: (frame.w.round() as u32).max(1),
                h: (frame.h.round() as u32).max(1),
            }),
            LayoutNode::Split(split) => {
                for (child, child_frame) in split.children.iter().zip(child_frames(split, frame)) {
                    visit(child, child_frame, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    visit(root, UnitRect::square(unit), &mut out);
    out
}

/// Rebuild a tree from pane rectangles on a `unit` × `unit` square.
///
/// Recursively finds a guillotine cut (a vertical line tried first, then a
/// horizontal one) that splits the rectangles into two non-empty groups,
/// tolerating the one-unit seams [`project_to_rects`] can leave. For
/// rectangles that came from a tree, projecting the result gives back the
/// same rectangles within a couple of units. The rebuilt tree only has
/// two-child splits, so it can nest splits on the same axis; [`super::compact`]
/// flattens them.
///
/// When no cut exists the rectangles are grouped into bands by top edge
/// (a row split per band, the bands in a column split). That fallback
/// guarantees a tree for any input but not the input's geometry.
///
/// Returns `None` for no rectangles. Leaf order follows the cuts, not the
/// input order.
pub fn build_from_rects(rects: &[PaneRect], unit: u32) -> Option<LayoutNode> {
    match rects {
        [] => None,
        [only] => Some(LayoutNode::leaf(only.id.clone())),
        _ => {
            let refs: Vec<&PaneRect> = rects.iter().collect();
            Some(partition(&refs, UnitRect::square(unit)))
        }
    }
}

/// Rebuild the tree from persisted cells, the way the web store rehydrates
/// `state/active-layout.toml`: minimized cells are off-tree and skipped, the
/// rest go through [`build_from_rects`] on the [`LAYOUT_UNIT`] grid. `None`
/// when no cell is on the grid.
pub fn tree_from_cells(cells: &[ActiveLayoutCell]) -> Option<LayoutNode> {
    let rects: Vec<PaneRect> = cells
        .iter()
        .filter(|cell| !cell.minimized)
        .map(PaneRect::from)
        .collect();
    build_from_rects(&rects, LAYOUT_UNIT)
}

fn partition(rects: &[&PaneRect], frame: UnitRect) -> LayoutNode {
    if let [only] = rects {
        return LayoutNode::leaf(only.id.clone());
    }
    let right_edge = |r: &PaneRect| f64::from(r.x) + f64::from(r.w);
    let bottom_edge = |r: &PaneRect| f64::from(r.y) + f64::from(r.h);

    // Vertical cuts (a row split): an x between rectangles.
    let xs: BTreeSet<u32> = rects
        .iter()
        .map(|r| r.x)
        .filter(|&x| f64::from(x) > frame.x)
        .collect();
    for cut in xs {
        let cut = f64::from(cut);
        let (left, rest): (Vec<&PaneRect>, Vec<&PaneRect>) =
            rects.iter().partition(|r| right_edge(r) <= cut + CUT_SLACK);
        let right: Vec<&PaneRect> = rest
            .into_iter()
            .filter(|r| f64::from(r.x) >= cut - CUT_SLACK)
            .collect();
        if !left.is_empty() && !right.is_empty() && left.len() + right.len() == rects.len() {
            let left_w = cut - frame.x;
            let right_w = frame.x + frame.w - cut;
            let first = partition(&left, UnitRect { w: left_w, ..frame });
            let second = partition(
                &right,
                UnitRect {
                    x: cut,
                    w: right_w,
                    ..frame
                },
            );
            return LayoutNode::Split(Split {
                axis: Axis::Row,
                ratios: normalize_ratios(&[left_w / frame.w, right_w / frame.w]),
                children: vec![first, second],
            });
        }
    }

    // Horizontal cuts (a column split): a y between rectangles.
    let ys: BTreeSet<u32> = rects
        .iter()
        .map(|r| r.y)
        .filter(|&y| f64::from(y) > frame.y)
        .collect();
    for cut in ys {
        let cut = f64::from(cut);
        let (top, rest): (Vec<&PaneRect>, Vec<&PaneRect>) = rects
            .iter()
            .partition(|r| bottom_edge(r) <= cut + CUT_SLACK);
        let bottom: Vec<&PaneRect> = rest
            .into_iter()
            .filter(|r| f64::from(r.y) >= cut - CUT_SLACK)
            .collect();
        if !top.is_empty() && !bottom.is_empty() && top.len() + bottom.len() == rects.len() {
            let top_h = cut - frame.y;
            let bottom_h = frame.y + frame.h - cut;
            let first = partition(&top, UnitRect { h: top_h, ..frame });
            let second = partition(
                &bottom,
                UnitRect {
                    y: cut,
                    h: bottom_h,
                    ..frame
                },
            );
            return LayoutNode::Split(Split {
                axis: Axis::Col,
                ratios: normalize_ratios(&[top_h / frame.h, bottom_h / frame.h]),
                children: vec![first, second],
            });
        }
    }

    // No clean cut: band by top edge, row-split each band, col-split the bands.
    let mut bands: BTreeMap<u32, Vec<&PaneRect>> = BTreeMap::new();
    for &rect in rects {
        bands.entry(rect.y).or_default().push(rect);
    }
    let mut band_nodes = Vec::with_capacity(bands.len());
    let mut band_ratios = Vec::with_capacity(bands.len());
    for mut band in bands.into_values() {
        let band_h = band.iter().map(|r| r.h).max().unwrap_or(0);
        band.sort_by_key(|r| r.x);
        if let [only] = band.as_slice() {
            band_nodes.push(LayoutNode::leaf(only.id.clone()));
        } else {
            let ratios: Vec<f64> = band.iter().map(|r| f64::from(r.w) / frame.w).collect();
            band_nodes.push(LayoutNode::Split(Split {
                axis: Axis::Row,
                ratios: normalize_ratios(&ratios),
                children: band
                    .iter()
                    .map(|r| LayoutNode::leaf(r.id.clone()))
                    .collect(),
            }));
        }
        band_ratios.push(f64::from(band_h) / frame.h);
    }
    if band_nodes.len() == 1 {
        return band_nodes.remove(0);
    }
    LayoutNode::Split(Split {
        axis: Axis::Col,
        ratios: normalize_ratios(&band_ratios),
        children: band_nodes,
    })
}

/// A boundary between two adjacent children of a split, as found by
/// [`dividers`]. All geometry is in layout units on the projected square.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Divider {
    /// `"{axis}:{left leaf ids}|{right leaf ids}"`, e.g. `"row:a,b|c"`. Stays
    /// the same while the leaves on both sides do, whatever the path; this is
    /// the id the web divider layer uses.
    pub id: String,
    /// Axis of the owning split. [`Axis::Row`] means a vertical line that
    /// moves left and right.
    pub axis: Axis,
    /// Child indices from the root to the owning split.
    pub path: Vec<usize>,
    /// Index of the child before the boundary; the child after is `index + 1`.
    pub index: usize,
    /// The owning split's ratios.
    pub ratios: Vec<f64>,
    /// The boundary line: zero width for a row split, zero height for a col
    /// split. Callers widen it into a hit area.
    pub line: UnitRect,
    /// Along-axis start of the child before the boundary.
    pub pair_start: f64,
    /// Along-axis end of the child after the boundary. Double-click resets
    /// the boundary to the midpoint of `pair_start` and `pair_end`.
    pub pair_end: f64,
    /// Along-axis extent of the owning split.
    pub parent_along: f64,
    /// Leaves in the child before the boundary, in order.
    pub left_leaf_ids: Vec<String>,
    /// Leaves in the child after the boundary, in order.
    pub right_leaf_ids: Vec<String>,
}

/// Every boundary between adjacent siblings of every split, on a `unit` ×
/// `unit` square. A split's own boundaries come before those of its children
/// (pre-order). Pass the tree the user sees (the pruned one) and hand a drag's
/// leaf ids to [`super::set_split_ratios_by_boundary`] on the full tree.
pub fn dividers(root: &LayoutNode, unit: u32) -> Vec<Divider> {
    fn walk(node: &LayoutNode, frame: UnitRect, path: &mut Vec<usize>, out: &mut Vec<Divider>) {
        let LayoutNode::Split(split) = node else {
            return;
        };
        let child_ids: Vec<Vec<String>> = split
            .children
            .iter()
            .map(|child| child.leaf_ids().into_iter().map(str::to_owned).collect())
            .collect();
        let frames = child_frames(split, frame);
        let axis_name = match split.axis {
            Axis::Row => "row",
            Axis::Col => "col",
        };
        for (index, (pair, ids)) in frames.windows(2).zip(child_ids.windows(2)).enumerate() {
            let (before, after) = (pair[0], pair[1]);
            let (line, pair_start, pair_end, parent_along) = match split.axis {
                Axis::Row => (
                    UnitRect {
                        x: before.x + before.w,
                        y: frame.y,
                        w: 0.0,
                        h: frame.h,
                    },
                    before.x,
                    after.x + after.w,
                    frame.w,
                ),
                Axis::Col => (
                    UnitRect {
                        x: frame.x,
                        y: before.y + before.h,
                        w: frame.w,
                        h: 0.0,
                    },
                    before.y,
                    after.y + after.h,
                    frame.h,
                ),
            };
            out.push(Divider {
                id: format!("{axis_name}:{}|{}", ids[0].join(","), ids[1].join(",")),
                axis: split.axis,
                path: path.clone(),
                index,
                ratios: split.ratios.clone(),
                line,
                pair_start,
                pair_end,
                parent_along,
                left_leaf_ids: ids[0].clone(),
                right_leaf_ids: ids[1].clone(),
            });
        }
        for (i, (child, child_frame)) in split.children.iter().zip(frames).enumerate() {
            path.push(i);
            walk(child, child_frame, path, out);
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(root, UnitRect::square(unit), &mut Vec::new(), &mut out);
    out
}
