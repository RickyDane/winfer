use std::fs;
use std::path::PathBuf;

use super::*;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("winfer-memory-{label}-{:x}", rand::random::<u64>()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn remember_persists_markdown_and_index_and_reloads_cleanly() {
    let dir = TempDir::new("persist");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();

    let e_me = store.remember("Prefers concise German answers", Area::Me, Source::Said).unwrap();
    let e_proj = store.remember("Uses GPUI for native desktop UI", Area::Project("winfer/native".into()), Source::Said).unwrap();
    let e_people = store.remember("Alex reviews Connect PRs", Area::People, Source::Derived).unwrap();
    let e_obs = store.remember("Often runs cargo clippy before committing", Area::Observed, Source::Observed).unwrap();

    // Markdown files exist with trailing id comments.
    let ich = fs::read_to_string(dir.path.join("ich.md")).unwrap();
    assert!(ich.contains(&format!("- Prefers concise German answers <!-- id:{} -->", e_me.id)));

    let proj = fs::read_to_string(dir.path.join("projekte/winfer-native.md")).unwrap();
    assert!(proj.contains(&format!("<!-- id:{} -->", e_proj.id)));

    assert!(dir.path.join("leute.md").exists());
    assert!(dir.path.join("beobachtet.md").exists());
    assert!(dir.path.join("index.jsonl").exists());

    // Reopening preserves all entries and revisions without marking them as hand-edited.
    let reloaded = MemoryStore::open(&dir.path, "mac-1").unwrap();
    assert_eq!(reloaded.entries().len(), 4);
    let me2 = reloaded.get(&e_me.id).unwrap();
    assert_eq!(me2.revision, e_me.revision);
    assert!(!me2.manual);
    assert_eq!(me2.source, Source::Said);
    assert_eq!(reloaded.get(&e_people.id).unwrap().source, Source::Derived);
    assert!(reloaded.get(&e_obs.id).unwrap().expires_at.is_some());
}

#[test]
fn workspace_slug_prevents_path_traversal() {
    assert_eq!(sanitize_workspace_slug("../../etc/passwd"), "etc-passwd");
    assert_eq!(sanitize_workspace_slug("   "), "default");
    assert_eq!(sanitize_workspace_slug("winfer_core-v2"), "winfer_core-v2");
}

#[test]
fn hand_edits_always_win_edit_add_and_delete() {
    let dir = TempDir::new("hand-edits");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();

    let e1 = store.remember_with_at(RememberRequest::new("Prefers dark theme", Area::Me, Source::Said), 1_000).unwrap();
    let e2 = store.remember_with_at(RememberRequest::new("Drinks espresso", Area::Me, Source::Said), 1_001).unwrap();

    // User edits e1 in ich.md, deletes e2, and adds a brand-new bullet without an id comment.
    let edited_md = format!(
        "# Ich\n\n- Prefers high-contrast dark theme <!-- id:{} -->\n- Always uses vim keybindings\n",
        e1.id
    );
    fs::write(dir.path.join("ich.md"), edited_md).unwrap();

    store.reload_at(2_000).unwrap();

    // e1 was updated, revision bumped, marked manual, origin preserved.
    let updated_e1 = store.get(&e1.id).unwrap();
    assert_eq!(updated_e1.text, "Prefers high-contrast dark theme");
    assert!(updated_e1.manual);
    assert!(updated_e1.revision > e1.revision);
    assert_eq!(updated_e1.prev_revision.as_ref(), Some(&e1.revision));
    assert_eq!(updated_e1.origin_machine, "mac-1");

    // e2 was deleted by hand -> became a permanent tombstone.
    assert!(store.get(&e2.id).is_none());
    assert!(store.tombstones().contains_key(&e2.id));

    // Hand-added bullet received an ID and was written back into ich.md.
    let added = store.entries().into_iter().find(|e| e.text == "Always uses vim keybindings").unwrap();
    assert!(added.manual);
    let ich_after = fs::read_to_string(dir.path.join("ich.md")).unwrap();
    assert!(ich_after.contains(&format!("<!-- id:{} -->", added.id)));
}

#[test]
fn a_copied_line_and_a_deleted_file_are_hand_edits_too() {
    let dir = TempDir::new("hand-copy");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();
    let e = store.remember_with_at(RememberRequest::new("Likes tea", Area::Me, Source::Said), 1_000).unwrap();
    fs::write(dir.path.join("ich.md"), format!("- Likes tea <!-- id:{id} -->\n- Likes mate <!-- id:{id} -->\n", id = e.id)).unwrap();
    store.reload_at(2_000).unwrap();
    assert_eq!(store.entries().len(), 2);
    assert_eq!(store.get(&e.id).unwrap().text, "Likes tea");

    fs::remove_file(dir.path.join("ich.md")).unwrap();
    store.reload_at(3_000).unwrap();
    assert!(store.entries().is_empty());
    assert!(store.tombstones().contains_key(&e.id));
}

#[test]
fn search_ranks_results_and_updates_last_used_and_slides_observation_expiry() {
    let dir = TempDir::new("search");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();

    let t0 = 10_000;
    let e_exact = store
        .remember_with_at(RememberRequest::new("Rust cargo clippy runs fast", Area::Me, Source::Said), t0)
        .unwrap();
    let e_partial = store
        .remember_with_at(RememberRequest::new("Rust is used for backend", Area::Me, Source::Said), t0 + 1)
        .unwrap();
    let e_obs = store
        .remember_with_at(RememberRequest::new("Prefers cargo clippy all targets", Area::Observed, Source::Observed), t0 + 2)
        .unwrap();

    let t1 = t0 + 10 * DAY_MS;
    let hits = store.search_at("cargo clippy", t1).unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].entry.id, e_exact.id);
    assert_eq!(hits[1].entry.id, e_obs.id);
    assert!(hits[0].score >= hits[1].score);

    // last_used_at updated on matched entries, untouched on unmatched entry.
    assert_eq!(store.get(&e_exact.id).unwrap().last_used_at, t1);
    assert_eq!(store.get(&e_partial.id).unwrap().last_used_at, t0 + 1);

    // Observation expiry slid forward to t1 + 30 days.
    assert_eq!(store.get(&e_obs.id).unwrap().expires_at, Some(t1 + OBSERVATION_TTL_MS));
}

