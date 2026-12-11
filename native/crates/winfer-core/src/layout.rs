//! The tiled pane layout: pure data and functions (port of `src/features/layout/tree.ts`). The
//! JSON shape is the Tauri app's, so saved layouts and exported data move between the two.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDir {
    Row,
    Col,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum LayoutNode {
    Leaf {
        #[serde(rename = "paneId")]
        pane_id: String,
    },
    Split {
        dir: SplitDir,
        sizes: Vec<f64>,
        children: Vec<LayoutNode>,
    },
}

use LayoutNode::{Leaf, Split};

pub fn leaf(id: &str) -> LayoutNode {
    Leaf { pane_id: id.to_string() }
}

pub fn split(dir: SplitDir, children: Vec<LayoutNode>, sizes: Option<Vec<f64>>) -> LayoutNode {
    let sizes = sizes.unwrap_or_else(|| vec![1.0 / children.len() as f64; children.len()]);
    Split { dir, sizes, children }
}

pub fn leaves(node: &LayoutNode) -> Vec<String> {
    match node {
        Leaf { pane_id } => vec![pane_id.clone()],
        Split { children, .. } => children.iter().flat_map(leaves).collect(),
    }
}

/// Dwindle insertion: the target leaf splits in two, alternating direction by depth, so repeated
/// inserts spiral. Without a target the new pane splits the last leaf.
pub fn insert_dwindle(root: Option<&LayoutNode>, new_id: &str, target: Option<&str>) -> LayoutNode {
    let Some(root) = root else { return leaf(new_id) };
    let ids = leaves(root);
    let target = target.filter(|t| ids.iter().any(|id| id == t)).unwrap_or_else(|| ids.last().unwrap());

    fn visit(node: &LayoutNode, depth: usize, target: &str, new_id: &str) -> LayoutNode {
        match node {
            Leaf { pane_id } if pane_id == target => {
                let dir = if depth % 2 == 0 { SplitDir::Row } else { SplitDir::Col };
                split(dir, vec![node.clone(), leaf(new_id)], None)
            }
            Leaf { .. } => node.clone(),
            Split { dir, sizes, children } => Split {
                dir: *dir,
                sizes: sizes.clone(),
                children: children.iter().map(|c| visit(c, depth + 1, target, new_id)).collect(),
            },
        }
    }
    visit(root, 0, target, new_id)
}

/// Removes a leaf; splits left with one child collapse into that child.
pub fn remove_leaf(root: Option<&LayoutNode>, id: &str) -> Option<LayoutNode> {
    match root? {
        Leaf { pane_id } => (pane_id != id).then(|| leaf(pane_id)),
        Split { dir, sizes, children } => {
            let mut kept: Vec<(LayoutNode, f64)> = Vec::new();
            for (i, child) in children.iter().enumerate() {
                if let Some(next) = remove_leaf(Some(child), id) {
                    kept.push((next, sizes[i]));
                }
            }
            match kept.len() {
                0 => None,
                1 => Some(kept.remove(0).0),
                _ => {
                    let total: f64 = kept.iter().map(|k| k.1).sum();
                    let sizes = kept.iter().map(|k| k.1 / total).collect();
                    Some(Split { dir: *dir, sizes, children: kept.into_iter().map(|k| k.0).collect() })
                }
            }
        }
    }
}

pub type Path = Vec<usize>;

const MIN_SIZE: f64 = 0.1;

/// Replaces the sizes of the split at `path` (used by gutter drags).
pub fn set_sizes_at(root: &LayoutNode, path: &[usize], new_sizes: &[f64]) -> LayoutNode {
    let Split { dir, sizes, children } = root else { return root.clone() };
    let Some((i, rest)) = path.split_first() else {
        return Split { dir: *dir, sizes: new_sizes.to_vec(), children: children.clone() };
    };
    Split {
        dir: *dir,
        sizes: sizes.clone(),
        children: children
            .iter()
            .enumerate()
            .map(|(j, c)| if j == *i { set_sizes_at(c, rest, new_sizes) } else { c.clone() })
            .collect(),
    }
}

/// Index path from the root to a leaf.
pub fn path_to(root: &LayoutNode, id: &str) -> Option<Path> {
    match root {
        Leaf { pane_id } => (pane_id == id).then(Vec::new),
        Split { children, .. } => children.iter().enumerate().find_map(|(i, c)| {
            path_to(c, id).map(|mut sub| {
                sub.insert(0, i);
                sub
            })
        }),
    }
}

