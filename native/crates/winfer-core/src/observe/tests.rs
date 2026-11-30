use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::json;

use super::command::command;
use super::extract::{APP_MS, PROJECT_MS, project_of, topics};
use super::log::{Kind, MERGE_GAP_MS, kept_text, summary};
use super::*;
use crate::memory::{MemoryStore, ObserveOutcome, SecretFilter};
use crate::memory::Area;

const MIN: u64 = 60_000;
const DAY: u64 = 24 * 60 * MIN;
const NOW: u64 = 100 * DAY;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("winfer-observe-{name}-{:016x}", rand::random::<u64>()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn settings(level: Level, pause: Pause) -> Settings {
    Settings { level, pause, ..Default::default() }
}

#[test]
fn each_level_takes_exactly_its_share() {
    let cases = [(Level::Off, (false, false, false)), (Level::Winfer, (true, false, false)), (Level::Apps, (true, true, false)), (Level::Screen, (true, true, true))];
    for (level, (winfer, window, text)) in cases {
        let s = settings(level, Pause::No);
        assert_eq!(s.capture(NOW), Capture { winfer, window, text }, "{level:?}");
        assert_eq!(s.watching(NOW), window);
        for pause in [Pause::Indefinite, Pause::Until(NOW + 1)] {
            assert_eq!(settings(level, pause).capture(NOW), Capture::default(), "{level:?} paused");
        }
        // A pause that ran out resumes by itself.
        assert_eq!(settings(level, Pause::Until(NOW)).capture(NOW), s.capture(NOW));
    }
}

#[test]
fn the_default_watches_nothing_outside_winfer_and_settings_survive() {
    let d = Settings::read(None);
    assert_eq!((d.level, d.retention_days, d.chat_retention_days), (Level::Winfer, 7, 0));
    assert!(!d.watching(NOW));
    // A level that makes no sense is off, not the default.
    assert_eq!(Settings::read(Some(&json!({ "level": 9 }))).level, Level::Off);
    assert_eq!(Settings::read(Some(&json!({ "level": "3" }))).level, Level::Off);
    assert_eq!(Settings::read(Some(&json!({ "retentionDays": 9999 }))).retention_days, 7);
    for pause in [Pause::No, Pause::Indefinite, Pause::Until(NOW)] {
        let s = Settings { level: Level::Screen, pause, retention_days: 30, chat_retention_days: 90 };
        assert_eq!(Settings::read(Some(&s.write())), s);
    }
    assert_eq!(Pause::starting(PauseFor::Quarter, NOW), Pause::Until(NOW + 15 * MIN));
    assert_eq!(Pause::starting(PauseFor::Hour, NOW), Pause::Until(NOW + 60 * MIN));
    assert_eq!(Pause::starting(PauseFor::UntilResumed, NOW), Pause::Indefinite);
    assert_eq!(settings(Level::Apps, Pause::Until(NOW + MIN + 1)).status(NOW), "Watching paused (2 min)");
    assert_eq!(settings(Level::Apps, Pause::No).status(NOW), "Watching: level 2 (Apps)");
}

#[test]
fn private_and_unsure_browser_windows_are_told_apart() {
    let toolbar = vec!["Back".to_string(), "Reload".to_string()];
    let of = |bundle: &str, title: Option<&str>, controls: &[String], lang: &str| browser_privacy(Some(bundle), title, controls, lang);
    for bundle in ["com.google.Chrome", "com.microsoft.edgemac", "com.brave.Browser", "org.mozilla.firefox"] {
        assert_eq!(of(bundle, Some("News"), &toolbar, "de-DE"), Privacy::Normal, "{bundle}");
        // No title, no controls read, or a language the markers aren't known in.
        assert_eq!(of(bundle, None, &toolbar, "en"), Privacy::Unsure);
        assert_eq!(of(bundle, Some("News"), &[], "en"), Privacy::Unsure);
        assert_eq!(of(bundle, Some("News"), &toolbar, "fr-FR"), Privacy::Unsure);
    }
    for (bundle, title) in [
        ("com.google.Chrome", "News - Google Chrome (Incognito)"),
        ("com.google.Chrome", "News (Inkognito)"),
        ("com.microsoft.edgemac", "News - [InPrivate] - Microsoft Edge"),
        ("org.mozilla.firefox", "News — Private Browsing"),
        ("org.mozilla.firefox", "News — Privater Modus"),
        ("com.brave.Browser", "News - Brave (Private)"),
        ("com.apple.Safari", "News — Privates Surfen"),
    ] {
        assert_eq!(of(bundle, Some(title), &toolbar, "en"), Privacy::Private, "{title}");
    }
    // The toolbar says so even when the title doesn't.
    for control in ["Incognito", "InPrivate", "Private"] {
        assert_eq!(of("com.brave.Browser", Some("News"), &[control.to_string()], "en"), Privacy::Private, "{control}");
    }
    assert_eq!(of("com.apple.Safari", Some("News"), &toolbar, "en"), Privacy::Unsure);
    assert_eq!(of("company.thebrowser.Browser", Some("News"), &toolbar, "en"), Privacy::Unsure);
    assert_eq!(of("org.torproject.torbrowser", Some("News"), &toolbar, "en"), Privacy::Private);
    assert_eq!(browser_privacy(None, Some("News"), &toolbar, "en"), Privacy::Unsure);
}

#[test]
fn projects_come_from_paths_and_titles() {
    let ws = vec![("api".to_string(), "/Users/a/Coding/api".to_string()), ("winfer".to_string(), "/Volumes/x/winfer".to_string())];
    let of = |b: Option<&str>, t: Option<&str>, d: Option<&str>| project_of(b, t, d, &ws);
    assert_eq!(of(None, None, Some("/Users/a/Coding/api/src/main.rs")).as_deref(), Some("api"));
    assert_eq!(of(None, Some("main.rs — winfer"), None).as_deref(), Some("winfer"));
    assert_eq!(of(Some("com.microsoft.VSCode"), Some("● lib.rs — parser — Visual Studio Code"), None).as_deref(), Some("parser"));
    assert_eq!(of(Some("com.apple.dt.Xcode"), Some("Reader — ContentView.swift"), None).as_deref(), Some("Reader"));
    assert_eq!(of(None, None, Some("/Users/a/Projects/shop/readme.md")).as_deref(), Some("shop"));
    // A file directly in a code folder names no project, and a longer folder isn't the workspace.
    assert_eq!(of(None, None, Some("/Users/a/Projects/readme.md")), None);
    assert_eq!(of(None, Some("Inbox"), Some("/Users/a/Documents/api-notes.txt")), None);
    assert_eq!(of(Some("com.apple.mail"), Some("Re: lunch — Inbox"), None), None);
}

#[test]
fn topics_skip_filler_numbers_and_menus() {
    let found = topics(["File Edit View Settings", "The Kubernetes cluster 12345 zeigt Fehler", "a1b2c3d4 kubernetes-Cluster"]);
    assert!(found.contains("Kubernetes") && found.contains("cluster") && found.contains("Fehler"), "{found:?}");
    assert!(!found.iter().any(|w| ["File", "Settings", "12345", "a1b2c3d4"].contains(&w.as_str())));
}

#[test]
fn suggestions_need_enough_time_and_screen_words_expire() {
    let mut l = Learner::default();
    let words: BTreeSet<String> = ["Kubernetes".to_string()].into();
    assert!(l.proposals(NOW, true).is_empty());
    let mut at = NOW;
    for i in 0..6 {
        at += MIN + 1;
        l.add(at, PROJECT_MS / 6 + 1, "Xcode", Some("Reader"), "one file", &words);
        assert!(!l.proposals(at, true).iter().any(|s| s.contains("Kubernetes")), "{i}: one unchanged window is no topic");
    }
    at += MIN;
    l.add(at, 0, "Xcode", None, "another file", &words);
    let p = l.proposals(at, true);
    assert!(p.iter().any(|s| s.contains("„Reader“")), "{p:?}");
    assert!(p.iter().any(|s| s.contains("„Kubernetes“")));
    assert!(!p.iter().any(|s| s.contains("Xcode")), "not used for an hour yet");
    assert_eq!(l.recurring(at, 3), ["Kubernetes"]);
    l.add(at, APP_MS, "Xcode", None, "", &BTreeSet::new());
    assert!(l.proposals(at, false).iter().any(|s| s == "You often use the app Xcode."));
    // After 15 minutes nothing from the screen is left.
    let later = at + TEXT_TTL_MS + 1;
    l.forget_old(later);
    assert!(l.recurring(later, 3).is_empty());
    assert!(!l.proposals(later, true).iter().any(|s| s.contains("Kubernetes")));
}

fn window(at: u64, app: &str, title: &str) -> Entry {
    Entry { from_ms: at, app: app.into(), title: Some(title.into()), ..Default::default() }
}

#[test]
fn the_log_merges_prunes_and_really_deletes() {
    let dir = temp("log");
    let mut log = ObservationLog::open(&dir);
    log.record(window(NOW - 8 * DAY, "Mail", "old secret-title")).unwrap();
    log.record(window(NOW - 10 * MIN, "Xcode", "Reader")).unwrap();
    // A winfer event in between doesn't split the window's entry.
    log.record(Entry { kind: Kind::Winfer, from_ms: NOW - 9 * MIN, app: "winfer".into(), title: Some("Agent finished".into()), ..Default::default() }).unwrap();
    log.record(window(NOW - 10 * MIN + MERGE_GAP_MS, "Xcode", "Reader")).unwrap();
    log.record(window(NOW, "Xcode", "Reader")).unwrap();
    assert_eq!(log.entries().len(), 4, "the last came after too long a gap");
    assert_eq!(log.entries()[1].to_ms - log.entries()[1].from_ms, MERGE_GAP_MS);

    let file = dir.join("log.jsonl");
    assert!(std::fs::read_to_string(&file).unwrap().contains("old secret-title"));
    assert_eq!(log.prune(NOW, 7).unwrap(), 1);
    assert!(!std::fs::read_to_string(&file).unwrap().contains("old secret-title"), "gone from the file too");
    assert_eq!(ObservationLog::open(&dir).entries().len(), 3);

    let id = log.entries()[0].id.clone();
    assert!(log.delete(&id).unwrap());
    assert!(!log.delete(&id).unwrap());
    assert_eq!(ObservationLog::open(&dir).entries().len(), 2);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(log.first_proposal("You work on X", NOW).unwrap());
    assert!(!ObservationLog::open(&dir).first_proposal("you work on x", NOW).unwrap());
    log.clear().unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no file is left");
    assert!(log.first_proposal("You work on X", NOW).unwrap());
    // Everything older than the retention time empties the file away.
    log.record(window(NOW, "Xcode", "Reader")).unwrap();
    log.prune(NOW + 2 * DAY, 1).unwrap();
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn secrets_never_enter_the_log() {
    let secrets = SecretFilter::new(["OPENAI_PROD_KEY"]);
    assert_eq!(kept_text("  main.rs —\n winfer ", &secrets).as_deref(), Some("main.rs — winfer"));
    assert_eq!(kept_text("export OPENAI_PROD_KEY=…", &secrets), None);
    assert_eq!(kept_text(&format!("{} ghp_{}", "x ".repeat(120), "a1B2".repeat(9)), &secrets), None, "also past the cut");
    assert_eq!(kept_text("   ", &secrets), None);
}

#[test]
fn the_recent_summary_counts_time_and_hides_local_entries() {
    let mut a = window(NOW - 30 * MIN, "Xcode", "Reader");
    a.to_ms = NOW - 10 * MIN;
    a.project = Some("Reader".into());
    let mut local = window(NOW - 5 * MIN, "Notes", "only here");
    local.to_ms = NOW - MIN;
    local.local_only = true;
    let mut old = window(NOW - 5 * 60 * MIN, "Mail", "yesterday");
    old.to_ms = old.from_ms;
    let entries = [old, a, local];
    let cloud = summary(&entries, NOW, 60, false);
    assert!(cloud.contains("Reader (20 min)") && cloud.contains("Xcode"), "{cloud}");
    assert!(!cloud.contains("only here") && !cloud.contains("yesterday"));
    assert!(summary(&entries, NOW, 60, true).contains("only here"));
    assert_eq!(summary(&[], NOW, 5, false), "Nothing was observed in the last 5 minutes.");
}

#[test]
fn commands_are_whole_utterances() {
    for (said, want) in [
        ("Schau nicht hin!", Command::Pause(PauseFor::Quarter)),
        ("Hey Jarvis, schau weg bitte.", Command::Pause(PauseFor::Quarter)),
        ("stop watching", Command::Pause(PauseFor::Quarter)),
        ("Jarvis, stop watching for an hour", Command::Pause(PauseFor::Hour)),
        ("schau nicht hin für eine Stunde", Command::Pause(PauseFor::Hour)),
        ("schau weg bis auf Weiteres", Command::Pause(PauseFor::UntilResumed)),
        ("don't watch until I say so", Command::Pause(PauseFor::UntilResumed)),
        ("Privatmodus", Command::Pause(PauseFor::Quarter)),
        ("Du kannst wieder hinschauen", Command::Resume),
        ("resume watching", Command::Resume),
        ("Vergiss alles, was du gesehen hast", Command::Forget),
        ("forget everything you've seen", Command::Forget),
    ] {
        assert_eq!(command(said), Some(want), "{said}");
    }
    for said in ["schau dir den Test an", "stop watching the build logs", "vergiss das", "wie lange schaust du schon weg", "für eine stunde", ""] {
        assert_eq!(command(said), None, "{said}");
    }
}

#[test]
fn screen_suggestions_wait_for_the_user_and_can_all_be_forgotten() {
    let dir = temp("memory");
    let mut store = MemoryStore::open(&dir, "test").unwrap();
    let text = "Du arbeitest am Projekt „Reader“.";
    for i in 0..3 {
        assert!(matches!(store.observe_at(text, Area::Observed, true, NOW + i).unwrap(), ObserveOutcome::Buffered(_)), "repeating never promotes");
    }
    store.observe_at("said elsewhere", Area::Observed, false, NOW).unwrap();
    store.observe_at("Du nutzt häufig die App Xcode.", Area::Observed, true, NOW).unwrap();
    let pending = store.pending_suggestions_at(NOW + 10).unwrap();
    assert_eq!(pending.len(), 3);
    let kept = pending.iter().find(|s| s.text == text).unwrap().id.clone();
    assert_eq!(store.confirm_suggestion_at(&kept, NOW + 10).unwrap().text, text);
    assert_eq!(store.dismiss_screen_suggestions().unwrap(), 1);
    let left = store.pending_suggestions_at(NOW + 20).unwrap();
    assert_eq!(left.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["said elsewhere"]);
    let file = std::fs::read_to_string(dir.join("suggestions.jsonl")).unwrap();
    assert!(!file.contains("Xcode"), "gone from the file too");
    let _ = std::fs::remove_dir_all(dir);
}
