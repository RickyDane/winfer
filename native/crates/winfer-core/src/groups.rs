//! Thread groups: up to [`MAX_MEMBERS`] threads the user dropped onto each other in the sidebar,
//! shown side by side. Members are tile ids, the same ones the overview tiles use
//! (`"thread:<task_id>"` for a task, the pane id for a standalone pane), so a group shows with
//! the overview's tiles and can mix projects and machines like the overview does.
//! Each group keeps its own free layout (any split, either direction, any nesting), saved with it;
//! a fresh group shows side by side (four as 2×2 when narrow) until the user arranges it.
//! Pure data and functions; `AppState` keeps them and saves them with the ui state.

use crate::layout::{self, DropSide, LayoutNode, SplitDir, leaf, leaves, split};
use serde::{Deserialize, Serialize};

/// The most threads a group shows side by side.
pub const MAX_MEMBERS: usize = 4;

/// Below this width (logical px) a group of four shows as 2×2 instead of four columns.
pub const NARROW_WIDTH: f32 = 900.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadGroup {
    pub id: String,
    /// Tile ids in reading order.
    pub members: Vec<String>,
    /// How the user arranged its tiles (drag, resize); None: the default side by side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutNode>,
}

impl ThreadGroup {
    /// The layout its tiles show in: the one the user arranged, else side by side (`narrow`: four
    /// as 2×2).
    pub fn layout(&self, narrow: bool) -> Option<LayoutNode> {
        match &self.layout {
            Some(l) if same_tiles(l, &self.members) => Some(l.clone()),
            _ => group_layout(&self.members, narrow),
        }
    }

    /// Keeps `layout` in step with the members: gone ones leave it, new ones go in beside the
    /// largest tile; one left over means the default again.
    fn fit_layout(&mut self) {
        let Some(mut tree) = self.layout.take() else { return };
        for id in leaves(&tree) {
            if !self.members.contains(&id) {
                match layout::remove_leaf(Some(&tree), &id) {
                    Some(t) => tree = t,
                    None => return,
                }
            }
        }
        for m in &self.members {
            if !leaves(&tree).contains(m) {
                tree = layout::add_tile(Some(&tree), m);
            }
        }
        if leaves(&tree).len() > 1 {
            self.members = leaves(&tree);
            self.layout = Some(tree);
        }
    }
}

fn same_tiles(tree: &LayoutNode, members: &[String]) -> bool {
    let mut a = leaves(tree);
    let mut b = members.to_vec();
    a.sort();
    b.sort();
    a == b
}

/// Why a thread can't join the thread it was dropped on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Dropped on itself.
    Same,
    /// Already a member of the target's group.
    SameGroup,
    /// The target's group holds [`MAX_MEMBERS`] already.
    Full,
}

impl Refusal {
    /// The hint the drop target shows.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Same => "",
            Self::SameGroup => "Already in this group",
            Self::Full => "Group is full",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThreadGroups {
    pub groups: Vec<ThreadGroup>,
}

impl ThreadGroups {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&ThreadGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    /// The group `member` belongs to, if any.
    pub fn group_of(&self, member: &str) -> Option<&ThreadGroup> {
        self.groups.iter().find(|g| g.members.iter().any(|m| m == member))
    }

    /// Whether dropping `dragged` on `target` (a thread, grouped or not) would group them.
    pub fn check(&self, dragged: &str, target: &str) -> Result<(), Refusal> {
        if dragged == target {
            return Err(Refusal::Same);
        }
        let Some(group) = self.group_of(target) else { return Ok(()) };
        if group.members.iter().any(|m| m == dragged) {
            return Err(Refusal::SameGroup);
        }
        if group.members.len() >= MAX_MEMBERS {
            return Err(Refusal::Full);
        }
        Ok(())
    }

    /// Drops `dragged` on `target`: it leaves its own group (which dissolves if one is left) and
    /// joins the target's group at the end, or the two start a new group. Returns the group's id.
    pub fn join(&mut self, dragged: &str, target: &str) -> Result<String, Refusal> {
        self.check(dragged, target)?;
        self.remove(dragged);
        if let Some(group) = self.groups.iter_mut().find(|g| g.members.iter().any(|m| m == target)) {
            group.members.push(dragged.to_string());
            group.fit_layout();
            return Ok(group.id.clone());
        }
        let id = crate::model::new_id("group");
        self.groups.push(ThreadGroup { id: id.clone(), members: vec![target.to_string(), dragged.to_string()], layout: None });
        Ok(id)
    }

