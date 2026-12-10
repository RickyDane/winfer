//! Thread groups in the sidebar: drag a thread card onto another to show them side by side
//! (up to four, `winfer_core::groups`). A group is one card listing its threads; the group's view
//! is the overview narrowed to them, so each keeps its full tile (header, chat, composer).

use super::menu::MenuItem;
use super::sidebar::{compact_mark, compact_status, compact_status_icon, list_metrics, project_badge, thread_status_pill};
use super::thread_overview::{overview_tile_ids, parse_thread_tile_id, thread_tile_id};
use super::threads::{LifecycleBucket, ThreadId, ThreadItem, ThreadList};
use super::*;
use crate::theme::{ICON_SM, ICON_XS, R_MD, SP_1, SP_2, SP_3, SP_4, T_SM, T_XS};
use gpui_kit::component::tooltip::Tooltip;
use std::collections::HashSet;
use winfer_core::groups::{MAX_MEMBERS, Refusal, ThreadGroup};

/// A thread card being dragged in the sidebar; its ghost follows the pointer.
#[derive(Clone)]
pub(super) struct DraggedThread {
    /// The thread's tile id (`thread:<task>` or the pane id).
    tile: String,
    title: String,
    c: Colors,
}

impl Render for DraggedThread {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let c = self.c;
        div()
            .flex()
            .items_center()
            .gap(SP_3)
            .max_w(px(240.0))
            .px(SP_4)
            .py(SP_2)
            .rounded(R_MD)
            .border_1()
            .border_color(c.accent)
            .bg(c.float)
            .shadow(vec![BoxShadow { color: c.shadow, offset: point(px(0.0), px(4.0)), blur_radius: px(14.0), spread_radius: px(0.0), inset: false }])
            .opacity(0.95)
            .text_size(T_SM)
            .text_color(c.fg)
            .child(Icon::new(IconName::Columns2).size(ICON_XS).text_color(c.accent))
            .child(div().min_w_0().truncate().child(self.title.clone()))
    }
}

/// Sidebar state while a thread is dragged.
#[derive(Default)]
pub(super) struct GroupDrag {
    /// The dragged thread's tile id.
    pub dragging: Option<String>,
    /// The card under the pointer: a thread's tile id or a group's id.
    pub over: Option<String>,
    /// Groups already drawn this frame (a group shows once, at its first member).
    pub drawn: HashSet<String>,
    /// Groups already counted in a section header this frame (a group counts once, like it shows).
    pub counted: HashSet<String>,
    /// Tile ids that can be grouped: the threads the overview shows (live ones).
    pub groupable: HashSet<String>,
    /// Debug aid: keeps a simulated drag showing (`WINFER_NATIVE_GROUP_DRAG`).
    pub pinned: bool,
    /// The shown group's members before a change made without a window at hand; the next
    /// frame shows the thread left over if the group dissolved.
    pub fallback: Option<Vec<String>>,
}

/// The tile id a sidebar thread shows under in the overview and in groups.
pub(super) fn tile_of(item: &ThreadItem) -> String {
    match &item.id {
        ThreadId::Task(id) => thread_tile_id(id),
        ThreadId::Pane(id) => id.clone(),
    }
}

fn thread_of(tile: &str) -> ThreadId {
    match parse_thread_tile_id(tile) {
        Some(task) => ThreadId::Task(task.to_string()),
        None => ThreadId::Pane(tile.to_string()),
    }
}

/// What a drop on `target` would do, as the hint the target shows. `Err` hints refuse it.
fn drop_hint(groups: &winfer_core::groups::ThreadGroups, groupable: &HashSet<String>, dragged: &str, target: &str) -> Result<String, &'static str> {
    if !groupable.contains(dragged) || !groupable.contains(target) {
        return Err("Only active threads can be grouped");
    }
    groups.check(dragged, target).map_err(Refusal::hint)?;
    Ok(match groups.group_of(target) {
        Some(g) => format!("Add to group · {} of {MAX_MEMBERS}", g.members.len() + 1),
        None => "Show side by side".to_string(),
    })
}