fn node_at<'a>(root: &'a LayoutNode, path: &[usize]) -> &'a LayoutNode {
    path.iter().fold(root, |node, i| match node {
        Split { children, .. } => &children[*i],
        Leaf { .. } => node,
    })
}

/// Grows (`delta > 0`) or shrinks the pane along an axis, moving space from or to its neighbor in
/// the deepest enclosing split of that direction.
pub fn resize_pane(root: &LayoutNode, id: &str, axis: SplitDir, delta: f64) -> LayoutNode {
    let Some(path) = path_to(root, id) else { return root.clone() };
    for depth in (0..path.len()).rev() {
        let split_path = &path[..depth];
        let Split { dir, sizes, children } = node_at(root, split_path) else { continue };
        if *dir != axis {
            continue;
        }
        let i = path[depth];
        let j = if i + 1 < children.len() { i + 1 } else { i.wrapping_sub(1) };
        let mut sizes = sizes.clone();
        let d = if delta > 0.0 { delta.min(sizes[j] - MIN_SIZE) } else { delta.max(MIN_SIZE - sizes[i]) };
        if d == 0.0 || d.is_nan() {
            return root.clone();
        }
        sizes[i] += d;
        sizes[j] -= d;
        return set_sizes_at(root, split_path, &sizes);
    }
    root.clone()
}

pub fn swap_leaves(root: &LayoutNode, a: &str, b: &str) -> LayoutNode {
    match root {
        Leaf { pane_id } if pane_id == a => leaf(b),
        Leaf { pane_id } if pane_id == b => leaf(a),
        Leaf { .. } => root.clone(),
        Split { dir, sizes, children } => Split {
            dir: *dir,
            sizes: sizes.clone(),
            children: children.iter().map(|c| swap_leaves(c, a, b)).collect(),
        },
    }
}