    /// [`Self::join`], placing `dragged` right of (`Row`) or below (`Col`) `target` in the
    /// group's layout.
    pub fn join_beside(&mut self, dragged: &str, target: &str, dir: SplitDir, narrow: bool) -> Result<String, Refusal> {
        self.check(dragged, target)?;
        let before = self.group_of(target).map(|g| g.layout(narrow)).unwrap_or(None);
        let id = self.join(dragged, target)?;
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
            let base = before.unwrap_or_else(|| leaf(target));
            let without = layout::remove_leaf(Some(&base), dragged).unwrap_or_else(|| leaf(target));
            let side = if dir == SplitDir::Row { DropSide::Right } else { DropSide::Bottom };
            let tree = layout::insert_beside(&without, dragged, target, side);
            g.layout = Some(tree);
            g.fit_layout();
        }
        Ok(id)
    }

    /// Moves `member` to `side` of `target` in their group's layout (a header drag in the group
    /// view): any edge, at any depth. Returns whether it moved.
    pub fn move_member(&mut self, member: &str, target: &str, side: DropSide, narrow: bool) -> bool {
        let Some(g) = self.groups.iter_mut().find(|g| g.members.iter().any(|m| m == member) && g.members.iter().any(|m| m == target)) else {
            return false;
        };
        let Some(tree) = g.layout(narrow) else { return false };
        let moved = layout::move_pane(&tree, member, target, side);
        if moved == tree {
            return false;
        }
        g.members = leaves(&moved);
        g.layout = Some(moved);
        true
    }

    /// Saves a group's layout as shown, e.g. after a gutter drag resized it.
    pub fn set_layout(&mut self, id: &str, tree: LayoutNode) -> bool {
        let Some(g) = self.groups.iter_mut().find(|g| g.id == id).filter(|g| same_tiles(&tree, &g.members)) else { return false };
        g.members = leaves(&tree);
        g.layout = Some(tree);
        true
    }

    /// Takes `member` out of its group; a group left with one thread dissolves. Returns whether
    /// it was in one.
    pub fn remove(&mut self, member: &str) -> bool {
        let before = self.member_count();
        for g in &mut self.groups {
            g.members.retain(|m| m != member);
            g.fit_layout();
        }
        self.groups.retain(|g| g.members.len() > 1);
        self.member_count() != before
    }

    /// Breaks up a whole group.
    pub fn dissolve(&mut self, id: &str) -> bool {
        let before = self.groups.len();
        self.groups.retain(|g| g.id != id);
        self.groups.len() != before
    }

    /// Keeps only the members `keep` accepts (closed threads leave their groups); groups left
    /// with one thread dissolve. Returns whether anything changed.
    pub fn retain_members(&mut self, keep: impl Fn(&str) -> bool) -> bool {
        let before = self.clone();
        for g in &mut self.groups {
            g.members.retain(|m| keep(m));
            g.fit_layout();
        }
        self.groups.retain(|g| g.members.len() > 1);
        *self != before
    }

    /// Hydrates from saved ui state, dropping malformed, duplicate or oversized entries.
    pub fn from_value(value: Option<&serde_json::Value>) -> Self {
        let groups: Vec<ThreadGroup> = value.and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        let mut out = Self::default();
        for mut g in groups {
            g.members.dedup();
            g.members.retain(|m| out.group_of(m).is_none());
            g.members.truncate(MAX_MEMBERS);
            // A saved layout that doesn't hold exactly its members is dropped (default shown).
            if g.layout.as_ref().is_some_and(|l| !same_tiles(l, &g.members)) {
                g.layout = None;
            }
            if g.members.len() > 1 && out.get(&g.id).is_none() {
                out.groups.push(g);
            }
        }
        out
    }

    fn member_count(&self) -> usize {
        self.groups.iter().map(|g| g.members.len()).sum()
    }
}