#[test]
fn forget_matching_preview_then_confirm_leaves_only_content_free_tombstone() {
    let dir = TempDir::new("forget");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();

    let e1 = store.remember("Likes filter coffee in the morning", Area::Me, Source::Said).unwrap();
    let e2 = store.remember("Coffee beans from Hamburg roastery", Area::Me, Source::Said).unwrap();
    let e3 = store.remember("Uses macOS on laptop", Area::Me, Source::Said).unwrap();

    // Step 1: preview does not delete anything.
    let plan = store.forget_matching("coffee");
    assert_eq!(plan.candidates.len(), 2);
    assert_eq!(store.entries().len(), 3);

    // Step 2: confirm deletes for real from Markdown and index.jsonl.
    let tombs = store.confirm_forget(&plan.ids()).unwrap();
    assert_eq!(tombs.len(), 2);
    assert_eq!(store.entries().len(), 1);
    assert!(store.get(&e3.id).is_some());
    assert!(store.tombstones().contains_key(&e1.id));
    assert!(store.tombstones().contains_key(&e2.id));

    // Neither Markdown nor index.jsonl contains the forgotten text.
    let ich = fs::read_to_string(dir.path.join("ich.md")).unwrap();
    let idx = fs::read_to_string(dir.path.join("index.jsonl")).unwrap();
    assert!(!ich.to_lowercase().contains("coffee"));
    assert!(!idx.to_lowercase().contains("coffee"));
    assert!(idx.contains(&e1.id));
    assert!(idx.contains(&e2.id));
}

#[test]
fn forget_last_targets_most_recently_saved_or_mentioned() {
    let dir = TempDir::new("forget-last");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();

    let e1 = store.remember("First preference", Area::Me, Source::Said).unwrap();
    let e2 = store.remember("Second preference", Area::Me, Source::Said).unwrap();

    // Most recently saved is e2.
    assert_eq!(store.preview_forget_last().unwrap().id, e2.id);

    // Mentioning e1 shifts "forget last" to e1.
    store.mark_mentioned(&e1.id).unwrap();
    assert_eq!(store.preview_forget_last().unwrap().id, e1.id);

    let tomb = store.forget_last().unwrap().unwrap();
    assert_eq!(tomb.id, e1.id);
    assert!(store.get(&e1.id).is_none());
    assert!(store.get(&e2.id).is_some());
}

