//! Settings → Jarvis (plan 4.2, 4.5, section 8 default 1): the never-touch list (shipped entries
//! plus the user's, kept by the desktop helper and changed only from here), the helper's
//! permissions with the System Settings pane for each, the known limits, and the action log.

use crate::theme::{T_MD, T_SM};
use super::settings_kit::{badge, banner, panel, section};
use super::settings_more::{Btn, btn};
use super::*;
use gpui_kit::component::input::{Input, InputState};
use winfer_core::jarvis_policy::{LogDecision, LogEntry, NeverTouchEntry, NeverTouchList};
use winfer_desktop_helper::proto::{Access, Permission, Response, UiRequest};

use crate::desktop::helper;

/// What the page shows, read off the UI thread.
#[derive(Default)]
pub(super) struct JarvisPage {
    inputs: Option<(Entity<InputState>, Entity<InputState>)>,
    loaded: bool,
    loading: bool,
    entries: Vec<NeverTouchEntry>,
    removed: Vec<NeverTouchEntry>,
    helper_log: Vec<LogEntry>,
    info: helper::Info,
    error: Option<String>,
    /// An entry was added: empty the fields at the next frame.
    clear_inputs: bool,
}

/// Rows of the log shown.
const LOG_ROWS: usize = 40;

fn row(c: Colors, label: impl Into<SharedString>, hint: Option<String>, control: impl IntoElement) -> Div {
    div().flex().items_center().gap_4().px_4().py(px(10.0))
        .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
            .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(label.into()))
            .when_some(hint, |d, h| d.child(div().text_size(T_SM).text_color(c.subtle).whitespace_normal().child(h))))
        .child(div().flex_shrink_0().flex().items_center().gap_2().child(control))
}

fn access_badge(c: Colors, a: Option<Access>) -> Div {
    match a {
        Some(Access::Granted) => badge(c.success, "Allowed"),
        Some(Access::Denied) => badge(c.danger, "Not allowed"),
        Some(Access::NotDetermined) => badge(c.warning, "Not asked yet"),
        Some(Access::Restricted) => badge(c.danger, "Restricted"),
        Some(Access::Unknown) => badge(c.subtle, "Asked per app"),
        Some(Access::Unavailable) => badge(c.subtle, "Needs the app bundle"),
        None => badge(c.subtle, "Unknown"),
    }
}

fn decision_text(d: &LogDecision) -> String {
    match d {
        LogDecision::Allowed => "ran".into(),
        LogDecision::Asked => "asked".into(),
        LogDecision::Confirmed { channel } => format!("ran after a yes ({channel:?})").to_lowercase(),
        LogDecision::Declined => "declined".into(),
        LogDecision::Blocked { reason } => format!("blocked: {reason}"),
        LogDecision::NotOffered { reason } => format!("not offered: {reason}"),
        LogDecision::Refused { reason } => format!("refused: {reason}"),
    }
}

fn what_it_holds(e: &NeverTouchEntry) -> String {
    let mut parts: Vec<String> = e.app_names.iter().take(2).cloned().collect();
    parts.extend(e.domains.iter().take(3).cloned());
    if parts.is_empty() {
        parts.extend(e.bundle_ids.iter().take(2).cloned());
    }
    parts.join(", ")
}

fn open_system_settings(url: &str) {
    let _ = std::process::Command::new("open").arg(url).spawn();
}

impl Root {
    /// Reads the helper's status, list and log in the background (starting the helper).
    fn jarvis_page_load(&mut self, cx: &mut Context<Self>) {
        if self.desktop.jarvis_page.loading {
            return;
        }
        self.desktop.jarvis_page.loading = true;
        cx.spawn(async move |this, cx| {
            let (info, list, log) = backend::background(|| {
                let info = helper::refresh();
                let list = helper::with(|c| c.ui().never_touch());
                let log = helper::with(|c| c.ui().log(LOG_ROWS));
                (info, list, log)
            })
            .await
            .unwrap_or_else(|e| (helper::info(), Err(e.to_string()), Err(String::new())));
            let _ = this.update(cx, |this, cx| {
                let p = &mut this.desktop.jarvis_page;
                p.loading = false;
                p.loaded = true;
                p.info = info;
                match list {
                    Ok(Response::NeverTouch { entries, removed_defaults, list }) => {
                        helper::remember_list(&list);
                        p.entries = entries;
                        p.removed = removed_defaults;
                    }
                    // No helper (dev build): the list as its file has it, read only.
                    _ => {
                        let l: NeverTouchList = helper::never_touch();
                        p.entries = l.entries();
                        p.removed = l.removed_defaults();
                    }
                }
                if let Ok(Response::Log { entries }) = log {
                    p.helper_log = entries;
                }
                this.jarvis_sync_policy(cx);
                this.jarvis_settle();
                cx.notify();
            });
        })
        .detach();
    }