/// How a group's members show: side by side, equally wide; four as 2×2 when `narrow`.
pub fn group_layout(members: &[String], narrow: bool) -> Option<LayoutNode> {
    match members {
        [] => None,
        [one] => Some(leaf(one)),
        [a, b, c, d] if narrow => Some(split(
            SplitDir::Col,
            vec![split(SplitDir::Row, vec![leaf(a), leaf(b)], None), split(SplitDir::Row, vec![leaf(c), leaf(d)], None)],
            None,
        )),
        _ => Some(split(SplitDir::Row, members.iter().map(|m| leaf(m)).collect(), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::leaves;

    fn ids(g: &ThreadGroup) -> Vec<&str> {
        g.members.iter().map(String::as_str).collect()
    }

    #[test]
    fn dropping_a_thread_on_another_groups_them_and_adds_to_the_end() {
        let mut gs = ThreadGroups::default();
        let id = gs.join("b", "a").unwrap();
        assert_eq!(ids(gs.get(&id).unwrap()), ["a", "b"]);
        // Dropping on any member adds to that group.
        assert_eq!(gs.join("c", "b").unwrap(), id);
        assert_eq!(ids(gs.get(&id).unwrap()), ["a", "b", "c"]);
        assert_eq!(gs.groups.len(), 1);
    }

    #[test]
    fn a_group_takes_four_threads_at_most() {
        let mut gs = ThreadGroups::default();
        gs.join("b", "a").unwrap();
        gs.join("c", "a").unwrap();
        gs.join("d", "a").unwrap();
        assert_eq!(gs.check("e", "c"), Err(Refusal::Full));
        assert_eq!(gs.join("e", "a"), Err(Refusal::Full));
        assert_eq!(gs.group_of("e"), None);
        assert_eq!(Refusal::Full.hint(), "Group is full");
        // A member can't rejoin its own group, nor a thread itself.
        assert_eq!(gs.check("a", "d"), Err(Refusal::SameGroup));
        assert_eq!(gs.check("e", "e"), Err(Refusal::Same));
    }

    #[test]
    fn removing_a_member_dissolves_a_group_of_one() {
        let mut gs = ThreadGroups::default();
        gs.join("b", "a").unwrap();
        gs.join("c", "a").unwrap();
        assert!(gs.remove("b"));
        assert_eq!(ids(&gs.groups[0]), ["a", "c"]);
        assert!(gs.remove("a"));
        assert!(gs.is_empty());
        assert!(!gs.remove("c"));
    }

    #[test]
    fn moving_a_member_to_another_thread_leaves_its_old_group() {
        let mut gs = ThreadGroups::default();
        gs.join("b", "a").unwrap();
        gs.join("c", "a").unwrap();
        gs.join("y", "x").unwrap();
        // c moves over to x's group; a and b stay together.
        gs.join("c", "y").unwrap();
        assert_eq!(ids(gs.group_of("a").unwrap()), ["a", "b"]);
        assert_eq!(ids(gs.group_of("x").unwrap()), ["x", "y", "c"]);
        // b moves to a lone thread: the old group (a alone) dissolves, b and z start a new one.
        gs.join("b", "z").unwrap();
        assert_eq!(gs.group_of("a"), None);
        assert_eq!(ids(gs.group_of("z").unwrap()), ["z", "b"]);
        assert_eq!(gs.groups.len(), 2);
    }

    #[test]
    fn closing_members_leaves_and_dissolves() {
        let mut gs = ThreadGroups::default();
        gs.join("b", "a").unwrap();
        gs.join("c", "a").unwrap();
        gs.join("y", "x").unwrap();
        let open = ["a", "c", "x"];
        assert!(gs.retain_members(|m| open.contains(&m)));
        assert_eq!(gs.groups.len(), 1);
        assert_eq!(ids(&gs.groups[0]), ["a", "c"]);
        assert!(!gs.retain_members(|m| open.contains(&m)));
    }

    #[test]
    fn saved_groups_round_trip_and_bad_entries_are_dropped() {
        let mut gs = ThreadGroups::default();
        gs.join("b", "thread:t1").unwrap();
        gs.join("y", "x").unwrap();
        let saved = serde_json::to_value(&gs).unwrap();
        assert!(saved.is_array());
        assert_eq!(ThreadGroups::from_value(Some(&saved)), gs);
        let bad = serde_json::json!([
            { "id": "g1", "members": ["a", "b", "c", "d", "e"] },
            { "id": "g2", "members": ["a", "f"] },
            { "id": "g3", "members": ["q"] },
            { "nope": 1 }
        ]);
        assert!(ThreadGroups::from_value(Some(&bad)).is_empty(), "a malformed list is ignored as a whole");
        let odd = serde_json::json!([
            { "id": "g1", "members": ["a", "b", "c", "d", "e"] },
            { "id": "g2", "members": ["a", "f", "g"] },
            { "id": "g3", "members": ["q"] }
        ]);
        let gs = ThreadGroups::from_value(Some(&odd));
        assert_eq!(gs.groups.len(), 2);
        assert_eq!(ids(&gs.groups[0]), ["a", "b", "c", "d"]);
        assert_eq!(ids(&gs.groups[1]), ["f", "g"]);
        assert!(ThreadGroups::from_value(None).is_empty());
    }

    #[test]
    fn a_group_of_two_to_four_arranges_freely_in_both_directions() {
        for n in 2..=MAX_MEMBERS {
            let mut gs = ThreadGroups::default();
            let id = gs.join("m1", "m0").unwrap();
            for i in 2..n {
                gs.join(&format!("m{i}"), "m0").unwrap();
            }
            // Fresh: side by side.
            let g = gs.get(&id).unwrap();
            assert!(g.layout.is_none());
            assert!(matches!(g.layout(false), Some(LayoutNode::Split { dir: SplitDir::Row, .. })));
            // Stack the last one under the first (vertical), then put the first right of it (horizontal, nested).
            let last = format!("m{}", n - 1);
            assert!(gs.move_member(&last, "m0", DropSide::Bottom, false));
            let tree = gs.get(&id).unwrap().layout(false).unwrap();
            let p = layout::path_to(&tree, &last).unwrap();
            assert_eq!(p.last(), Some(&1), "{n}: below m0");
            if n > 2 {
                assert!(gs.move_member("m0", &last, DropSide::Right, false));
            }
            let g = gs.get(&id).unwrap();
            let mut got = leaves(&g.layout(true).unwrap());
            got.sort();
            assert_eq!(got.len(), n, "{n}: every member shows once, narrow or not");
            assert_eq!(leaves(g.layout.as_ref().unwrap()), g.members, "members follow the layout's reading order");
            // Saved and loaded again: the arrangement is kept.
            let back = ThreadGroups::from_value(Some(&serde_json::to_value(&gs).unwrap()));
            assert_eq!(back, gs, "{n}: round trip");
        }
    }

    #[test]
    fn an_arranged_group_keeps_its_layout_when_members_come_and_go() {
        let mut gs = ThreadGroups::default();
        let id = gs.join("b", "a").unwrap();
        assert!(gs.move_member("b", "a", DropSide::Bottom, false));
        let tree = gs.get(&id).unwrap().layout.clone().unwrap();
        assert!(gs.set_layout(&id, layout::set_sizes_at(&tree, &[], &[0.7, 0.3])));
        // A third joins: it splits the largest tile (a, 70% high and full width: beside it).
        gs.join("c", "a").unwrap();
        let g = gs.get(&id).unwrap();
        assert_eq!(leaves(g.layout.as_ref().unwrap()), ["a", "c", "b"]);
        let LayoutNode::Split { sizes, .. } = g.layout.as_ref().unwrap() else { panic!() };
        assert!((sizes[1] - 0.3).abs() < 1e-9, "b keeps its height: {sizes:?}");
        // One leaves: the rest stay where they were.
        gs.remove("c");
        assert_eq!(gs.get(&id).unwrap().layout.as_ref().map(leaves), Some(vec!["a".to_string(), "b".to_string()]));
        // A new member placed beside a target.
        let id2 = gs.join_beside("d", "b", SplitDir::Row, false).unwrap();
        assert_eq!(id2, id);
        let tree = gs.get(&id).unwrap().layout.clone().unwrap();
        let p = layout::path_to(&tree, "d").unwrap();
        assert!(matches!(layout::leaf_shares(&tree).iter().find(|s| s.0 == "d"), Some(_)) && p.len() >= 2);
        // A layout that no longer fits its members (an older or edited save) is dropped on load.
        let odd = serde_json::json!([{ "id": "g", "members": ["a", "b"], "layout": { "kind": "leaf", "paneId": "zz" } }]);
        assert!(ThreadGroups::from_value(Some(&odd)).groups[0].layout.is_none());
        // Groups saved before layouts existed load as before.
        let old = serde_json::json!([{ "id": "g", "members": ["a", "b"] }]);
        assert!(ThreadGroups::from_value(Some(&old)).groups[0].layout.is_none());
    }

    #[test]
    fn members_show_in_columns_and_four_as_two_by_two_when_narrow() {
        let m = |n: usize| (0..n).map(|i| format!("p{i}")).collect::<Vec<_>>();
        assert_eq!(group_layout(&[], false), None);
        for n in 2..=4 {
            let Some(LayoutNode::Split { dir, children, .. }) = group_layout(&m(n), false) else { panic!() };
            assert_eq!((dir, children.len()), (SplitDir::Row, n));
        }
        // Three stay columns even when narrow.
        assert!(matches!(group_layout(&m(3), true), Some(LayoutNode::Split { dir: SplitDir::Row, .. })));
        let grid = group_layout(&m(4), true).unwrap();
        assert!(matches!(&grid, LayoutNode::Split { dir: SplitDir::Col, children, .. } if children.len() == 2));
        assert_eq!(leaves(&grid), m(4));
    }
}