#[test]
fn suggestion_buffer_promotes_repeated_non_screen_but_requires_confirmation_for_screen() {
    let dir = TempDir::new("suggestions");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();
    let t0 = 1_000_000;

    // Non-screen observation: buffered first, auto-promoted on second sighting.
    let out1 = store.observe_at("Runs cargo test after edits", Area::Observed, false, t0).unwrap();
    assert!(matches!(out1, ObserveOutcome::Buffered(_)));
    assert!(store.entries().is_empty());

    let out2 = store.observe_at("runs cargo test after edits", Area::Observed, false, t0 + 5_000).unwrap();
    let promoted = match out2 {
        ObserveOutcome::Promoted(e) => e,
        other => panic!("expected auto-promotion, got {other:?}"),
    };
    assert_eq!(promoted.source, Source::Observed);
    assert_eq!(promoted.expires_at, Some(t0 + 5_000 + OBSERVATION_TTL_MS));

    // Screen-content observation: never auto-promotes even after repeating.
    let s1 = store.observe_at("Working on billing dashboard", Area::Observed, true, t0 + 10_000).unwrap();
    let sug_id = match s1 {
        ObserveOutcome::Buffered(s) => s.id,
        other => panic!("expected buffered, got {other:?}"),
    };
    let s2 = store.observe_at("Working on billing dashboard", Area::Observed, true, t0 + 20_000).unwrap();
    match s2 {
        ObserveOutcome::Buffered(s) => {
            assert_eq!(s.count, 2);
            assert!(s.from_screen);
        }
        other => panic!("screen observation must not auto-promote, got {other:?}"),
    }

    // Explicit confirmation promotes it.
    let confirmed = store.confirm_suggestion_at(&sug_id, t0 + 30_000).unwrap();
    assert_eq!(confirmed.source, Source::Observed);
    assert_eq!(confirmed.text, "Working on billing dashboard");
    assert!(store.pending_suggestions_at(t0 + 30_000).unwrap().is_empty());
}

#[test]
fn expiry_prunes_suggestions_after_7_days_and_observations_after_30_days() {
    let dir = TempDir::new("expiry");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();
    let t0 = 5_000_000;

    store.observe_at("Temporary observation", Area::Observed, false, t0).unwrap();
    let obs = store
        .remember_with_at(RememberRequest::new("Promoted habit", Area::Observed, Source::Observed), t0)
        .unwrap();
    let said = store
        .remember_with_at(RememberRequest::new("Permanent preference", Area::Me, Source::Said), t0)
        .unwrap();

    // After 7 days: suggestion expires, promoted observation still alive.
    assert!(store.pending_suggestions_at(t0 + SUGGESTION_TTL_MS).unwrap().is_empty());
    store.prune_expired_at(t0 + SUGGESTION_TTL_MS).unwrap();
    assert!(store.get(&obs.id).is_some());

    // After 30 days without use: promoted observation expires, said entry stays forever.
    let removed = store.prune_expired_at(t0 + OBSERVATION_TTL_MS).unwrap();
    assert_eq!(removed, 1);
    assert!(store.get(&obs.id).is_none());
    assert!(store.get(&said.id).is_some());
}