/// The drag source and drop target around a sidebar thread row: the same in both densities.
pub(super) fn thread_drag_id(tile: &str) -> SharedString {
    SharedString::from(format!("thread-dnd-{tile}"))
}

impl Root {
    /// Called before the sidebar lists its threads.
    pub(super) fn begin_group_list(&mut self, threads: &ThreadList, cx: &App) {
        self.sidebar.group_drag.drawn.clear();
        self.sidebar.group_drag.counted.clear();
        self.sidebar.group_drag.groupable = overview_tile_ids(self.state.read(cx), &self.home.tasks, threads).into_iter().collect();
        if !cx.has_active_drag() && !self.sidebar.group_drag.pinned {
            self.sidebar.group_drag.dragging = None;
            self.sidebar.group_drag.over = None;
        }
    }

    /// One sidebar entry for `item`: its row (a drag source and drop target), or its group's
    /// card the first time a member comes up, or nothing for the group's other members.
    pub(super) fn render_thread_entry(&mut self, item: &ThreadItem, show_workspace: bool, threads: &ThreadList, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tile = tile_of(item);
        if let Some(group) = self.state.read(cx).thread_groups.group_of(&tile).cloned() {
            if !self.sidebar.group_drag.drawn.insert(group.id.clone()) {
                return None;
            }
            return Some(self.render_group_card(&group, threads, c, cx));
        }
        let density = crate::model::ThreadDensity::read(self.state.read(cx));
        let row = self.render_thread_row_with(item, show_workspace, density, c, cx);
        let hint = self.drop_hint_for(&tile, &tile, cx);
        let dragged = self.sidebar.group_drag.dragging.as_deref() == Some(tile.as_str());
        let el = div()
            .id(thread_drag_id(&tile))
            .relative()
            .rounded(px(9.0))
            .when(dragged, |d| d.opacity(0.45))
            .on_drag(DraggedThread { tile: tile.clone(), title: item.title.clone(), c }, |row, _, _, cx| cx.new(|_| row.clone()))
            .child(row);
        Some(self.drop_target(el, tile.clone(), tile, hint, false, c, cx).into_any_element())
    }

    /// How many sidebar entries `items` make: a group counts once, in the first section it shows
    /// up in. Call in the order the sections are drawn.
    pub(super) fn entry_count(&mut self, items: &[&ThreadItem], cx: &App) -> usize {
        let groups = &self.state.read(cx).thread_groups;
        let counted = &mut self.sidebar.group_drag.counted;
        items.iter().filter(|i| groups.group_of(&tile_of(i)).is_none_or(|g| counted.insert(g.id.clone()))).count()
    }

