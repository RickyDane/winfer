//! "Add workspace": browse this machine's folders and open one as a workspace, or clone a git
//! repository into the folder shown. "New workspace on ‹machine›" is the same dialog for a paired
//! machine, asking it (`fs.list`, `workspace.new`, `git.clone`); the New thread dialog and the
//! welcome screen open that one too, and select what it added.

use super::new_thread::{RemoteTarget, TargetChoice};
use super::settings_kit::{utab, utab_bar};
use crate::theme::{T_MD, T_SM};
use super::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use winfer_core::folders::{self, is_absolute_anywhere, looks_like_git_url as is_git_url};

/// Where the dialog was opened from: what happens with the workspace it adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FolderFor {
    /// A machine's menu: it's only added.
    Workspace,
    /// The New thread dialog (still open below): it's selected there.
    NewThread,
    /// The welcome screen's project menu: it's selected there.
    Welcome,
}

pub(super) struct FolderDialog {
    opened_for: FolderFor,
    /// The paired machine whose folders these are; None: this one's.
    peer: Option<String>,
    name: String,
    /// The Folder tab's field: a filter or a path.
    input: Entity<InputState>,
    /// The Clone tab's field.
    url: Entity<InputState>,
    /// The Clone tab is open.
    cloning: bool,
    /// The folder shown (as the machine writes it, `~` for home).
    path: String,
    parent: Option<String>,
    dirs: Option<Vec<(String, bool)>>,
    error: Option<String>,
    /// The `fs.list` whose answer is awaited.
    listing: Option<String>,
    /// A deploy key request under way.
    pub key_request: Option<String>,
    /// A clone or workspace request under way.
    busy: Option<String>,
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with(['/', '\\']) { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// The workspace a machine's answer says it added (or already had for that folder).
fn added_target(peer: &str, machine: &str, ack: &Value) -> Option<RemoteTarget> {
    let text = |key: &str| ack[key].as_str().filter(|v| !v.is_empty()).map(str::to_string);
    Some(RemoteTarget { peer: peer.into(), machine: machine.into(), workspace_id: text("workspaceId")?, workspace_name: text("name")? })
}

/// Where the local dialog starts: the folder the open workspace is in, as projects tend to be
/// kept side by side; home when there's no telling.
fn start_folder(root: Option<&str>) -> String {
    let home = folders::expand("~");
    root.map(folders::expand)
        .filter(|r| r.is_dir() && *r != home)
        .and_then(|r| r.parent().map(Path::to_path_buf))
        .map_or_else(|| "~".into(), |p| folders::display(&p))
}

impl Root {
    /// "Add workspace" on this machine.
    pub(super) fn open_local_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = {
            let s = self.state.read(cx);
            start_folder(s.workspaces.iter().find(|w| w.id == s.active_workspace_id && w.is_user_workspace()).map(|w| w.root_dir.as_str()))
        };
        self.open_folder_dialog(None, "this machine".into(), &start, FolderFor::Workspace, window, cx);
    }

    pub(super) fn open_remote_folder(&mut self, peer: &str, opened_for: FolderFor, window: &mut Window, cx: &mut Context<Self>) {
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "that machine".into());
        self.open_folder_dialog(Some(peer.into()), name, "~", opened_for, window, cx);
    }