#[test]
fn secret_filter_blocks_keys_passwords_high_entropy_and_vault_names() {
    let dir = TempDir::new("secrets");
    let filter = SecretFilter::new(["PROD_DB_PASSWORD", "FISH_AUDIO_KEY"]);
    let mut store = MemoryStore::open_with_secrets(&dir.path, "mac-1", filter).unwrap();

    let blocked = [
        "My OpenAI key is sk-proj-abcdefghijklmnopqrstuvwxyz123456",
        "GitHub token ghp_1234567890abcdefghij1234567890abcd",
        "AWS key AKIAIOSFODNN7EXAMPLE",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "password: super-secret-value",
        "Passwort = geheim123",
        "Use vault entry PROD_DB_PASSWORD for staging",
        "Random token aB3$kL9!mN2@pQ7#rS5%tU8^vW1&xY4*",
    ];

    for text in blocked {
        let res = store.remember(text, Area::Me, Source::Said);
        assert!(matches!(res, Err(MemoryError::SecretRejected { .. })), "expected rejection for: {text}");
        let obs = store.observe(text, Area::Observed, false);
        assert!(matches!(obs, Err(MemoryError::SecretRejected { .. })), "expected observe rejection for: {text}");
    }

    // Normal prose, URLs, file paths, and UUIDs must be allowed.
    let allowed = [
        "Bildschirmaufnahmeeinstellungen sind in macOS Systemeinstellungen",
        "Repo liegt unter /Users/dane/projects/winfer/native/crates/winfer-core/src/memory/store.rs",
        "Docs at https://docs.rs/serde_json/latest/serde_json/index.html",
        "Session 550e8400-e29b-41d4-a716-446655440000 finished cleanly",
    ];
    for text in allowed {
        assert!(store.remember(text, Area::Me, Source::Said).is_ok(), "unexpected rejection for: {text}");
    }
}

#[test]
fn prompt_excerpt_includes_ich_and_workspace_and_respects_token_budget() {
    let dir = TempDir::new("prompt");
    let mut store = MemoryStore::open(&dir.path, "mac-1").unwrap();

    store.remember("Prefers short answers", Area::Me, Source::Said).unwrap();
    store.remember("Winfer uses Rust and GPUI", Area::Project("winfer".into()), Source::Said).unwrap();
    store.remember("Other project fact", Area::Project("other".into()), Source::Said).unwrap();
    store.remember("Alex is on the team", Area::People, Source::Said).unwrap();

    let excerpt = store.default_prompt_excerpt(Some("winfer"));
    assert!(excerpt.contains("Prefers short answers"));
    assert!(excerpt.contains("Winfer uses Rust and GPUI"));
    assert!(!excerpt.contains("Other project fact"));
    assert!(!excerpt.contains("Alex is on the team"));
    assert!(!excerpt.contains("<!-- id:"));

    // Add many entries and ensure the 1500-token budget (chars/4 <= 1500) is respected.
    for i in 0..120 {
        store
            .remember(
                format!("Preference number {i}: always format code cleanly and run unit tests before shipping"),
                Area::Me,
                Source::Said,
            )
            .unwrap();
    }
    let capped = store.prompt_excerpt(Some("winfer"), 1500);
    assert!(capped.chars().count() / 4 <= 1500);
    assert!(!capped.is_empty());
}

#[test]
fn sync_merges_distinct_entries_preserves_provenance_and_excludes_suggestions() {
    let dir_a = TempDir::new("sync-a");
    let dir_b = TempDir::new("sync-b");
    let mut a = MemoryStore::open(&dir_a.path, "mac-a").unwrap();
    let mut b = MemoryStore::open(&dir_b.path, "mac-b").unwrap();

    let ea = a.remember_with_at(RememberRequest::new("Fact from A", Area::Me, Source::Said), 1_000).unwrap();
    let eb = b.remember_with_at(RememberRequest::new("Fact from B", Area::People, Source::Derived), 1_100).unwrap();
    // Buffered suggestion on A must NOT be synced.
    a.observe_at("Local unconfirmed observation", Area::Observed, false, 1_200).unwrap();

    // Exchange MemHello / MemDelta / MemAck through JSON serde round-trip.
    let hello_b: MemHello = serde_json::from_str(&serde_json::to_string(&b.hello()).unwrap()).unwrap();
    let delta_a_to_b: MemDelta =
        serde_json::from_str(&serde_json::to_string(&a.compute_delta(&hello_b.stand)).unwrap()).unwrap();
    assert_eq!(delta_a_to_b.entries.len(), 1);
    assert_eq!(delta_a_to_b.entries[0].id, ea.id);

    let ack_b: MemAck =
        serde_json::from_str(&serde_json::to_string(&b.apply_delta_at(&delta_a_to_b, 2_000).unwrap()).unwrap())
            .unwrap();
    assert_eq!(ack_b.applied_entries, 1);
    assert_eq!(ack_b.conflicts, 0);

    // Sync B -> A.
    let delta_b_to_a = b.compute_delta(&a.stand());
    let ack_a = a.apply_delta_at(&delta_b_to_a, 2_100).unwrap();
    assert_eq!(ack_a.applied_entries, 1);

    // Both sides have both entries with original provenance preserved.
    let ea_on_b = b.get(&ea.id).unwrap();
    assert_eq!(ea_on_b.origin_machine, "mac-a");
    assert_eq!(ea_on_b.source, Source::Said);
    let eb_on_a = a.get(&eb.id).unwrap();
    assert_eq!(eb_on_a.origin_machine, "mac-b");
    assert_eq!(eb_on_a.source, Source::Derived);

    // Re-applying delta is idempotent and subsequent delta is empty.
    let ack_dup = b.apply_delta_at(&delta_a_to_b, 2_200).unwrap();
    assert_eq!(ack_dup.applied_entries, 0);
    assert!(a.compute_delta(&b.stand()).is_empty());
}