    /// Settings → Jarvis → Act without asking, kept (sealed) by the helper.
    fn jarvis_set_auto_approve(&mut self, on: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let r = backend::background(move || helper::with(|c| c.ui().send(UiRequest::SetAutoApprove { on }))).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(Response::Ok) => {
                        helper::remember_auto_approve(on);
                        if let Some(st) = this.desktop.jarvis_page.info.status.as_mut() {
                            st.auto_approve = on;
                        }
                        this.desktop.jarvis_page.error = None;
                        this.jarvis_sync_policy(cx);
                        this.jarvis_settle();
                    }
                    Ok(Response::Error { message }) => this.desktop.jarvis_page.error = Some(message),
                    Ok(other) => this.desktop.jarvis_page.error = Some(format!("unexpected answer: {other:?}")),
                    Err(e) => this.desktop.jarvis_page.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A change to the never-touch list, sent to the helper as the user's own request.
    fn jarvis_list_change(&mut self, req: UiRequest, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let r = backend::background(move || helper::with(|c| c.ui().send(req.clone()))).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(Response::NeverTouch { entries, removed_defaults, list }) => {
                        helper::remember_list(&list);
                        if let Some(st) = this.desktop.jarvis_page.info.status.as_mut() {
                            // Saved and sealed by this change: the helper's warning is over.
                            st.list_warning = None;
                        }
                        this.desktop.jarvis_page.entries = entries;
                        this.desktop.jarvis_page.removed = removed_defaults;
                        this.desktop.jarvis_page.error = None;
                        this.desktop.jarvis_page.clear_inputs = true;
                        this.jarvis_reload_list();
                    }
                    Ok(Response::Error { message }) => this.desktop.jarvis_page.error = Some(message),
                    Ok(other) => this.desktop.jarvis_page.error = Some(format!("unexpected answer: {other:?}")),
                    Err(e) => this.desktop.jarvis_page.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn jarvis_add(&mut self, site: bool, cx: &mut Context<Self>) {
        let Some((label, value)) = &self.desktop.jarvis_page.inputs else { return };
        let value = value.read(cx).value().trim().to_string();
        let mut label = label.read(cx).value().trim().to_string();
        if value.is_empty() {
            return;
        }
        if label.is_empty() {
            label = value.clone();
        }
        let req = if site { UiRequest::AddDomain { label, domain: value } } else { UiRequest::AddApp { label, bundle_id: value } };
        self.jarvis_list_change(req, cx);
    }

    pub(super) fn page_jarvis(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.desktop.jarvis_page.inputs.is_none() {
            let label = cx.new(|cx| InputState::new(window, cx).placeholder("Name (e.g. My bank)"));
            let value = cx.new(|cx| InputState::new(window, cx).placeholder("Bundle id (com.example.app) or domain (bank.example)"));
            self.desktop.jarvis_page.inputs = Some((label, value));
        }
        if std::mem::take(&mut self.desktop.jarvis_page.clear_inputs)
            && let Some((label, value)) = self.desktop.jarvis_page.inputs.clone()
        {
            label.update(cx, |i, cx| i.set_value("", window, cx));
            value.update(cx, |i, cx| i.set_value("", window, cx));
        }
        if !self.desktop.jarvis_page.loaded {
            self.jarvis_page_load(cx);
        }
        let p = &self.desktop.jarvis_page;
        let info = p.info.clone();
        let (label_in, value_in) = p.inputs.clone().expect("inputs");

        // ── Never touch ──
        let mut list = panel(c).overflow_hidden();
        for (i, e) in p.entries.iter().enumerate() {
            let default = NeverTouchList::is_default(&e.id);
            let (id, label) = (e.id.clone(), e.label.clone());
            let remove = btn(c, ("jarvis-remove", i), Some(IconName::Trash), "Remove", Btn::Ghost, true).on_click(cx.listener(move |this, _, window, cx| {
                let id = id.clone();
                if default {
                    this.confirm(&format!("Let Jarvis touch {label}?"), format!("{label} is on the list winfer ships with. Without it, Jarvis may operate it and see it on screen once you allow that."), "Remove", window, cx, move |this, cx| {
                        this.jarvis_list_change(UiRequest::Remove { id, confirmed_default: true }, cx);
                    });
                } else {
                    this.jarvis_list_change(UiRequest::Remove { id, confirmed_default: false }, cx);
                }
            }));
            let hint = format!("{}{}", what_it_holds(e), if default { " · default" } else { "" });
            list = list.child(row(c, e.label.clone(), Some(hint), remove).when(i > 0, |d| d.border_t_1().border_color(c.border)));
        }
        for (i, e) in p.removed.iter().enumerate() {
            let id = e.id.clone();
            let restore = btn(c, ("jarvis-restore", i), Some(IconName::RotateCcw), "Restore", Btn::Plain, true).on_click(cx.listener(move |this, _, _, cx| this.jarvis_list_change(UiRequest::RestoreDefault { id: id.clone() }, cx)));
            list = list.child(row(c, format!("{} (removed)", e.label), Some(what_it_holds(e)), restore).border_t_1().border_color(c.border));
        }
        let can_edit = info.present;
        let add = div().flex().flex_col().gap_2().px_4().py(px(10.0)).border_t_1().border_color(c.border)
            .child(div().flex().gap_2().child(div().w(px(180.0)).child(Input::new(&label_in))).child(div().flex_1().child(Input::new(&value_in))))
            .child(div().flex().gap_2().justify_end()
                .child(btn(c, "jarvis-add-app", Some(IconName::Plus), "Add app", Btn::Plain, can_edit).when(can_edit, |b| b.on_click(cx.listener(|this, _, _, cx| this.jarvis_add(false, cx)))))
                .child(btn(c, "jarvis-add-site", Some(IconName::Plus), "Add website", Btn::Plain, can_edit).when(can_edit, |b| b.on_click(cx.listener(|this, _, _, cx| this.jarvis_add(true, cx))))));
        let list = list.child(add);

        // ── Permissions ──
        let status = info.status.clone();
        let access = |perm: Permission| status.as_ref().and_then(|s| s.permissions.iter().find(|(p, _)| *p == perm).map(|(_, a)| *a));
        let mut perms = panel(c).overflow_hidden();
        let helper_line = if !info.present {
            "This build has no desktop helper (bundle the app with scripts/bundle-macos.sh, or build winfer-desktop-helper next to it).".to_string()
        } else if !info.running {
            info.error.clone().unwrap_or_else(|| "Starts when Jarvis first needs it.".into())
        } else {
            let mut s = format!("Running (pid {}).", info.status.as_ref().map_or(0, |s| s.pid));
            s.push_str(if info.disclaimed { " Its permissions are its own: shells and agents started by winfer don't get them." } else { " Started without its own responsibility: macOS counts its permissions as winfer's." });
            if !info.bundled {
                s.push_str(" Dev build: callers are checked by secret only, not by signature, and it doesn't ask macOS for permissions (run scripts/dev-app-macos.sh).");
            }
            s
        };
        let restart = btn(c, "jarvis-helper-refresh", Some(IconName::RotateCcw), if info.running { "Refresh" } else { "Start" }, Btn::Plain, info.present && !p.loading)
            .on_click(cx.listener(|this, _, _, cx| {
                this.desktop.jarvis_page.loaded = false;
                this.jarvis_page_load(cx);
            }));
        perms = perms.child(row(c, "Desktop helper", Some(helper_line), restart));
        for (i, perm) in Permission::ALL.into_iter().enumerate() {
            let hint = match perm {
                Permission::Accessibility => "Reading the UI tree and controlling other apps.",
                Permission::ScreenRecording => "Screenshots and, if you turn it on, watching the screen.",
                Permission::Calendar => "Reading your calendar: Home's calendar_events and the reminders before events. Only the helper holds it, not winfer.",
                Permission::Automation => "AppleScript for other apps; macOS asks per app on first use.",
            };
            let ask = match perm {
                Permission::Accessibility | Permission::ScreenRecording => access(perm) != Some(Access::Granted),
                // macOS shows its prompt only once; after that System Settings decides.
                Permission::Calendar => access(perm) == Some(Access::NotDetermined),
                Permission::Automation => false,
            } && info.running
                // A bare dev build doesn't ask (each build would leave its own entry in System Settings).
                && info.bundled;
            // macOS doesn't list the helper under Screen Recording by itself (it only shows an
            // alert): the user adds its bundle with + or by dragging it in from Finder.
            let reveal = perm == Permission::ScreenRecording && access(perm) != Some(Access::Granted) && info.running && info.bundled;
            let hint = if reveal { "Screenshots and watching the screen. macOS doesn't list the helper by itself: in System Settings → Screen Recording click +, or drag the helper from the Finder window (Show helper) into the list, then turn it on." } else { hint };
            let controls = div().flex().items_center().gap_2()
                .child(access_badge(c, access(perm).filter(|_| info.running)))
                .when(reveal, |d| d.child(btn(c, ("jarvis-reveal", i), Some(IconName::FolderOpen), "Show helper", Btn::Plain, true).on_click(|_, _, _| helper::reveal_bundle())))
                .when(ask, |d| d.child(btn(c, ("jarvis-ask", i), None, "Ask", Btn::Plain, true).on_click(cx.listener(move |_, _, _, cx| {
                    cx.spawn(async move |this, cx| {
                        let _ = backend::background(move || helper::with(|c| c.ui().send(UiRequest::RequestPermission { permission: perm }))).await;
                        let _ = this.update(cx, |this, cx| {
                            this.desktop.jarvis_page.loaded = false;
                            cx.notify();
                        });
                    })
                    .detach();
                }))))
                .child(btn(c, ("jarvis-open", i), Some(IconName::ExternalLink), "System Settings", Btn::Ghost, true).on_click(move |_, _, _| open_system_settings(perm.settings_url())));
            perms = perms.child(row(c, perm.label(), Some(hint.into()), controls).border_t_1().border_color(c.border));
        }

        // ── Log ──
        let mut log: Vec<LogEntry> = self.jarvis_log(LOG_ROWS);
        log.extend(p.helper_log.iter().cloned());
        log.sort_by_key(|e| std::cmp::Reverse(e.at_ms));
        log.truncate(LOG_ROWS);
        let mut log_panel = panel(c).overflow_hidden();
        if log.is_empty() {
            log_panel = log_panel.child(div().px_4().py(px(10.0)).text_size(T_SM).text_color(c.subtle).child("Nothing yet. What Jarvis does in desktop mode, and what it was refused, shows here."));
        }
        for (i, e) in log.iter().enumerate() {
            let place = if e.place.is_empty() { String::new() } else { format!(" · {}", e.place) };
            let why = e.intent.as_ref().map(|w| format!(" · why: {w}")).unwrap_or_default();
            log_panel = log_panel.child(
                div().flex().gap_3().px_4().py(px(7.0)).text_size(T_SM).when(i > 0, |d| d.border_t_1().border_color(c.border))
                    .child(div().w(px(70.0)).flex_shrink_0().text_color(c.subtle).child(super::dialogs::relative_time(e.at_ms as f64)))
                    .child(div().flex_1().min_w_0().text_color(c.fg).whitespace_normal().child(format!("{} — {}{place}{why}", e.tool, e.what)))
                    .child(div().flex_shrink_0().text_color(c.muted).child(decision_text(&e.decision))),
            );
        }

        let error = p.error.clone().map(|e| banner(c.danger, IconName::ShieldQuestionMark, e));
        // The saved list was changed outside these settings: refused, the defaults apply.
        let tampered = info.status.as_ref().and_then(|s| s.list_warning.clone()).map(|w| banner(c.warning, IconName::ShieldQuestionMark, w));
        let watching = self.observe_page(c, cx);
        // ── Acting ──
        let auto = info.status.as_ref().is_some_and(|s| s.auto_approve);
        let auto_toggle = if info.running {
            self.toggle("jarvis-auto-approve", auto, c, cx, move |this, cx| this.jarvis_set_auto_approve(!auto, cx))
        } else {
            div().text_size(T_SM).text_color(c.subtle).child("helper not running").into_any_element()
        };
        let pause = self.pause_on_input(cx);
        let pause_toggle = self.toggle("jarvis-pause-on-input", pause, c, cx, move |this, cx| this.set_pause_on_input(!pause, cx));
        let acting = panel(c).overflow_hidden()
            .child(row(c, "Act without asking", Some("Actions (browser use, sending, buying, merging, deleting files) run without a card or a spoken yes. It still never touches the apps and sites below.".into()), auto_toggle))
            .child(row(c, "Pause when I use mouse or keyboard", Some("Jarvis waits about 3 s after your own input before it goes on. Off: it keeps going while you work; Esc or Stop still ends it.".into()), pause_toggle).border_t_1().border_color(c.border));
        div().flex().flex_col().gap_3()
            .children(error)
            .children(tampered)
            .child(watching)
            .child(section(c, "Acting", Some("how Jarvis operates other apps".into())))
            .child(acting)
            .child(section(c, "Never touch", Some("apps and sites Jarvis never operates, also not with your yes".into())))
            .child(list)
            .child(section(c, "Permissions", Some("held by the desktop helper, not by winfer".into())))
            .child(perms)
            .child(section(c, "Limits", None))
            .child(panel(c).overflow_hidden()
                .child(row(c, "Home's own shell", Some("Home's orchestrator keeps a free shell for the text chat. The yes-rule and the never-touch list apply to desktop mode and computer control; commands it runs in its own shell aren't checked. This is a known risk.".into()), div()))
                .child(row(c, "Remote desktops and VMs", Some("What shows inside a remote desktop, screen sharing or VM window isn't recognized, so the list can't block it there.".into()), div()).border_t_1().border_color(c.border))
                .child(row(c, "Agents with their own shell", Some("Task agents in panes are outside these rules; agents you give wide system rights (e.g. Full Disk Access) can reach what the helper protects.".into()), div()).border_t_1().border_color(c.border)))
            .child(section(c, "Action log", Some("newest first".into())))
            .child(log_panel)
    }
}