    fn open_folder_dialog(&mut self, peer: Option<String>, name: String, start: &str, opened_for: FolderFor, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter, or type a folder path"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                // A git URL belongs in the other tab.
                let text = input.read(cx).value().trim().to_string();
                if is_git_url(&text) {
                    input.update(cx, |i, cx| i.set_value("", window, cx));
                    if let Some(d) = this.connect.folder.as_ref() {
                        d.url.update(cx, |i, cx| i.set_value(text, window, cx));
                    }
                    this.folder_tab(true, window, cx);
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let text = input.read(cx).value().trim().to_string();
                this.folder_enter(&text, window, cx);
            }
            _ => {}
        })
        .detach();
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("https://github.com/owner/repo.git or git@…"));
        cx.subscribe_in(&url, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Some(d) = this.connect.folder.as_mut() {
                    d.error = None;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.folder_submit(window, cx),
            _ => {}
        })
        .detach();
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.connect.folder = Some(FolderDialog { opened_for, peer, name, input, url, cloning: false, path: start.into(), parent: None, dirs: None, error: None, listing: None, busy: None, key_request: None });
        self.folder_list(start, window, cx);
    }

    /// Switches between the Folder and Clone tabs.
    fn folder_tab(&mut self, cloning: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.connect.folder.as_mut() else { return };
        d.cloning = cloning;
        d.error = None;
        let field = if cloning { &d.url } else { &d.input };
        field.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Closes the dialog; the keyboard goes back to where it was opened from.
    pub(super) fn close_remote_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.connect.folder.take() else { return false };
        match d.opened_for {
            FolderFor::Workspace => {}
            FolderFor::NewThread => {
                if let Some(nt) = self.sidebar.new_thread.as_ref() {
                    nt.where_list.focus(window, cx);
                }
            }
            FolderFor::Welcome => self.close_welcome_targets(window, cx),
        }
        cx.notify();
        true
    }

    fn folder_list(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = self.connect.folder.as_ref().map(|d| d.peer.clone()) else { return };
        let id = match peer {
            Some(peer) => self.connect_request(&peer, json!({"t": "fs.list", "path": path}), None),
            None => {
                let (id, path) = (self.local_folder_id(), path.to_string());
                let answer = id.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let mut msg = cx.background_executor().spawn(async move { folders::list(&path) }).await;
                    msg["id"] = json!(answer);
                    let _ = this.update_in(cx, |this, window, cx| this.on_folder_reply(None, &msg, window, cx));
                })
                .detach();
                id
            }
        };
        if let Some(d) = self.connect.folder.as_mut() {
            d.listing = Some(id);
            d.error = None;
        }
        cx.notify();
    }

    /// Tells this machine's answers apart, as `connect_request`'s ids do a paired one's.
    fn local_folder_id(&mut self) -> String {
        self.connect.seq += 1;
        format!("local{}", self.connect.seq)
    }

    /// Enter in the Folder tab: a path goes to that folder, a filter with one match goes into
    /// it, and nothing typed opens the folder shown.
    fn folder_enter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.connect.folder.as_ref() else { return };
        if is_absolute_anywhere(text) {
            return self.folder_list(text, window, cx);
        }
        let q = text.to_lowercase();
        let matches: Vec<String> = d.dirs.iter().flatten().filter(|(n, _)| n.to_lowercase().contains(&q)).map(|(n, _)| n.clone()).collect();
        if text.is_empty() {
            self.folder_submit(window, cx);
        } else if let [only] = &matches[..] {
            let path = join(&d.path, only);
            self.folder_go(&path, window, cx);
        }
    }

    fn folder_go(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.connect.folder.as_ref() {
            d.input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.folder_list(path, window, cx);
    }

    /// The main button: opens the folder shown (or the path typed), or clones into it.
    fn folder_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.connect.folder.as_ref().filter(|d| d.busy.is_none()) else { return };
        let path = d.path.clone();
        if d.cloning {
            let url = d.url.read(cx).value().trim().to_string();
            if is_git_url(&url) {
                self.folder_clone(&url, &path, window, cx);
            }
            return;
        }
        let typed = d.input.read(cx).value().trim().to_string();
        let path = if is_absolute_anywhere(&typed) { typed } else { path };
        self.folder_open(&path, window, cx);
    }

    fn folder_open(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = self.connect.folder.as_ref().map(|d| d.peer.clone()) else { return };
        let Some(peer) = peer else {
            // Collected again, so its separators are the system's.
            let dir: PathBuf = folders::expand(path).components().collect();
            if dir.is_dir() {
                self.close_remote_folder(window, cx);
                self.show_local_workspace(&dir, cx);
            } else if let Some(d) = self.connect.folder.as_mut() {
                d.error = Some(format!("There's no folder {path}."));
                cx.notify();
            }
            return;
        };
        let id = self.connect_request(&peer, json!({"t": "workspace.new", "path": path}), None);
        if let Some(d) = self.connect.folder.as_mut() {
            d.busy = Some(id);
        }
        cx.notify();
    }

    /// Switches to the workspace for a folder here, added when it isn't one yet.
    fn show_local_workspace(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let path = dir.display().to_string();
        self.update_state(cx, |s| {
            let (id, _) = super::new_thread::find_or_create_workspace_for_folder(s, &path);
            s.set_active_workspace(&id);
        });
    }

    fn folder_clone(&mut self, url: &str, parent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = self.connect.folder.as_ref().map(|d| d.peer.clone()) else { return };
        let id = match peer {
            Some(peer) => self.connect_request(&peer, json!({"t": "git.clone", "url": url, "parent": parent}), None),
            None => {
                let (id, url, parent) = (self.local_folder_id(), url.to_string(), parent.to_string());
                let request = id.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let cloned = cx.background_executor().spawn(async move { folders::clone(&url, None, &parent) }).await;
                    let _ = this.update_in(cx, |this, window, cx| this.local_clone_done(&request, cloned, window, cx));
                })
                .detach();
                id
            }
        };
        if let Some(d) = self.connect.folder.as_mut() {
            d.busy = Some(id);
            d.error = None;
        }
        cx.notify();
    }

    /// A clone here ended. The dialog may have been closed meanwhile: then the workspace is
    /// added without switching to it, and a toast says so.
    fn local_clone_done(&mut self, request: &str, cloned: Result<PathBuf, String>, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = self.connect.folder.as_mut().filter(|d| d.busy.as_deref() == Some(request));
        match (cloned, waiting) {
            (Ok(dir), Some(_)) => {
                self.close_remote_folder(window, cx);
                self.show_local_workspace(&dir, cx);
            }
            (Ok(dir), None) => {
                let (_, name) = self.workspace_for_dir(&dir, None, cx);
                self.toast_ok(format!("Cloned {name} into {}", folders::display(&dir)), cx);
            }
            (Err(e), Some(d)) => {
                d.busy = None;
                d.error = Some(e);
            }
            (Err(e), None) => self.toast_err("Couldn't clone the repository", e, cx),
        }
        cx.notify();
    }

    #[cfg(debug_assertions)]
    pub(super) fn folder_clone_dev(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.folder_clone(url, "~", window, cx);
    }

    /// Development aid: opens the local dialog, on its Clone tab with a URL when one is given; a
    /// `!` after the URL also presses Clone.
    #[cfg(debug_assertions)]
    pub(super) fn open_local_folder_dev(&mut self, url: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_local_folder(window, cx);
        if let Some(given) = url {
            let url = given.trim_end_matches('!');
            if let Some(d) = self.connect.folder.as_ref() {
                d.url.update(cx, |i, cx| i.set_value(url.to_string(), window, cx));
            }
            self.folder_tab(true, window, cx);
            if given.ends_with('!') {
                // Once the folder to clone into is listed.
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                    let _ = this.update_in(cx, |this, window, cx| this.folder_submit(window, cx));
                })
                .detach();
            }
        }
    }

    /// An answer for the dialog (`fs`, or the ack of its workspace/clone request); false if it isn't one.
    pub(super) fn on_folder_reply(&mut self, peer: Option<&str>, msg: &Value, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.connect.folder.as_mut().filter(|d| d.peer.as_deref() == peer) else { return false };
        let id = msg["id"].as_str().unwrap_or_default();
        if msg["t"] == "fs" && d.listing.as_deref() == Some(id) {
            d.listing = None;
            match msg["error"].as_str() {
                Some(e) => d.error = Some(e.to_string()),
                None => {
                    // The path typed to get here would filter everything out.
                    if is_absolute_anywhere(&d.input.read(cx).value()) {
                        d.input.update(cx, |i, cx| i.set_value("", window, cx));
                    }
                    d.path = msg["path"].as_str().unwrap_or("~").to_string();
                    d.parent = msg["parent"].as_str().map(str::to_string);
                    d.dirs = Some(msg["dirs"].as_array().into_iter().flatten().map(|x| (x["name"].as_str().unwrap_or_default().to_string(), x["git"] == true)).collect());
                }
            }
            cx.notify();
            return true;
        }
        // The rest only a paired machine answers.
        let Some(peer) = peer else { return false };
        if msg["t"] == "server.key" || (msg["t"] == "ack" && d.key_request.as_deref() == Some(id)) {
            d.key_request = None;
            match msg["key"].as_str() {
                Some(key) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(key.to_string()));
                    self.toast("Deploy key copied. Add it to the repository (read access), then clone.", cx);
                }
                None => d.error = Some(msg["error"].as_str().unwrap_or("Couldn't get its deploy key").to_string()),
            }
            cx.notify();
            return true;
        }
        if msg["t"] == "ack" && d.busy.as_deref() == Some(id) {
            d.busy = None;
            if msg["ok"] == true {
                let (name, opened_for) = (d.name.clone(), d.opened_for);
                let what = msg["path"].as_str().map_or_else(|| "the workspace".to_string(), |p| p.to_string());
                self.close_remote_folder(window, cx);
                match added_target(peer, &name, msg).filter(|_| opened_for != FolderFor::Workspace) {
                    Some(target) => {
                        // Listed at once, so it can be picked and started in before the mirror below comes.
                        if let Some(m) = self.connect.mirrors.get_mut(peer)
                            && !m.workspaces.iter().any(|(id, _)| *id == target.workspace_id)
                        {
                            m.workspaces.push((target.workspace_id.clone(), target.workspace_name.clone()));
                        }
                        let target = TargetChoice::Remote(target);
                        if opened_for == FolderFor::NewThread {
                            self.select_new_thread_target(target, window, cx);
                        } else {
                            self.set_welcome_target(target, cx);
                        }
                    }
                    None => self.toast(format!("New workspace on {name}: {what}. Start sessions there with its +."), cx),
                }
                // Its mirror comes with the workspace in it.
                self.connect_request(peer, json!({"t": "panes.get"}), None);
            } else {
                d.error = Some(msg["error"].as_str().unwrap_or("it didn't work").to_string());
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn render_remote_folder(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.connect.folder.as_ref()?;
        let c = *c;
        let (cloning, local, busy) = (d.cloning, d.peer.is_none(), d.busy.is_some());
        let q = if cloning { String::new() } else { d.input.read(cx).value().trim().to_lowercase() };
        // A path being typed isn't a filter.
        let q = if is_absolute_anywhere(&q) { String::new() } else { q };
        let url = d.url.read(cx).value().trim().to_string();
        let url_ok = is_git_url(&url);
        let mut list = div().id("folder-list").overflow_y_scroll().max_h(px(340.0)).p_1p5().flex().flex_col();
        if let Some(parent) = d.parent.clone() {
            list = list.child(
                div().id("folder-up").flex().items_center().gap_2().rounded_md().px_3().py_1p5().text_size(T_MD).cursor_pointer().text_color(c.muted).hover(move |s| s.bg(c.hover))
                    .on_click(cx.listener(move |this, _, window, cx| this.folder_go(&parent, window, cx)))
                    .child(Icon::new(IconName::ArrowUp).size(px(13.0)).text_color(c.subtle)).child(".."),
            );
        }
        if d.listing.is_some() && d.dirs.is_none() {
            list = list.child(div().px_3().py_2().text_xs().text_color(c.subtle).child(if local { "Reading folders…".to_string() } else { format!("Asking {}…", d.name) }));
        } else {
            for (i, (name, git)) in d.dirs.iter().flatten().filter(|(n, _)| q.is_empty() || n.to_lowercase().contains(&q)).enumerate().take(300) {
                let path = join(&d.path, name);
                list = list.child(
                    div().id(("folder-row", i)).flex().items_center().gap_2().rounded_md().px_3().py_1p5().text_size(T_MD).cursor_pointer().text_color(c.fg).hover(move |s| s.bg(c.hover))
                        .on_click(cx.listener(move |this, _, window, cx| this.folder_go(&path, window, cx)))
                        .child(Icon::new(IconName::Folder).size(px(13.0)).text_color(if *git { c.accent } else { c.subtle }))
                        .child(div().flex_1().truncate().child(name.clone()))
                        .when(*git, |s| s.child(div().text_size(px(10.5)).text_color(c.subtle).child("git"))),
                );
            }
        }
        // A private repo over ssh needs the server's own key; here git uses the user's.
        let key_hint = (cloning && !local && (url.starts_with("git@") || url.starts_with("ssh://"))).then(|| {
            div().flex().items_center().gap_2().px_4().py_1p5().text_size(T_SM).text_color(c.subtle)
                .child(div().flex_1().child(format!("Private? Sync your git logins to {} (Settings → Accounts), or add its deploy key to the repository first.", d.name)))
                .child(div().id("folder-key").px_2().h(px(22.0)).flex().items_center().gap_1().rounded_md().border_1().border_color(c.border).cursor_pointer().text_color(c.fg).hover(move |s| s.bg(c.hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let Some(peer) = this.connect.folder.as_ref().and_then(|d| d.peer.clone()) else { return };
                        let id = this.connect_request(&peer, json!({"t": "server.key"}), None);
                        if let Some(d) = this.connect.folder.as_mut() {
                            d.key_request = Some(id);
                        }
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::KeyRound).size(px(11.0))).child("Copy deploy key"))
        });
        // The pickers it's opened from say "project".
        let (title, open) = match d.opened_for {
            FolderFor::Workspace => (if local { "Add workspace" } else { "New workspace" }, "Open as workspace"),
            FolderFor::NewThread | FolderFor::Welcome => ("Add project", "Open as project"),
        };
        let on = if local { String::new() } else { format!(" on {}", d.name) };
        let status = match (&d.error, folders::repo_name(&url).filter(|_| url_ok)) {
            (Some(e), _) => e.clone(),
            (None, _) if busy => if cloning { "Cloning…".into() } else { "Working on it…".into() },
            (None, Some(repo)) if cloning => format!("Clones to {}{on}", join(&d.path, &repo)),
            _ if cloning => format!("Clones into {}{on}", d.path),
            _ => format!("{}{on}", d.path),
        };
        let ready = !busy && (!cloning || url_ok);
        let footer = crate::ui::kit::modal_foot()
            .child(div().flex_1().min_w_0().truncate().text_size(px(11.5)).text_color(if d.error.is_some() { c.danger } else { c.subtle }).child(status))
            .child(crate::ui::kit::btn(c, "folder-open", crate::ui::kit::Look::Primary, crate::ui::kit::Size::Md, ready)
                .on_click(cx.listener(|this, _, window, cx| this.folder_submit(window, cx)))
                .child(if cloning { "Clone" } else { open }));
        let field = |icon, input: &Entity<InputState>| {
            // The field stands out from the list: a darker well with an icon.
            div().mx_3().mt_3().mb_1().h(px(38.0)).flex_shrink_0().px_2p5().flex().items_center().gap_2().rounded_lg()
                .bg(if c.light { hsla(0.0, 0.0, 0.0, 0.05) } else { hsla(0.0, 0.0, 0.0, 0.28) }).border_1().border_color(c.edge)
                .child(Icon::new(icon).size(px(14.0)).text_color(c.subtle))
                .child(div().flex_1().min_w_0().child(Input::new(input).appearance(false)))
        };
        let field = if cloning { field(IconName::Link, &d.url) } else { field(IconName::Search, &d.input) };
        let into = cloning.then(|| div().px_4().pt_2().text_size(T_SM).text_color(c.subtle).truncate().child(format!("Clone into {}", d.path)));
        let close = cx.listener(|this, _, window, cx| {
            this.close_remote_folder(window, cx);
        });
        let head = crate::ui::kit::modal_head(c, Some(if local { IconName::FolderPlus } else { IconName::Server }), format!("{title}{on}"))
            .child(crate::ui::kit::kbd_key(c, "esc"))
            .child(crate::ui::kit::modal_close(c, "folder-x").on_click(close));
        let tabs = utab_bar(c).mb(px(0.0)).px_4()
            .child(utab(c, "folder-tab-open", Some(IconName::Folder), "Folder", !cloning, None).on_click(cx.listener(|this, _, window, cx| this.folder_tab(false, window, cx))))
            .child(utab(c, "folder-tab-clone", Some(IconName::GitBranch), "Clone repository", cloning, None).on_click(cx.listener(|this, _, window, cx| this.folder_tab(true, window, cx))));
        let content = crate::ui::kit::modal_inset(c).child(tabs).child(field).children(key_hint).children(into).child(list);
        Some(
            crate::ui::kit::modal_backdrop(c, "folder-backdrop").items_start().pt(px(110.0))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                    this.close_remote_folder(window, cx);
                }))
                .child(crate::ui::kit::modal_frame(c, "folder").w(px(538.0)).child(head).child(content).child(footer))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{added_target, start_folder};
    use serde_json::json;

    #[test]
    fn it_starts_beside_the_open_project() {
        let project = std::env::temp_dir().join(format!("winfer-start-{}", std::process::id())).join("app");
        std::fs::create_dir_all(&project).unwrap();
        let parent = winfer_core::folders::display(project.parent().unwrap());
        assert_eq!(start_folder(project.to_str()), parent);
        std::fs::remove_dir_all(project.parent().unwrap()).unwrap();
        // A folder that's gone, the home folder itself, or no workspace: home.
        assert_eq!(start_folder(project.to_str()), "~");
        assert_eq!(start_folder(Some("~")), "~");
        assert_eq!(start_folder(None), "~");
    }

    #[test]
    fn an_added_workspace_becomes_the_target() {
        let t = added_target("p1", "dane-server", &json!({"t": "ack", "ok": true, "workspaceId": "w7", "name": "api"})).unwrap();
        assert_eq!((t.peer.as_str(), t.machine.as_str(), t.workspace_id.as_str(), t.workspace_name.as_str()), ("p1", "dane-server", "w7", "api"));
        // An answer that doesn't say which: nothing to select.
        assert!(added_target("p1", "dane-server", &json!({"t": "ack", "ok": true})).is_none());
    }
}