#[test]
fn sync_delete_beats_concurrent_edit_and_tombstone_prevents_resurrection() {
    let dir_a = TempDir::new("sync-del-a");
    let dir_b = TempDir::new("sync-del-b");
    let mut a = MemoryStore::open(&dir_a.path, "mac-a").unwrap();
    let mut b = MemoryStore::open(&dir_b.path, "mac-b").unwrap();

    // Create on A and sync to B.
    let e = a.remember_with_at(RememberRequest::new("Shared secret-free note", Area::Me, Source::Said), 1_000).unwrap();
    let d0 = a.compute_delta(&b.stand());
    b.apply_delta_at(&d0, 1_100).unwrap();

    // Concurrently: A hand-edits the entry at a LATER timestamp (5_000), while B forgets it at 2_000.
    fs::write(dir_a.path.join("ich.md"), format!("# Ich\n\n- Edited on A later <!-- id:{} -->\n", e.id)).unwrap();
    a.reload_at(5_000).unwrap();
    b.forget_at(&e.id, 2_000).unwrap();

    // Sync B -> A (tombstone deletes A's newer manual edit).
    let delta_b_to_a = b.compute_delta(&a.stand());
    let ack_a = a.apply_delta_at(&delta_b_to_a, 6_000).unwrap();
    assert_eq!(ack_a.applied_tombstones, 1);
    assert!(a.get(&e.id).is_none());
    assert!(a.tombstones().contains_key(&e.id));

    // Sync A's earlier edit delta to B -> B ignores it because tombstone wins forever.
    let delta_a_to_b = a.compute_delta(&b.stand());
    b.apply_delta_at(&delta_a_to_b, 6_100).unwrap();
    assert!(b.get(&e.id).is_none());
    assert!(b.tombstones().contains_key(&e.id));
}

#[test]
fn sync_concurrent_edits_manual_beats_automatic_and_conflict_resolves_cleanly() {
    let dir_a = TempDir::new("sync-conf-a");
    let dir_b = TempDir::new("sync-conf-b");
    let mut a = MemoryStore::open(&dir_a.path, "mac-a").unwrap();
    let mut b = MemoryStore::open(&dir_b.path, "mac-b").unwrap();

    // Base entry on both A and B.
    let base = a.remember_with_at(RememberRequest::new("Original text", Area::Me, Source::Said), 1_000).unwrap();
    let d0 = a.compute_delta(&b.stand());
    b.apply_delta_at(&d0, 1_100).unwrap();

    // A edits manually at t = 2_000.
    fs::write(dir_a.path.join("ich.md"), format!("# Ich\n\n- Manual edit on A <!-- id:{} -->\n", base.id)).unwrap();
    a.reload_at(2_000).unwrap();
    assert!(a.get(&base.id).unwrap().manual);

    // B produces an *automatic* edit at a NEWER timestamp t = 9_000 (simulated via delta).
    let mut auto_on_b = b.get(&base.id).unwrap().clone();
    auto_on_b.prev_revision = Some(auto_on_b.revision.clone());
    auto_on_b.revision = Hlc::new(9_000, 0, "mac-b");
    auto_on_b.text = "Automatic update on B".to_string();
    auto_on_b.content_hash = content_hash(&auto_on_b.text);
    auto_on_b.manual = false;
    let delta_b = MemDelta { entries: vec![auto_on_b], tombstones: vec![] };

    // Apply B's newer automatic edit on A -> A's manual edit MUST win, B's text kept as visible conflict.
    let ack = a.apply_delta_at(&delta_b, 9_500).unwrap();
    assert_eq!(ack.conflicts, 1);
    assert_eq!(a.get(&base.id).unwrap().text, "Manual edit on A");
    assert_eq!(a.conflicts().len(), 1);
    assert_eq!(a.conflicts()[0].loser_text, "Automatic update on B");

    // Conflict is visible in ich.md as a blockquote and survives reload without creating a bogus entry.
    let ich = fs::read_to_string(dir_a.path.join("ich.md")).unwrap();
    assert!(ich.contains("Konflikt"));
    a.reload_at(9_600).unwrap();
    assert_eq!(a.entries().len(), 1);
    assert_eq!(a.conflicts().len(), 1);

    // Resolve conflict by choosing Custom merged text.
    let resolved = a
        .resolve_conflict_at(&base.id, ConflictResolution::Custom("Merged manual + auto".into()), 10_000)
        .unwrap();
    assert_eq!(resolved.text, "Merged manual + auto");
    assert!(resolved.manual);
    assert!(a.conflicts().is_empty());

    // Syncing resolution to B fast-forwards cleanly without creating a new conflict.
    let d_res = a.compute_delta(&b.stand());
    let ack_b = b.apply_delta_at(&d_res, 10_100).unwrap();
    assert_eq!(ack_b.conflicts, 0);
    assert_eq!(b.get(&base.id).unwrap().text, "Merged manual + auto");
}