    /// The hint over `key` (a card) while a thread is dragged over it; `target` is the thread a
    /// drop joins.
    fn drop_hint_for(&self, key: &str, target: &str, cx: &App) -> Option<Result<String, &'static str>> {
        let drag = &self.sidebar.group_drag;
        let dragged = drag.dragging.as_deref()?;
        if drag.over.as_deref() != Some(key) || dragged == target {
            return None;
        }
        Some(drop_hint(&self.state.read(cx).thread_groups, &drag.groupable, dragged, target))
    }

    /// Makes a card a drop target: it follows the pointer while a thread is dragged, shows the
    /// hint and joins the dropped thread to `target`.
    fn drop_target(&mut self, el: Stateful<Div>, key: String, target: String, hint: Option<Result<String, &'static str>>, badge_top: bool, c: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let move_key = key.clone();
        let el = el
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<DraggedThread>, _, cx| {
                let dragged = e.drag(cx).tile.clone();
                let inside = e.bounds.contains(&e.event.position);
                let drag = &mut this.sidebar.group_drag;
                let mut changed = drag.dragging.as_deref() != Some(dragged.as_str());
                drag.dragging = Some(dragged);
                if inside && drag.over.as_deref() != Some(move_key.as_str()) {
                    drag.over = Some(move_key.clone());
                    changed = true;
                } else if !inside && drag.over.as_deref() == Some(move_key.as_str()) {
                    drag.over = None;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |this, dragged: &DraggedThread, window, cx| {
                this.drop_thread_on(&dragged.tile.clone(), &target, window, cx);
            }));
        let Some(hint) = hint else { return el };
        let (ok, text) = match hint {
            Ok(text) => (true, text),
            Err(text) => (false, text.to_string()),
        };
        let tone = if ok { c.accent } else { c.warning };
        el.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(px(9.0))
                .border_1()
                .border_color(tone)
                .bg(theme::alpha(tone, 0.08))
                .flex()
                .when(badge_top, |d| d.items_start())
                .when(!badge_top, |d| d.items_end())
                .justify_end()
                .p(SP_2)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SP_2)
                        .px(SP_3)
                        .py(px(2.0))
                        .rounded(R_MD)
                        .bg(c.float)
                        .border_1()
                        .border_color(tone)
                        .text_size(T_XS)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone)
                        .child(Icon::new(if ok { IconName::Columns2 } else { IconName::CircleAlert }).size(ICON_XS))
                        .child(text),
                ),
        )
    }

    /// A group's card: its threads stacked, each with its status; the card opens the group, a
    /// thread focuses its tile there.
    fn render_group_card(&mut self, group: &ThreadGroup, threads: &ThreadList, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let s = self.state.read(cx);
        let shown = s.group_view().is_some_and(|g| g.id == group.id);
        let focused = s.focused_pane_id.clone();
        let members: Vec<(String, Option<ThreadItem>)> = group.members.iter().map(|m| (m.clone(), threads.find(&thread_of(m)).cloned())).collect();
        let first = group.members[0].clone();
        let hint = self.drop_hint_for(&group.id, &first, cx);
        let n = group.members.len();

        let open_id = group.id.clone();
        let menu_id = group.id.clone();
        let header = div()
            .id(SharedString::from(format!("group-head-{}", group.id)))
            .flex()
            .items_center()
            .gap(SP_2)
            .px(SP_3)
            .h(px(22.0))
            .rounded(R_MD)
            .cursor_pointer()
            .text_size(T_XS)
            .text_color(if shown { c.fg } else { c.subtle })
            .hover(move |d| d.text_color(c.fg))
            .tooltip(move |window, cx| Tooltip::new("Show these threads side by side").build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.open_group(&open_id, None, window, cx)))
            .child(Icon::new(IconName::Columns2).size(ICON_XS))
            .child(div().font_weight(FontWeight::MEDIUM).child("Side by side"))
            .child(div().flex_1())
            .child(format!("{n} of {MAX_MEMBERS}"));

        let mut card = div()
            .id(SharedString::from(format!("group-{}", group.id)))
            .relative()
            .flex()
            .flex_col()
            .gap(px(1.0))
            .p(SP_1)
            .rounded(px(9.0))
            .border_1()
            .border_color(if shown { c.border_strong } else { c.border })
            .when(shown, |d| d.bg(c.raised))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    let id = menu_id.clone();
                    let items = vec![MenuItem::run("Ungroup", move |this, _, cx| this.ungroup(&id, cx))];
                    this.open_menu(e.position, Some("Side by side".into()), items, cx);
                }),
            )
            .child(header);
        for (tile, item) in members {
            card = card.child(self.render_group_member(&group.id, &tile, item.as_ref(), shown && focused.as_deref() == Some(tile.as_str()), c, cx));
        }
        self.drop_target(card, group.id.clone(), first, hint, true, c, cx).into_any_element()
    }

    fn render_group_member(&mut self, group_id: &str, tile: &str, item: Option<&ThreadItem>, focused: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let title = item.map_or_else(|| tile.to_string(), |i| i.title.clone());
        let dragged = self.sidebar.group_drag.dragging.as_deref() == Some(tile);
        let settled = item.is_some_and(|i| i.bucket == LifecycleBucket::Settled);
        let (open_group, open_tile) = (group_id.to_string(), tile.to_string());
        let menu_tile = tile.to_string();
        let menu_item = item.cloned();
        let density = crate::model::ThreadDensity::read(self.state.read(cx));
        let compact = density == crate::model::ThreadDensity::Compact;
        div()
            .id(SharedString::from(format!("group-member-{tile}")))
            .flex()
            .items_center()
            .gap(SP_3)
            .min_w_0()
            .h(list_metrics(density).member_h)
            .px(SP_3)
            .rounded(px(7.0))
            .cursor_pointer()
            .when(focused, |d| d.bg(c.active))
            .when(!focused, |d| d.hover(move |d| d.bg(c.hover)))
            .when(dragged, |d| d.opacity(0.45))
            .on_drag(DraggedThread { tile: tile.to_string(), title: title.clone(), c }, |row, _, _, cx| cx.new(|_| row.clone()))
            .on_click(cx.listener(move |this, _, window, cx| this.open_group(&open_group, Some(open_tile.clone()), window, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let (title, mut items) = match &menu_item {
                        Some(item) => this.thread_menu(item, cx),
                        None => (None, Vec::new()),
                    };
                    let tile = menu_tile.clone();
                    let leave = MenuItem::run("Remove from group", move |this, _, cx| this.leave_group(&tile, cx));
                    items.splice(0..0, [leave, MenuItem::Separator]);
                    this.open_menu(e.position, title, items, cx);
                }),
            )
            // Compact: the agent's mark and one status icon, like a compact thread row.
            .when(!compact, |d| d.children(item.map(|i| project_badge(i, c))))
            .when(compact, |d| {
                d.children(item.and_then(compact_mark).map(|m| div().size(ICON_SM).flex_shrink_0().flex().items_center().justify_center().child(crate::ui::code_pickers::mark(c, &m, f32::from(ICON_SM), 1.0))))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(T_SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if focused { c.fg } else if settled { c.muted } else { c.fg })
                    .child(title),
            )
            .when(!compact, |d| d.children(item.and_then(|i| thread_status_pill(i, false, c))))
            .when(compact, |d| d.children(item.and_then(|i| compact_status_icon(i, compact_status(i, false), c))))
            .into_any_element()
    }

    /// While a grouped thread is dragged: the spot below the list that takes it out of its group.
    pub(super) fn render_ungroup_zone(&mut self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dragged = self.sidebar.group_drag.dragging.clone()?;
        self.state.read(cx).thread_groups.group_of(&dragged)?;
        let over = self.sidebar.group_drag.over.as_deref() == Some("ungroup");
        let el = div()
            .id("group-ungroup-zone")
            .mt(SP_2)
            .h(px(44.0))
            .flex()
            .items_center()
            .justify_center()
            .gap(SP_2)
            .rounded(px(9.0))
            .border_1()
            .border_dashed()
            .border_color(if over { c.accent } else { c.border_strong })
            .when(over, |d| d.bg(theme::alpha(c.accent, 0.08)))
            .text_size(T_XS)
            .text_color(if over { c.accent } else { c.subtle })
            .child(Icon::new(IconName::Unlink).size(ICON_SM))
            .child("Drop here to take it out of the group")
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<DraggedThread>, _, cx| {
                let inside = e.bounds.contains(&e.event.position);
                let drag = &mut this.sidebar.group_drag;
                let was = drag.over.as_deref() == Some("ungroup");
                if inside != was {
                    drag.over = if inside { Some("ungroup".into()) } else { None };
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|this, dragged: &DraggedThread, _, cx| this.leave_group(&dragged.tile.clone(), cx)));
        Some(el.into_any_element())
    }

    /// A drop on the list's empty space: a grouped thread leaves its group.
    pub(super) fn drop_on_list(&mut self, dragged: &DraggedThread, cx: &mut Context<Self>) {
        self.leave_group(&dragged.tile.clone(), cx);
    }

    /// Groups `dragged` with `target` (or adds it to the target's group) and shows the group.
    /// A refused drop (full group, settled thread) only clears the drag.
    pub(super) fn drop_thread_on(&mut self, dragged: &str, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.group_drag = GroupDrag { groupable: std::mem::take(&mut self.sidebar.group_drag.groupable), ..Default::default() };
        if dragged == target {
            cx.notify();
            return;
        }
        let hint = drop_hint(&self.state.read(cx).thread_groups, &self.sidebar.group_drag.groupable, dragged, target);
        if let Err(text) = hint {
            // Back onto its own group: nothing to say.
            if !text.is_empty() && text != Refusal::SameGroup.hint() {
                self.toast(text.to_string(), cx);
            }
            cx.notify();
            return;
        }
        let before = self.group_view_members(cx);
        let mut joined = None;
        self.update_state(cx, |s| joined = s.thread_groups.join(dragged, target).ok());
        if let Some(id) = joined {
            self.open_group(&id, Some(dragged.to_string()), window, cx);
        } else {
            self.after_group_change(before, window, cx);
        }
    }

    /// Takes a thread out of its group (a group of one dissolves).
    pub(super) fn leave_group(&mut self, tile: &str, cx: &mut Context<Self>) {
        self.sidebar.group_drag.dragging = None;
        self.sidebar.group_drag.over = None;
        let before = self.group_view_members(cx);
        self.update_state(cx, |s| {
            s.thread_groups.remove(tile);
        });
        self.sidebar.group_drag.fallback = before;
        cx.notify();
    }

    fn ungroup(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.group_view_members(cx);
        self.update_state(cx, |s| {
            s.thread_groups.dissolve(id);
        });
        self.sidebar.group_drag.fallback = before;
        cx.notify();
    }

    fn group_view_members(&self, cx: &App) -> Option<Vec<String>> {
        self.state.read(cx).group_view().map(|g| g.members.clone())
    }

    /// Shows a group's threads side by side and focuses `focus` (else the focused member, else
    /// the first).
    pub(super) fn open_group(&mut self, id: &str, focus: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.state.read(cx).thread_groups.get(id).cloned() else { return };
        let focused = self.state.read(cx).focused_pane_id.clone().filter(|f| group.members.contains(f));
        let Some(focus) = focus.or(focused).or_else(|| group.members.first().cloned()) else { return };
        self.focused_view = None;
        self.update_state(cx, |s| s.open_group(id));
        self.focus_group_member(&focus, window, cx);
    }

    fn focus_group_member(&mut self, tile: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.execute(Command::Focus(super::commands::PaneRef::Id(tile.to_string())), window, cx);
        if let Some(task) = parse_thread_tile_id(tile) {
            let task = task.to_string();
            self.focus_overview_thread_tile(&task, window, cx);
        }
    }

    /// After the shown group lost members: if it dissolved, show the thread left over (its own
    /// view, as a click on its row would), else stay.
    fn after_group_change(&mut self, before: Option<Vec<String>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(before) = before else { return };
        if self.state.read(cx).group_view().is_some() || self.state.read(cx).view() != View::Overview {
            return;
        }
        self.update_state(cx, |s| s.active_group = None);
        let groupable = &self.sidebar.group_drag.groupable;
        let Some(left) = before.into_iter().find(|m| groupable.contains(m)) else { return };
        match parse_thread_tile_id(&left) {
            Some(task) => {
                let task = task.to_string();
                self.home_drill(&task, Some(None), cx);
            }
            None => self.home_focus_pane(&left, window, cx),
        }
    }

    /// Every frame: closed threads leave their groups (once the tasks are loaded, so a restart
    /// doesn't drop them early); a dissolved group's view falls back to its last thread.
    pub(super) fn sync_thread_groups(&mut self, threads: &ThreadList, window: &mut Window, cx: &mut Context<Self>) {
        let mut before = self.sidebar.group_drag.fallback.take();
        if self.home.loaded && !self.state.read(cx).thread_groups.is_empty() {
            let live: HashSet<String> = overview_tile_ids(self.state.read(cx), &self.home.tasks, threads).into_iter().collect();
            let stale = self.state.read(cx).thread_groups.groups.iter().flat_map(|g| &g.members).any(|m| !live.contains(m));
            if stale {
                before = before.or_else(|| self.group_view_members(cx));
                self.sidebar.group_drag.groupable = live.clone();
                self.state.update(cx, |s, _| {
                    s.thread_groups.retain_members(|m| live.contains(m));
                });
            }
        }
        if before.is_some() {
            self.after_group_change(before, window, cx);
        }
    }

    /// Debug aid: `WINFER_NATIVE_GROUP=N` groups the active workspace's first N panes (2..4) and
    /// shows them; `WINFER_NATIVE_GROUP_DRAG=<n>` shows pane n dragged over the group's card.
    #[cfg(debug_assertions)]
    pub(super) fn group_demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(n) = std::env::var("WINFER_NATIVE_GROUP") else { return };
        let n: usize = n.parse().unwrap_or(MAX_MEMBERS).clamp(2, MAX_MEMBERS);
        let ids: Vec<String> = self.state.read(cx).active().map(|w| w.panes.iter().filter(|p| !p.headless && !p.archived).map(|p| p.id.clone()).collect()).unwrap_or_default();
        if ids.len() < 2 {
            return;
        }
        let mut group = None;
        self.update_state(cx, |s| {
            for id in ids.iter().take(n).skip(1) {
                group = s.thread_groups.join(id, &ids[0]).ok().or(group.take());
            }
        });
        let Some(group) = group else { return };
        self.open_group(&group, None, window, cx);
        if let Some(dragged) = std::env::var("WINFER_NATIVE_GROUP_DRAG").ok().and_then(|i| i.parse::<usize>().ok()).and_then(|i| ids.get(i)) {
            let drag = &mut self.sidebar.group_drag;
            drag.dragging = Some(dragged.clone());
            drag.over = Some(group);
            drag.pinned = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HashSet, ThreadId, drop_hint, thread_of, thread_tile_id};
    use winfer_core::groups::ThreadGroups;

    #[test]
    fn drop_hints_say_what_a_drop_does_or_why_not() {
        let live: HashSet<String> = ["a", "b", "c", "d", "e", "thread:t1"].into_iter().map(String::from).collect();
        let mut gs = ThreadGroups::default();
        assert_eq!(drop_hint(&gs, &live, "thread:t1", "a"), Ok("Show side by side".into()));
        gs.join("b", "a").unwrap();
        assert_eq!(drop_hint(&gs, &live, "c", "b"), Ok("Add to group · 3 of 4".into()));
        gs.join("c", "a").unwrap();
        gs.join("d", "a").unwrap();
        assert_eq!(drop_hint(&gs, &live, "e", "a"), Err("Group is full"));
        assert_eq!(drop_hint(&gs, &live, "b", "d"), Err("Already in this group"));
        // Settled (not shown in the overview) threads can't join, nor be joined.
        assert_eq!(drop_hint(&gs, &live, "settled", "e"), Err("Only active threads can be grouped"));
        assert_eq!(drop_hint(&gs, &live, "e", "settled"), Err("Only active threads can be grouped"));
        // A member dragged onto a lone thread moves there.
        assert_eq!(drop_hint(&gs, &live, "b", "e"), Ok("Show side by side".into()));
    }

    #[test]
    fn sidebar_threads_map_to_their_tile_ids() {
        assert_eq!(thread_of(&thread_tile_id("t9")), ThreadId::Task("t9".into()));
        assert_eq!(thread_of("p-1"), ThreadId::Pane("p-1".into()));
    }
}
