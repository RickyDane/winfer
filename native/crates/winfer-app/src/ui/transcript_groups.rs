//! The groups in the Transcripts page's list: made, named, folded, ordered and deleted here, and
//! filled by dragging transcripts onto them or from a transcript's menu. Without a group the list
//! is a plain one. `winfer_core::transcripts::Store` keeps them.

use super::super::menu::tidy;
use super::*;
use winfer_core::transcripts::Group;

/// What the list says about a transcript.
pub(super) struct Row {
    pub id: String,
    pub name: String,
    pub sub: String,
    pub group: Option<String>,
}

/// A group's name being typed.
pub(in crate::ui) struct Naming {
    group: String,
    input: Entity<InputState>,
    /// Just made: Escape takes it back.
    fresh: bool,
}

/// A transcript dragged by its row.
#[derive(Clone)]
struct DraggedTranscript {
    id: String,
    name: String,
    c: Colors,
}

/// A group dragged by its heading, and its place in the list.
#[derive(Clone)]
struct DraggedGroup {
    id: String,
    name: String,
    at: usize,
    c: Colors,
}

/// What follows the pointer.
fn dragged_label(icon: IconName, name: &str, c: Colors) -> Div {
    div().flex().items_center().gap(SP_3).max_w(px(240.0)).px(SP_4).py(SP_2).rounded(R_SM).border_1().border_color(c.accent).bg(c.float).opacity(0.95).text_size(T_SM).text_color(c.fg)
        .child(Icon::new(icon).size(ICON_XS).text_color(c.accent))
        .child(div().min_w_0().truncate().child(name.to_string()))
}

impl Render for DraggedTranscript {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        dragged_label(IconName::Captions, &self.name, self.c)
    }
}

impl Render for DraggedGroup {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        dragged_label(IconName::Folder, &self.name, self.c)
    }
}

/// How far a group at `from` moves when it's dropped on the one at `onto`: it takes that place.
/// On "Ungrouped" (`None`), which stays on top, it becomes the first group.
fn drop_distance(from: usize, onto: Option<usize>) -> isize {
    onto.unwrap_or(0) as isize - from as isize
}