pub fn equalize(root: &LayoutNode) -> LayoutNode {
    match root {
        Leaf { .. } => root.clone(),
        Split { dir, children, .. } => {
            let children: Vec<_> = children.iter().map(equalize).collect();
            Split { dir: *dir, sizes: vec![1.0 / children.len() as f64; children.len()], children }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Auto,
    MainStack,
    Grid,
    Columns,
    Rows,
}

pub const PRESETS: [Preset; 5] = [Preset::Auto, Preset::MainStack, Preset::Grid, Preset::Columns, Preset::Rows];
pub const GRID: usize = 2;

/// Rebuilds the layout for the given panes (in order) from a preset.
pub fn build_preset(preset: Preset, ids: &[String]) -> Option<LayoutNode> {
    let leaf_of = |ids: &[String]| ids.iter().map(|id| leaf(id)).collect::<Vec<_>>();
    match ids.len() {
        0 => return None,
        1 => return Some(leaf(&ids[0])),
        _ => {}
    }
    Some(match preset {
        Preset::Columns => split(SplitDir::Row, leaf_of(ids), None),
        Preset::Rows => split(SplitDir::Col, leaf_of(ids), None),
        Preset::MainStack => {
            let rest = if ids.len() == 2 { leaf(&ids[1]) } else { split(SplitDir::Row, leaf_of(&ids[1..]), None) };
            split(SplitDir::Col, vec![leaf(&ids[0]), rest], Some(vec![0.6, 0.4]))
        }
        Preset::Grid => {
            let cols = (ids.len() as f64).sqrt().ceil() as usize;
            let mut rows: Vec<LayoutNode> = ids
                .chunks(cols)
                .map(|row| if row.len() == 1 { leaf(&row[0]) } else { split(SplitDir::Row, leaf_of(row), None) })
                .collect();
            if rows.len() == 1 { rows.remove(0) } else { split(SplitDir::Col, rows, None) }
        }
        Preset::Auto => {
            let mut tree = None;
            for (i, id) in ids.iter().enumerate() {
                let target = (i > 0).then(|| ids[i - 1].as_str());
                tree = Some(insert_dwindle(tree.as_ref(), id, target));
            }
            tree?
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropSide {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

/// Each leaf's share of the whole area: (id, width, height), both 0..1.
pub fn leaf_shares(root: &LayoutNode) -> Vec<(String, f64, f64)> {
    fn visit(node: &LayoutNode, w: f64, h: f64, out: &mut Vec<(String, f64, f64)>) {
        match node {
            Leaf { pane_id } => out.push((pane_id.clone(), w, h)),
            Split { dir, sizes, children } => {
                for (c, size) in children.iter().zip(sizes) {
                    match dir {
                        SplitDir::Row => visit(c, w * size, h, out),
                        SplitDir::Col => visit(c, w, h * size, out),
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    visit(root, 1.0, 1.0, &mut out);
    out
}

/// The tile area's usual shape (wider than tall), to tell a tile's longer side.
const AREA_ASPECT: f64 = 1.6;

/// Adds a tile to a layout the user arranged, without rearranging it: the largest tile splits in
/// two along its longer side (the first one wins a tie).
pub fn add_tile(root: Option<&LayoutNode>, id: &str) -> LayoutNode {
    let Some(root) = root else { return leaf(id) };
    let shares = leaf_shares(root);
    let Some((target, w, h)) = shares.iter().fold(None::<&(String, f64, f64)>, |best, s| match best {
        Some(b) if b.1 * b.2 >= s.1 * s.2 - 1e-9 => Some(b),
        _ => Some(s),
    }) else {
        return root.clone();
    };
    let side = if w * AREA_ASPECT >= *h { DropSide::Right } else { DropSide::Bottom };
    insert_beside(root, id, target, side)
}

/// Whether `root` is what `preset` builds for its own tiles: the user hasn't arranged it.
pub fn is_preset_of(root: &LayoutNode, preset: Preset) -> bool {
    build_preset(preset, &leaves(root)).as_ref() == Some(root)
}

/// The drop zone under the pointer: the edge of the target pane it is nearest to (`x`/`y` are the
/// pointer's position across the pane, 0..1). Top/bottom stack the dropped pane above or below,
/// left/right put it beside. `stacked` panes (a single column) only take top/bottom.
pub fn nearest_side(x: f64, y: f64, stacked: bool) -> DropSide {
    let mut sides = vec![(DropSide::Top, y), (DropSide::Bottom, 1.0 - y)];
    if !stacked {
        sides.splice(0..0, [(DropSide::Left, x), (DropSide::Right, 1.0 - x)]);
    }
    sides.into_iter().min_by(|a, b| a.1.total_cmp(&b.1)).map_or(DropSide::Bottom, |s| s.0)
}

/// The panes of `root` in one column, equally tall, in reading order: how a workspace shows
/// while the side panel is open. Display only: the saved layout stays as it is.
pub fn stacked(root: &LayoutNode) -> LayoutNode {
    let ids = leaves(root);
    if ids.len() == 1 {
        return leaf(&ids[0]);
    }
    split(SplitDir::Col, ids.iter().map(|id| leaf(id)).collect(), None)
}

/// The panes of `root` in a grid of at most `max_cols` columns (fewer when a squarer grid holds
/// them all), equal rows in reading order: how a layout too narrow for its area shows. One
/// column is [`stacked`]. Display only, until the user arranges the grid itself.
pub fn reflowed(root: &LayoutNode, max_cols: usize) -> LayoutNode {
    let ids = leaves(root);
    let cols = max_cols.min((ids.len() as f64).sqrt().ceil() as usize).max(1);
    if cols == 1 {
        return stacked(root);
    }
    let rows: Vec<LayoutNode> = ids
        .chunks(cols)
        .map(|row| if row.len() == 1 { leaf(&row[0]) } else { split(SplitDir::Row, row.iter().map(|id| leaf(id)).collect(), None) })
        .collect();
    if rows.len() == 1 { rows.into_iter().next().unwrap() } else { split(SplitDir::Col, rows, None) }
}

/// Whether `root` shows its panes in a single column (or is a single pane).
pub fn is_one_column(root: &LayoutNode) -> bool {
    match root {
        Leaf { .. } => true,
        Split { dir, children, .. } => *dir == SplitDir::Col && children.iter().all(is_one_column),
    }
}

/// Moves `id` next to `target` on `side`, or swaps the two for `Center`. Joining a split that
/// already runs in that direction adds a sibling instead of nesting.
pub fn move_pane(root: &LayoutNode, id: &str, target: &str, side: DropSide) -> LayoutNode {
    if id == target {
        return root.clone();
    }
    if side == DropSide::Center {
        return swap_leaves(root, id, target);
    }
    let Some(without) = remove_leaf(Some(root), id) else { return root.clone() };
    insert_beside(&without, id, target, side)
}

/// Puts a new leaf `id` next to `target` on `side` (top/bottom: above or below it, left/right:
/// beside it), taking half of the target's room. Joining a split that already runs in that
/// direction adds a sibling instead of nesting. A missing target leaves `root` as it is.
pub fn insert_beside(root: &LayoutNode, id: &str, target: &str, side: DropSide) -> LayoutNode {
    if side == DropSide::Center || !leaves(root).iter().any(|l| l == target) || leaves(root).iter().any(|l| l == id) {
        return root.clone();
    }
    let without = root.clone();
    let want = if matches!(side, DropSide::Left | DropSide::Right) { SplitDir::Row } else { SplitDir::Col };
    let before = matches!(side, DropSide::Left | DropSide::Top);

    fn visit(node: &LayoutNode, id: &str, target: &str, want: SplitDir, before: bool) -> LayoutNode {
        match node {
            Leaf { pane_id } if pane_id == target => {
                let pair = if before { vec![leaf(id), node.clone()] } else { vec![node.clone(), leaf(id)] };
                split(want, pair, None)
            }
            Leaf { .. } => node.clone(),
            Split { dir, sizes, children } => {
                let at = children.iter().position(|c| matches!(c, Leaf { pane_id } if pane_id == target));
                if let Some(i) = at.filter(|_| *dir == want) {
                    // Split the target's share between it and the dropped pane.
                    let mut children = children.clone();
                    let mut sizes = sizes.clone();
                    let half = sizes[i] / 2.0;
                    children.insert(if before { i } else { i + 1 }, leaf(id));
                    sizes.splice(i..=i, [half, half]);
                    return Split { dir: *dir, sizes, children };
                }
                Split {
                    dir: *dir,
                    sizes: sizes.clone(),
                    children: children.iter().map(|c| visit(c, id, target, want, before)).collect(),
                }
            }
        }
    }
    visit(&without, id, target, want, before)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dwindle_alternates_direction() {
        let a = insert_dwindle(None, "a", None);
        let b = insert_dwindle(Some(&a), "b", Some("a"));
        let c = insert_dwindle(Some(&b), "c", Some("b"));
        let Split { dir, children, .. } = &c else { panic!() };
        assert_eq!(*dir, SplitDir::Row);
        assert!(matches!(&children[1], Split { dir: SplitDir::Col, .. }));
        assert_eq!(leaves(&c), ["a", "b", "c"]);
    }

    #[test]
    fn removing_collapses_and_renormalizes() {
        let tree = split(SplitDir::Row, vec![leaf("a"), leaf("b"), leaf("c")], Some(vec![0.5, 0.25, 0.25]));
        let Some(Split { sizes, .. }) = remove_leaf(Some(&tree), "c") else { panic!() };
        assert!((sizes[0] - 2.0 / 3.0).abs() < 1e-9);
        let two = split(SplitDir::Row, vec![leaf("a"), leaf("b")], None);
        assert_eq!(remove_leaf(Some(&two), "b"), Some(leaf("a")));
    }

    #[test]
    fn moving_into_same_direction_adds_a_sibling() {
        let tree = split(SplitDir::Row, vec![leaf("a"), leaf("b"), leaf("c")], None);
        let moved = move_pane(&tree, "c", "a", DropSide::Left);
        let Split { children, sizes, .. } = &moved else { panic!() };
        assert_eq!(leaves(&moved), ["c", "a", "b"]);
        assert_eq!(children.len(), 3);
        assert!((sizes[0] - sizes[1]).abs() < 1e-9);
    }

    #[test]
    fn drop_zone_is_the_nearest_edge() {
        assert_eq!(nearest_side(0.1, 0.5, false), DropSide::Left);
        assert_eq!(nearest_side(0.9, 0.4, false), DropSide::Right);
        assert_eq!(nearest_side(0.5, 0.2, false), DropSide::Top);
        assert_eq!(nearest_side(0.45, 0.6, false), DropSide::Bottom);
        // No centre zone: the middle still picks an edge.
        assert_ne!(nearest_side(0.5, 0.5, false), DropSide::Center);
        // Stacked panes only stack: even right at the left edge.
        assert_eq!(nearest_side(0.02, 0.3, true), DropSide::Top);
        assert_eq!(nearest_side(0.98, 0.7, true), DropSide::Bottom);
    }

    #[test]
    fn stacking_keeps_reading_order_and_leaves_the_tree_alone() {
        let tree = split(
            SplitDir::Row,
            vec![leaf("a"), split(SplitDir::Col, vec![leaf("b"), leaf("c")], Some(vec![0.7, 0.3]))],
            Some(vec![0.6, 0.4]),
        );
        let saved = tree.clone();
        let Split { dir, sizes, children } = stacked(&tree) else { panic!() };
        assert_eq!(dir, SplitDir::Col);
        assert_eq!(children, [leaf("a"), leaf("b"), leaf("c")]);
        assert!(sizes.iter().all(|s| (s - 1.0 / 3.0).abs() < 1e-9));
        assert_eq!(tree, saved);
        assert_eq!(stacked(&leaf("a")), leaf("a"));
    }

    #[test]
    fn reflowing_fills_the_columns_that_fit_in_reading_order() {
        let ids: Vec<String> = ["a", "b", "c", "d", "e", "f", "g"].iter().map(|s| s.to_string()).collect();
        let tree = build_preset(Preset::Auto, &ids).unwrap();
        // Seven panes, room for four columns: a squarer 3-column grid.
        let grid = reflowed(&tree, 4);
        let Split { dir: SplitDir::Col, children: rows, .. } = &grid else { panic!() };
        assert_eq!(rows.len(), 3);
        assert!(matches!(&rows[0], Split { dir: SplitDir::Row, children, .. } if children.len() == 3));
        assert_eq!(rows[2], leaf("g"));
        assert_eq!(leaves(&grid), ids);
        assert!(!is_one_column(&grid));
        // Room for two: two columns; room for one: stacked.
        let Split { children: rows, .. } = reflowed(&tree, 2) else { panic!() };
        assert_eq!(rows.len(), 4);
        assert_eq!(reflowed(&tree, 1), stacked(&tree));
        assert!(is_one_column(&reflowed(&tree, 0)));
        // Two panes with room for two sit side by side.
        let two = build_preset(Preset::Rows, &ids[..2]).unwrap();
        assert_eq!(reflowed(&two, 3), build_preset(Preset::Columns, &ids[..2]).unwrap());
    }

    #[test]
    fn dropping_on_a_stacked_pane_reorders_the_saved_layout_in_place() {
        // Side panel open: a, b, c show stacked. Drag c above a.
        let tree = split(SplitDir::Row, vec![leaf("a"), leaf("b"), leaf("c")], None);
        let moved = move_pane(&tree, "c", "a", nearest_side(0.5, 0.1, true));
        assert_eq!(leaves(&stacked(&moved)), ["c", "a", "b"]);
        // The saved layout keeps b beside the a/c column.
        let Split { dir, children, .. } = &moved else { panic!() };
        assert_eq!(*dir, SplitDir::Row);
        assert!(matches!(&children[0], Split { dir: SplitDir::Col, .. }));
        assert_eq!(children[1], leaf("b"));
    }

    #[test]
    fn top_and_bottom_stack_left_and_right_go_beside() {
        let tree = split(SplitDir::Row, vec![leaf("a"), leaf("b")], None);
        let below = move_pane(&tree, "b", "a", DropSide::Bottom);
        let Split { dir, children, .. } = &below else { panic!() };
        assert_eq!(*dir, SplitDir::Col);
        assert_eq!(children, &[leaf("a"), leaf("b")]);
        let beside = move_pane(&below, "b", "a", DropSide::Left);
        let Split { dir, children, .. } = &beside else { panic!() };
        assert_eq!(*dir, SplitDir::Row);
        assert_eq!(children, &[leaf("b"), leaf("a")]);
        // Dropping onto itself changes nothing.
        assert_eq!(move_pane(&tree, "a", "a", DropSide::Top), tree);
    }

    #[test]
    fn drops_on_all_four_edges_at_any_depth() {
        // a | (b / c): drop d on each edge of the nested c.
        let tree = split(SplitDir::Row, vec![leaf("a"), split(SplitDir::Col, vec![leaf("b"), leaf("c")], None)], None);
        let with_d = add_tile(Some(&tree), "d");
        for (side, dir, first) in [
            (DropSide::Left, SplitDir::Row, "d"),
            (DropSide::Right, SplitDir::Row, "c"),
            (DropSide::Top, SplitDir::Col, "d"),
            (DropSide::Bottom, SplitDir::Col, "c"),
        ] {
            let moved = move_pane(&with_d, "d", "c", side);
            let mut ids = leaves(&moved);
            ids.sort();
            assert_eq!(ids, ["a", "b", "c", "d"], "{side:?}: nothing lost or doubled");
            // c and d end up side by side in the split of the wanted direction, in the right order.
            let path = path_to(&moved, "c").unwrap();
            let parent = node_at(&moved, &path[..path.len() - 1]);
            let Split { dir: got, children, .. } = parent else { panic!("{side:?}") };
            assert_eq!(*got, dir, "{side:?}");
            let order: Vec<String> = children.iter().filter_map(|c| match c { Leaf { pane_id } if pane_id == "c" || pane_id == "d" => Some(pane_id.clone()), _ => None }).collect();
            assert_eq!(order[0], first, "{side:?}");
        }
        // A column dropped beside a row tile nests a row in it, and back: any nesting works.
        let deep = move_pane(&move_pane(&with_d, "d", "b", DropSide::Right), "a", "d", DropSide::Bottom);
        assert_eq!(leaves(&deep).len(), 4);
        let d = path_to(&deep, "d").unwrap();
        assert!(d.len() >= 3, "nested three deep: {deep:?}");
    }

    #[test]
    fn a_new_tile_splits_the_largest_one_along_its_longer_side() {
        // a takes 70% of the (landscape) width: it splits left/right, being wider than tall.
        let tree = split(SplitDir::Row, vec![leaf("a"), leaf("b")], Some(vec![0.7, 0.3]));
        let added = add_tile(Some(&tree), "n");
        assert_eq!(leaves(&added), ["a", "n", "b"]);
        let Split { sizes, .. } = &added else { panic!() };
        assert!((sizes[0] - 0.35).abs() < 1e-9 && (sizes[2] - 0.3).abs() < 1e-9, "b keeps its size: {sizes:?}");
        // A tall tile splits top/bottom.
        let narrow = split(SplitDir::Row, vec![leaf("a"), leaf("b"), leaf("c"), leaf("d")], None);
        let added = add_tile(Some(&narrow), "n");
        let path = path_to(&added, "n").unwrap();
        assert!(matches!(node_at(&added, &path[..path.len() - 1]), Split { dir: SplitDir::Col, .. }));
        assert_eq!(add_tile(None, "n"), leaf("n"));
    }

    #[test]
    fn an_arranged_layout_is_not_a_preset() {
        let ids: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        let grid = build_preset(Preset::Grid, &ids).unwrap();
        assert!(is_preset_of(&grid, Preset::Grid));
        assert!(!is_preset_of(&move_pane(&grid, "c", "a", DropSide::Left), Preset::Grid));
        assert!(!is_preset_of(&set_sizes_at(&grid, &[], &[0.7, 0.3]), Preset::Grid));
    }

    #[test]
    fn json_matches_the_tauri_app() {
        let tree = split(SplitDir::Row, vec![leaf("a"), leaf("b")], None);
        let json = serde_json::to_value(&tree).unwrap();
        assert_eq!(json["kind"], "split");
        assert_eq!(json["dir"], "row");
        assert_eq!(json["children"][0]["kind"], "leaf");
        assert_eq!(json["children"][0]["paneId"], "a");
        assert_eq!(serde_json::from_value::<LayoutNode>(json).unwrap(), tree);
    }

    #[test]
    fn resize_respects_minimum() {
        let tree = split(SplitDir::Row, vec![leaf("a"), leaf("b")], None);
        let Split { sizes, .. } = resize_pane(&tree, "a", SplitDir::Row, 0.9) else { panic!() };
        assert!((sizes[1] - MIN_SIZE).abs() < 1e-9);
    }

    #[test]
    fn grid_preset_tiles_rows() {
        let ids: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let Some(Split { dir, children, .. }) = build_preset(Preset::Grid, &ids) else { panic!() };
        assert_eq!(dir, SplitDir::Col);
        assert_eq!(children.len(), 2);
    }
}