#[test]
fn what_was_saved_locally_never_reaches_a_cloud_turn() {
    let dir = |n: &str| std::env::temp_dir().join(format!("wc-memlocal-{n}-{}-{}", std::process::id(), rand::random::<u32>()));
    let (a, b) = (dir("a"), dir("b"));
    let mut store = MemoryStore::open(&a, "a").unwrap();
    store.remember("Likes tea", Area::Me, Source::Said).unwrap();
    store.set_local_tier(true);
    let secret = store.remember("Sees a therapist on Fridays", Area::Me, Source::Said).unwrap();
    // Observed locally, repeated later in a cloud turn: still local.
    store.observe("Reads in the evening", Area::Me, false).unwrap();
    assert!(secret.local_only && store.default_prompt_excerpt(None).contains("therapist"));
    assert!(!store.search("therapist").unwrap().is_empty());

    store.set_local_tier(false);
    let excerpt = store.default_prompt_excerpt(None);
    assert!(excerpt.contains("tea") && !excerpt.contains("therapist"));
    assert!(store.search("therapist Fridays").unwrap().is_empty());
    assert!(store.forget_matching("therapist").is_empty());
    assert!(store.preview_forget_id(&secret.id).is_none() && store.preview_forget_last().is_none());
    let promoted = (0..8).find_map(|_| match store.observe("Reads in the evening", Area::Me, false).unwrap() {
        ObserveOutcome::Promoted(e) => Some(e),
        ObserveOutcome::Buffered(_) => None,
    });
    assert!(promoted.unwrap().local_only);

    // Kept in index.jsonl, and synced with the flag.
    assert!(std::fs::read_to_string(a.join("index.jsonl")).unwrap().contains("localOnly") || std::fs::read_to_string(a.join("index.jsonl")).unwrap().contains("local_only"));
    let reopened = MemoryStore::open(&a, "a").unwrap();
    assert!(reopened.get(&secret.id).unwrap().local_only);
    let mut other = MemoryStore::open(&b, "b").unwrap();
    other.apply_delta(&store.compute_delta(&other.stand())).unwrap();
    assert!(other.get(&secret.id).unwrap().local_only);
    assert!(!other.default_prompt_excerpt(None).contains("therapist"));

    // A newer revision without the flag (an older winfer) doesn't clear it.
    let mut delta = other.compute_delta(&Default::default());
    for e in &mut delta.entries {
        e.local_only = false;
        e.prev_revision = Some(e.revision.clone());
        e.revision.wall_ms += 1_000;
    }
    store.apply_delta(&delta).unwrap();
    assert!(store.get(&secret.id).unwrap().local_only);
    for d in [a, b] {
        let _ = std::fs::remove_dir_all(d);
    }
}