impl Root {
    /// The rows of the list, in their groups if there are any.
    pub(super) fn transcript_rows(&mut self, rows: Vec<Row>, open: Option<&str>, searching: bool, can_record: bool, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let groups = self.transcripts.store().groups().to_vec();
        if groups.is_empty() {
            return rows.into_iter().map(|r| self.transcript_row(r, open, c, cx)).collect();
        }
        let mut out = Vec::new();
        let (mut loose, mut filed): (Vec<Row>, Vec<Row>) = rows.into_iter().partition(|r| r.group.is_none());
        // What isn't filed yet comes first: a new recording lands there.
        if !searching || !loose.is_empty() {
            let head = div().h(px(26.0)).flex_shrink_0().flex().items_center().px(SP_4).text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.subtle)
                .child(div().flex_1().child("Ungrouped"))
                .when(!loose.is_empty(), |d| d.child(div().text_size(T_XS).child(loose.len().to_string())));
            let rows = loose.drain(..).map(|r| self.transcript_row(r, open, c, cx)).collect();
            out.push(self.transcript_section(None, head.into_any_element(), rows, c, cx));
        }
        let last = groups.len() - 1;
        for (at, group) in groups.into_iter().enumerate() {
            let (mine, others): (Vec<Row>, Vec<Row>) = filed.into_iter().partition(|r| r.group.as_ref() == Some(&group.id));
            filed = others;
            if searching && mine.is_empty() {
                continue;
            }
            let count = mine.len();
            // A search shows what it finds, folded or not.
            let folded = group.folded && !searching;
            let head = self.group_head(&group, count, folded, (at, last), can_record, c, window, cx);
            let mut rows: Vec<AnyElement> = Vec::new();
            if !folded {
                rows.extend(mine.into_iter().map(|r| self.transcript_row(r, open, c, cx)));
                if rows.is_empty() {
                    rows.push(div().px(SP_4).py(SP_3).text_size(T_SM).text_color(c.subtle).child("Drag transcripts here").into_any_element());
                }
            }
            out.push(self.transcript_section(Some((at, group.id)), head, rows, c, cx));
        }
        out
    }

    /// A heading and its rows; a transcript dropped anywhere on it joins the group, and a group
    /// dropped on it takes its place, which a line shows.
    fn transcript_section(&mut self, group: Option<(usize, String)>, head: AnyElement, rows: Vec<AnyElement>, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let (at, group) = group.unzip();
        div().id(SharedString::from(format!("transcripts-in-{}", group.as_deref().unwrap_or("ungrouped")))).flex_shrink_0().flex().flex_col().gap(SP_1).rounded(R_SM)
            // Room for the line, so nothing moves when it shows.
            .border_t_2().border_b_2().border_color(gpui::transparent_black())
            .drag_over::<DraggedTranscript>(move |d, _, _, _| d.bg(alpha(c.accent, 0.1)))
            .on_drop(cx.listener(move |this, t: &DraggedTranscript, _, cx| this.group_transcript(&t.id, group.as_deref(), cx)))
            .drag_over::<DraggedGroup>(move |d, g, _, _| match drop_distance(g.at, at) {
                0 => d,
                // Moving up it lands above this one, but always below "Ungrouped".
                by if by < 0 && at.is_some() => d.rounded(px(0.0)).border_b_0().pb(px(2.0)).border_color(c.accent),
                _ => d.rounded(px(0.0)).border_t_0().pt(px(2.0)).border_color(c.accent),
            })
            .on_drop(cx.listener(move |this, g: &DraggedGroup, _, cx| this.move_group(&g.id, drop_distance(g.at, at), cx)))
            .child(head)
            .children(rows)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn group_head(&mut self, group: &Group, count: usize, folded: bool, (at, last): (usize, usize), can_record: bool, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(n) = self.transcripts.naming.as_ref().filter(|n| n.group == group.id) {
            let field = kit::field_box(c, false).child(div().flex_1().min_w_0().child(Input::new(&n.input).appearance(false).text_size(T_SM)));
            let on = n.input.read(cx).focus_handle(cx).is_focused(window);
            return div().flex_shrink_0()
                .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                    cx.stop_propagation();
                    this.cancel_group_name(window, cx);
                }))
                .child(kit::focused(field, c, on))
                .into_any_element();
        }
        let (first, last) = (at == 0, at == last);
        let dragged = DraggedGroup { id: group.id.clone(), name: group.name.clone(), at, c };
        let hover = SharedString::from(format!("group-{}", group.id));
        let (fold, menu, more) = (group.id.clone(), group.clone(), group.clone());
        div().id(SharedString::from(format!("transcript-group-{}", group.id))).group(hover.clone())
            .h(px(26.0)).flex_shrink_0().flex().items_center().gap(SP_2).px(SP_4).rounded(R_SM).cursor_pointer().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.muted)
            .hover(move |d| d.text_color(c.fg))
            .on_drag(dragged, |g, _, _, cx| cx.new(|_| g.clone()))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if e.click_count() == 2 {
                    // The first click folded or unfolded it.
                    this.change_group(&fold, |g| g.folded = !g.folded, cx);
                    return this.name_group(&fold, false, window, cx);
                }
                this.change_group(&fold, |g| g.folded = !g.folded, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                let items = this.group_menu(&menu, count, (first, last), can_record);
                this.open_menu(e.position, Some(menu.name.clone()), items, cx);
            }))
            .child(Icon::new(if folded { IconName::ChevronRight } else { IconName::ChevronDown }).size(ICON_XS).text_color(c.subtle))
            .child(div().flex_1().min_w_0().truncate().child(group.name.clone()))
            .child(
                kit::icon_button(c, SharedString::from(format!("transcript-group-more-{}", group.id)), true).size(px(20.0)).opacity(0.0).group_hover(hover, |d| d.opacity(1.0))
                    .child(Icon::new(IconName::Ellipsis).size(ICON_XS))
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        let items = this.group_menu(&more, count, (first, last), can_record);
                        this.open_menu(e.position(), Some(more.name.clone()), items, cx);
                    })),
            )
            .when(count > 0, |d| d.child(div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).child(count.to_string())))
            .into_any_element()
    }

    fn group_menu(&self, group: &Group, count: usize, (first, last): (bool, bool), can_record: bool) -> Vec<MenuItem> {
        let id = |g: &Group| g.id.clone();
        let (record, name, up, down, gone) = (id(group), id(group), id(group), id(group), group.clone());
        vec![
            MenuItem::run("Transcribe into it", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.transcribe_into(&record, window, cx)).disabled(!can_record || self.transcripts.recording()),
            MenuItem::run("Rename", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.name_group(&name, false, window, cx)),
            MenuItem::run("Move up", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.move_group(&up, -1, cx)).disabled(first),
            MenuItem::run("Move down", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.move_group(&down, 1, cx)).disabled(last),
            MenuItem::Separator,
            MenuItem::run(if count > 0 { "Delete group…" } else { "Delete group" }, move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.delete_group(&gone, count, window, cx)).danger(),
        ]
    }

    fn transcript_row(&mut self, row: Row, open: Option<&str>, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let Row { id, name, sub, .. } = row;
        let on = open == Some(id.as_str());
        let live = self.transcripts.records(&id);
        let busy = self.transcripts.making.contains_key(&id);
        let (pick, menu) = (id.clone(), id.clone());
        let dragged = DraggedTranscript { id: id.clone(), name: name.clone(), c };
        div().id(SharedString::from(format!("transcript-{id}"))).flex_shrink_0().flex().flex_col().px(SP_4).py(SP_3).rounded(R_SM).cursor_pointer()
            .when(on, |d| d.bg(c.active))
            .when(!on, |d| d.hover(move |d| d.bg(c.hover)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_transcript(&pick);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                let mut items = this.group_choices(&menu);
                let gone = menu.clone();
                items.push(MenuItem::Separator);
                items.push(MenuItem::run("Delete transcript…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.delete_transcript(&gone, window, cx)).danger().disabled(this.transcripts.records(&menu)));
                this.open_menu(e.position, Some("Move to group".into()), tidy(items), cx);
            }))
            .on_drag(dragged, |t, _, _, cx| cx.new(|_| t.clone()))
            .child(
                div().flex().items_center().gap(SP_3)
                    .when(live, |d| d.child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(c.danger)))
                    .child(div().flex_1().min_w_0().truncate().text_size(T_MD).text_color(c.fg).child(name))
                    .when(busy, |d| d.child(spinner(c.subtle, 11.0, SharedString::from(format!("transcript-spin-{id}"))))),
            )
            .child(div().truncate().text_size(T_XS).text_color(c.subtle).child(sub))
            .into_any_element()
    }

    /// The groups a transcript can go to, as menu items.
    pub(super) fn group_choices(&mut self, id: &str) -> Vec<MenuItem> {
        let store = self.transcripts.store();
        let now = store.get(id).and_then(|t| store.group_of(t)).map(|g| g.id.clone());
        let groups = store.groups().to_vec();
        let mut items = Vec::new();
        if !groups.is_empty() {
            let t = id.to_string();
            items.push(MenuItem::run("Ungrouped", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.group_transcript(&t, None, cx)).checked(now.is_none()));
        }
        for g in groups {
            let (t, on) = (id.to_string(), now.as_ref() == Some(&g.id));
            items.push(MenuItem::run(g.name.clone(), move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.group_transcript(&t, Some(&g.id), cx)).checked(on));
        }
        items.push(MenuItem::Separator);
        let t = id.to_string();
        items.push(MenuItem::run("New group…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.new_group(Some(&t), window, cx)));
        tidy(items)
    }

    // ───────────────────────── Changes ─────────────────────────

    /// Makes a group (with `transcript` in it) and lets the user type its name.
    pub(super) fn new_group(&mut self, transcript: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let id = match self.transcripts.store().add_group("New group", now_ms()) {
            Ok(id) => id,
            Err(e) => return self.toast_err("Couldn't make the group", e, cx),
        };
        if let Some(t) = transcript {
            self.group_transcript(t, Some(&id), cx);
        }
        // A search would hide an empty group.
        if let Some(search) = self.transcripts.search.clone().filter(|s| !s.read(cx).value().is_empty()) {
            search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.name_group(&id, true, window, cx);
    }

    fn name_group(&mut self, id: &str, fresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.transcripts.store().groups().iter().find(|g| g.id == id).map(|g| g.name.clone()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name this group").default_value(name));
        cx.subscribe(&input, |this: &mut Self, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                return;
            }
            let Some(n) = this.transcripts.naming.take_if(|n| n.input == input) else { return };
            let typed = input.read(cx).value().to_string();
            this.change_group(&n.group, |g| g.rename(&typed), cx);
        })
        .detach();
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.transcripts.naming = Some(Naming { group: id.to_string(), input, fresh });
        cx.notify();
    }

    fn cancel_group_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.transcripts.naming.take() else { return };
        if n.fresh {
            self.drop_group(&n.group, cx);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn change_group(&mut self, id: &str, change: impl FnOnce(&mut Group), cx: &mut Context<Self>) {
        if let Err(e) = self.transcripts.store().update_group(id, change) {
            self.toast_err("Couldn't save the group", e, cx);
        }
        cx.notify();
    }

    fn move_group(&mut self, id: &str, by: isize, cx: &mut Context<Self>) {
        if let Err(e) = self.transcripts.store().move_group(id, by) {
            self.toast_err("Couldn't save the order", e, cx);
        }
        cx.notify();
    }

    fn group_transcript(&mut self, id: &str, group: Option<&str>, cx: &mut Context<Self>) {
        if let Err(e) = self.transcripts.store().put(id, group) {
            self.toast_err("Couldn't move the transcript", e, cx);
        }
        cx.notify();
    }

    fn delete_group(&mut self, group: &Group, count: usize, window: &mut Window, cx: &mut Context<Self>) {
        let id = group.id.clone();
        if count == 0 {
            return self.drop_group(&id, cx);
        }
        let what = if count == 1 { "Its transcript stays and is".to_string() } else { format!("Its {count} transcripts stay and are") };
        self.confirm(&format!("Delete the group “{}”?", group.name), format!("{what} listed under Ungrouped."), "Delete group", window, cx, move |this, cx| this.drop_group(&id, cx));
    }

    fn drop_group(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Err(e) = self.transcripts.store().remove_group(id) {
            self.toast_err("Couldn't delete the group", e, cx);
        }
        cx.notify();
    }

    fn transcribe_into(&mut self, group: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = self.start_transcribing(window, cx) {
            return self.toast_err("Couldn't start transcribing", e, cx);
        }
        if let Some(id) = self.transcripts.recording.as_ref().map(|r| r.id.clone()) {
            self.group_transcript(&id, Some(group), cx);
            self.open_transcript(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::drop_distance;
    use winfer_core::transcripts::Store;

    #[test]
    fn a_dropped_group_takes_the_place_of_the_one_under_it() {
        let dir = std::env::temp_dir().join(format!("winfer-transcript-group-drop-{}", std::process::id()));
        for (from, onto, order) in [(0, Some(2), "bcad"), (3, Some(1), "adbc"), (2, None, "cabd"), (1, Some(1), "abcd"), (0, None, "abcd")] {
            let _ = std::fs::remove_dir_all(&dir);
            let mut store = Store::open(&dir);
            let ids = ["a", "b", "c", "d"].map(|name| store.add_group(name, 5).unwrap());
            store.move_group(&ids[from], drop_distance(from, onto)).unwrap();
            assert_eq!(store.groups().iter().map(|g| g.name.as_str()).collect::<String>(), order);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
