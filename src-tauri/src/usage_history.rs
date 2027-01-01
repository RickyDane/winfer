//! Token use over the last 90 days and what it would cost at API prices.
//!
//! The agents' own logs are the source: Claude Code's transcripts (`~/.claude/projects`),
//! Codex's session logs (`~/.codex/sessions`), Pi's (`~/.pi/agent/sessions`), Grok
//! Build's per-session totals (`~/.grok/agent-host/sessions`) and OpenCode's database. They're read
//! incrementally into `usage.db` (one row per model call), so the history survives the
//! agents cleaning up their logs (Claude Code deletes transcripts after 30 days). Rows older
//! than 90 days are dropped.
//!
//! Each call also keeps the folder the agent worked in, so spend can be told per task: an
//! agent's worktree is its task (see `dir_usage`).

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;

pub const KEEP_DAYS: i64 = 90;
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

pub struct UsageHistory {
    conn: Mutex<Connection>,
    /// When the logs were last read, so frequent lookups don't walk them every time.
    scanned: Mutex<Option<std::time::Instant>>,
}

/// One model call's tokens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Event {
    pub id: String,
    /// Unix ms.
    pub at: i64,
    pub provider: String,
    pub model: String,
    /// Input tokens not read from or written to the cache.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// The part of `cache_write` cached for an hour, which costs more (Claude Code's main thread).
    pub cache_write_1h: u64,
    /// The cost the agent reported itself (OpenCode), used over the price table.
    pub cost: Option<f64>,
    /// Folder the agent ran in (forward slashes, no trailing slash), if the log says.
    pub cwd: Option<String>,
    /// The agent session the call belongs to, if the log says.
    pub session: Option<String>,
}

/// Tokens and cost of one provider/model in one hour.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Bucket {
    /// Start of the hour (unix ms).
    pub hour: i64,
    pub provider: String,
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost: f64,
    /// False when the model has no known price (its cost counts as 0).
    pub priced: bool,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl UsageHistory {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    /// A consistent copy of the database at `dest` (the live file may have changes in its WAL).
    pub fn vacuum_into(&self, dest: &Path) -> rusqlite::Result<()> {
        self.conn.lock().unwrap().execute("VACUUM INTO ?1", [dest.to_string_lossy()]).map(|_| ())
    }

    fn init(mut conn: Connection) -> rusqlite::Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
                id TEXT PRIMARY KEY,
                at INTEGER NOT NULL,
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                input INTEGER NOT NULL,
                output INTEGER NOT NULL,
                cache_read INTEGER NOT NULL,
                cache_write INTEGER NOT NULL,
                cost REAL
            );
            CREATE INDEX IF NOT EXISTS events_by_time ON events (at);
            -- How far each log has been read, and what's needed to carry on from there.
            CREATE TABLE IF NOT EXISTS files (path TEXT PRIMARY KEY, offset INTEGER NOT NULL, state TEXT);
            CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        if conn.prepare("SELECT cwd FROM events LIMIT 0").is_err() {
            // Added later: read every log again so the rows still there get their folder.
            conn.execute_batch(
                "ALTER TABLE events ADD COLUMN cwd TEXT;
                 DELETE FROM files;
                 DELETE FROM kv WHERE key = 'opencode';",
            )?;
        }
        if conn.prepare("SELECT cache_write_1h FROM events LIMIT 0").is_err() {
            // Added later too: read the logs again so cache writes get their duration.
            conn.execute_batch(
                "ALTER TABLE events ADD COLUMN cache_write_1h INTEGER NOT NULL DEFAULT 0;
                 DELETE FROM files;
                 DELETE FROM kv WHERE key = 'opencode';",
            )?;
        }
        if conn.prepare("SELECT session FROM events LIMIT 0").is_err() {
            // Added later too: read every log again so the rows still there get their session.
            conn.execute_batch(
                "ALTER TABLE events ADD COLUMN session TEXT;
                 DELETE FROM files;
                 DELETE FROM kv WHERE key = 'opencode';",
            )?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS events_by_cwd ON events (cwd, at);
             CREATE INDEX IF NOT EXISTS events_by_session ON events (session);",
        )?;
        let codex_v2: Option<String> = conn
            .query_row("SELECT value FROM kv WHERE key = 'codex_id_v2'", [], |r| r.get(0))
            .optional()?;
        // A failed migration rolls back and is tried again next start; the history still opens.
        if codex_v2.is_none() && let Err(e) = Self::migrate_codex_ids(&mut conn, codex_sessions().as_deref()) {
            eprintln!("usage history: codex id migration failed: {e}");
        }
        Ok(Self { conn: Mutex::new(conn), scanned: Mutex::new(None) })
    }

    /// Codex rows used to be keyed by byte offset (`codex:<file>:<offset>`), so a rollout that
    /// micro-compaction shrank was read again from the start and its calls stored twice. Keys
    /// are `codex:<file>:t<total>` now. In one transaction (all or nothing, and marked done so
    /// it runs once): collapse the old rows that are the same call of the same file, and for
    /// rollouts still on disk drop their old rows and bookmark, so the next scan rewrites them.
    fn migrate_codex_ids(conn: &mut Connection, codex_root: Option<&Path>) -> rusqlite::Result<()> {
        let tracked: Vec<String> = conn
            .prepare("SELECT path FROM files")?
            .query_map([], |r| r.get::<_, String>(0))?
            .flatten()
            .collect();
        let tx = conn.transaction()?;
        // The same call read twice has the same file, time, model and tokens; another call of
        // the same file at the same millisecond with the very same counts isn't plausible.
        tx.execute(
            "WITH old AS (
                 SELECT rowid AS r, substr(id, 7, instr(substr(id, 7), ':') - 1) AS file,
                        at, model, input, output, cache_read, cache_write, cache_write_1h, COALESCE(session, '') AS session
                 FROM events
                 WHERE provider = 'codex' AND id LIKE 'codex:%:%' AND id NOT GLOB 'codex:*:t[0-9]*'
             )
             DELETE FROM events WHERE rowid IN (
                 SELECT r FROM old WHERE r NOT IN (
                     SELECT MIN(r) FROM old
                     GROUP BY file, session, at, model, input, output, cache_read, cache_write, cache_write_1h
                 )
             )",
            [],
        )?;
        for path in tracked {
            let p = Path::new(&path);
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
            // Only rollouts the next scan will read again (else their rows would be lost).
            if !name.starts_with("rollout-") || !name.ends_with(".jsonl") || !p.is_file() || !codex_root.is_some_and(|r| p.starts_with(r)) {
                continue;
            }
            let prefix = format!("codex:{name}:");
            let v2_prefix = format!("codex:{name}:t");
            tx.execute(
                "DELETE FROM events WHERE provider = 'codex' AND substr(id, 1, length(?1)) = ?1 AND substr(id, 1, length(?2)) != ?2",
                params![prefix, v2_prefix],
            )?;
            tx.execute("DELETE FROM files WHERE path = ?1", [&path])?;
        }
        tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('codex_id_v2', '1')", [])?;
        tx.commit()
    }

    #[cfg(test)]
    fn in_memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn insert(conn: &Connection, events: &[Event]) -> rusqlite::Result<()> {
        let mut stmt = conn.prepare_cached(
            "INSERT OR REPLACE INTO events (id, at, provider, model, input, output, cache_read, cache_write, cost, cwd, session, cache_write_1h)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        for e in events {
            stmt.execute(params![e.id, e.at, e.provider, e.model, e.input as i64, e.output as i64, e.cache_read as i64, e.cache_write as i64, e.cost, e.cwd, e.session, e.cache_write_1h as i64])?;
        }
        Ok(())
    }

    /// Reads what's new in the agents' logs and drops rows past the 90 days.
    pub fn scan(&self) {
        let cutoff = now_ms() - KEEP_DAYS * DAY_MS;
        let mut conn = self.conn.lock().unwrap();
        if let Some(root) = claude_projects() {
            for file in jsonl_files(&root, cutoff) {
                let _ = scan_file(&mut conn, &file, cutoff, claude_events);
            }
        }
        if let Some(root) = codex_sessions() {
            for file in jsonl_files(&root, cutoff) {
                let _ = scan_file(&mut conn, &file, cutoff, codex_events);
            }
        }
        if let Some(root) = pi_sessions() {
            for file in jsonl_files(&root, cutoff) {
                let _ = scan_file(&mut conn, &file, cutoff, pi_events);
            }
        }
        for file in agy_transcripts(cutoff) {
            let _ = scan_file(&mut conn, &file, cutoff, agy_events);
        }
        if let Some(root) = grok_sessions() {
            let _ = scan_grok(&mut conn, &root, cutoff);
        }
        let _ = scan_opencode(&mut conn, cutoff);
        let _ = conn.execute("DELETE FROM events WHERE at < ?1", [cutoff]);
        *self.scanned.lock().unwrap() = Some(std::time::Instant::now());
    }

    /// Scans unless that happened less than `max_age` ago.
    pub fn scan_if_stale(&self, max_age: std::time::Duration) {
        let fresh = self.scanned.lock().unwrap().is_some_and(|t| t.elapsed() < max_age);
        if !fresh {
            self.scan();
        }
    }

    /// Spend in `dir` (and folders under it) since `since` (unix ms).
    pub fn dir_usage(&self, dir: &str, since: i64, prices: &Prices) -> rusqlite::Result<DirUsage> {
        let dir = norm_dir(dir);
        let under = format!("{}/%", dir.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT ?1, provider, model, SUM(input), SUM(output), SUM(cache_read), SUM(cache_write), SUM(cost), COUNT(cost),
                    MIN(at), MAX(at), COUNT(*), SUM(cache_write_1h),
                    SUM(CASE WHEN cost IS NULL THEN input ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN output ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_read ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_write ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_write_1h ELSE 0 END)
             FROM events WHERE (cwd = ?1 OR cwd LIKE ?2 ESCAPE '\\') AND at >= ?3 GROUP BY provider, model",
        )?;
        let rows = stmt.query_map(params![dir, under, since], dir_row)?;
        let mut out = fold_dirs(rows, prices)?;
        Ok(out.pop().unwrap_or_else(|| DirUsage { dir, ..Default::default() }))
    }

    /// Spend in an agent session (Claude Code's or OpenCode's session id, Codex's thread id), for
    /// a pane that shares its folder with others. Comes back keyed by the session in `dir`.
    pub fn session_usage(&self, session: &str, prices: &Prices) -> rusqlite::Result<DirUsage> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT ?1, provider, model, SUM(input), SUM(output), SUM(cache_read), SUM(cache_write), SUM(cost), COUNT(cost),
                    MIN(at), MAX(at), COUNT(*), SUM(cache_write_1h),
                    SUM(CASE WHEN cost IS NULL THEN input ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN output ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_read ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_write ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_write_1h ELSE 0 END)
             FROM events WHERE session = ?1 GROUP BY provider, model",
        )?;
        let rows = stmt.query_map(params![session], dir_row)?;
        let mut out = fold_dirs(rows, prices)?;
        Ok(out.pop().unwrap_or_else(|| DirUsage { dir: session.to_string(), ..Default::default() }))
    }

    /// Spend per checkout (repo or worktree) since `since`, most expensive first, for telling
    /// which tasks cost the most.
    pub fn by_dir(&self, since: i64, prices: &Prices) -> rusqlite::Result<Vec<DirUsage>> {
        self.by_dir_with(since, prices, checkout_root)
    }

    fn by_dir_with(&self, since: i64, prices: &Prices, root: impl Fn(&str) -> String) -> rusqlite::Result<Vec<DirUsage>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT cwd, provider, model, SUM(input), SUM(output), SUM(cache_read), SUM(cache_write), SUM(cost), COUNT(cost),
                    MIN(at), MAX(at), COUNT(*), SUM(cache_write_1h),
                    SUM(CASE WHEN cost IS NULL THEN input ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN output ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_read ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_write ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_write_1h ELSE 0 END)
             FROM events WHERE cwd IS NOT NULL AND at >= ?1 GROUP BY cwd, provider, model",
        )?;
        let rows = stmt.query_map(params![since], dir_row)?;
        Ok(group_by_checkout(fold_dirs(rows, prices)?, root))
    }

    /// Hourly totals per model since `since` (unix ms).
    pub fn buckets(&self, since: i64, prices: &Prices) -> rusqlite::Result<Vec<Bucket>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT (at / ?2) * ?2 AS hour, provider, model, SUM(input), SUM(output), SUM(cache_read), SUM(cache_write),
                    SUM(cost), COUNT(cost), COUNT(*),
                    SUM(CASE WHEN cost IS NULL THEN input ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN output ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_read ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_write ELSE 0 END),
                    SUM(CASE WHEN cost IS NULL THEN cache_write_1h ELSE 0 END)
             FROM events WHERE at >= ?1 GROUP BY hour, provider, model ORDER BY hour",
        )?;
        let rows = stmt.query_map(params![since, HOUR_MS], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                [r.get::<_, i64>(3)? as u64, r.get::<_, i64>(4)? as u64, r.get::<_, i64>(5)? as u64, r.get::<_, i64>(6)? as u64],
                [r.get::<_, i64>(10)? as u64, r.get::<_, i64>(11)? as u64, r.get::<_, i64>(12)? as u64, r.get::<_, i64>(13)? as u64, r.get::<_, i64>(14)? as u64],
                r.get::<_, Option<f64>>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (hour, provider, model, [input, output, cache_read, cache_write], unreported, reported, reported_rows, total_rows) = row?;
            let (cost, priced) = cost_of(prices, &model, reported_rows, total_rows, reported, unreported);
            out.push(Bucket { hour, provider, model, input, output, cache_read, cache_write, cost, priced });
        }
        Ok(out)
    }
}

/// Tokens and cost of one model within a folder's spend.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub provider: String,
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost: f64,
    pub priced: bool,
}

/// What the agents spent working in one folder (an agent's worktree is its task).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DirUsage {
    pub dir: String,
    pub cost: f64,
    /// False when a model has no known price (its cost counts as 0).
    pub priced: bool,
    pub tokens: u64,
    /// Model calls.
    pub calls: u64,
    /// First and last call (unix ms).
    pub first_at: Option<i64>,
    pub last_at: Option<i64>,
    /// Most expensive first.
    pub models: Vec<ModelUsage>,
}

impl Default for DirUsage {
    fn default() -> Self {
        Self { dir: String::new(), cost: 0.0, priced: true, tokens: 0, calls: 0, first_at: None, last_at: None, models: Vec::new() }
    }
}

type DirRow = (String, String, String, [u64; 5], [u64; 5], Option<f64>, i64, [i64; 3]);

/// dir, provider, model, token sums, unreported-cost token sums, reported cost sum and count, first, last, calls.
fn dir_row(r: &rusqlite::Row) -> rusqlite::Result<DirRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        [r.get::<_, i64>(3)? as u64, r.get::<_, i64>(4)? as u64, r.get::<_, i64>(5)? as u64, r.get::<_, i64>(6)? as u64, r.get::<_, i64>(12)? as u64],
        [r.get::<_, i64>(13)? as u64, r.get::<_, i64>(14)? as u64, r.get::<_, i64>(15)? as u64, r.get::<_, i64>(16)? as u64, r.get::<_, i64>(17)? as u64],
        r.get(7)?,
        r.get(8)?,
        [r.get(9)?, r.get(10)?, r.get(11)?],
    ))
}

/// Rows per folder and model into one total per folder, most expensive first.
fn fold_dirs(rows: impl Iterator<Item = rusqlite::Result<DirRow>>, prices: &Prices) -> rusqlite::Result<Vec<DirUsage>> {
    let mut by: HashMap<String, DirUsage> = HashMap::new();
    for row in rows {
        let (dir, provider, model, [input, output, cache_read, cache_write, _], unreported, reported, reported_rows, [first, last, calls]) = row?;
        let (cost, priced) = cost_of(prices, &model, reported_rows, calls, reported, unreported);
        let d = by.entry(dir.clone()).or_insert_with(|| DirUsage { dir, ..Default::default() });
        d.cost += cost;
        d.priced &= priced;
        d.tokens += input + output + cache_read + cache_write;
        d.calls += calls as u64;
        d.first_at = Some(d.first_at.map_or(first, |f| f.min(first)));
        d.last_at = Some(d.last_at.map_or(last, |l| l.max(last)));
        d.models.push(ModelUsage { provider, model, input, output, cache_read, cache_write, cost, priced });
    }
    let mut out: Vec<DirUsage> = by.into_values().collect();
    for d in &mut out {
        d.models.sort_by(|a, b| b.cost.total_cmp(&a.cost));
    }
    out.sort_by(|a, b| b.cost.total_cmp(&a.cost).then(b.tokens.cmp(&a.tokens)));
    Ok(out)
}

/// The checkout a folder belongs to (the nearest folder above it with a `.git`, so a repo or a
/// worktree), or the folder itself when there's none (or it's gone).
fn checkout_root(dir: &str) -> String {
    let mut path = Some(Path::new(dir));
    while let Some(p) = path {
        if p.join(".git").exists() {
            return norm_dir(&p.to_string_lossy());
        }
        path = p.parent();
    }
    dir.to_string()
}

/// Merges folders of the same checkout: an agent that `cd`s into `src` is still on the same task.
fn group_by_checkout(dirs: Vec<DirUsage>, root: impl Fn(&str) -> String) -> Vec<DirUsage> {
    let mut by: HashMap<String, DirUsage> = HashMap::new();
    for d in dirs {
        let key = root(&d.dir);
        let Some(p) = by.get_mut(&key) else {
            by.insert(key.clone(), DirUsage { dir: key, ..d });
            continue;
        };
        p.cost += d.cost;
        p.priced &= d.priced;
        p.tokens += d.tokens;
        p.calls += d.calls;
        p.first_at = [p.first_at, d.first_at].into_iter().flatten().min();
        p.last_at = p.last_at.max(d.last_at);
        for m in d.models {
            match p.models.iter_mut().find(|x| x.provider == m.provider && x.model == m.model) {
                Some(x) => {
                    x.input += m.input;
                    x.output += m.output;
                    x.cache_read += m.cache_read;
                    x.cache_write += m.cache_write;
                    x.cost += m.cost;
                }
                None => p.models.push(m),
            }
        }
    }
    let mut out: Vec<DirUsage> = by.into_values().collect();
    for d in &mut out {
        d.models.sort_by(|a, b| b.cost.total_cmp(&a.cost));
    }
    out.sort_by(|a, b| b.cost.total_cmp(&a.cost).then(b.tokens.cmp(&a.tokens)));
    out
}

/// OpenCode/Pi report a cost per call; elsewhere (and for any NULL-cost rows in a mixed group)
/// it comes from the price table.
fn cost_of(
    prices: &Prices,
    model: &str,
    reported_rows: i64,
    total_rows: i64,
    reported_cost: Option<f64>,
    [input, output, cache_read, cache_write, cache_write_1h]: [u64; 5],
) -> (f64, bool) {
    if reported_rows >= total_rows && reported_rows > 0 {
        return (reported_cost.unwrap_or(0.0), true);
    }
    let base = if reported_rows > 0 { reported_cost.unwrap_or(0.0) } else { 0.0 };
    match prices.get(model) {
        Some(p) => (base + p.cost(input, output, cache_read, cache_write) + p.hour_cache_premium(cache_write_1h), true),
        None => (base, false),
    }
}

/// Folders compare with forward slashes and without a trailing slash.
pub fn norm_dir(dir: &str) -> String {
    let d = dir.replace('\\', "/");
    match d.trim_end_matches('/') {
        "" => d,
        trimmed => trimmed.to_string(),
    }
}

/// Reads the complete lines added to `path` since the last scan.
fn scan_file(conn: &mut Connection, path: &Path, cutoff: i64, parse: fn(&str, &Path, u64, &mut Value) -> Option<Event>) -> rusqlite::Result<()> {
    let key = path.to_string_lossy().to_string();
    let (mut offset, state): (u64, Option<String>) = conn
        .query_row("SELECT offset, state FROM files WHERE path = ?1", [&key], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)))
        .optional()?
        .unwrap_or((0, None));
    let mut state: Value = state.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
    let Ok(mut file) = std::fs::File::open(path) else { return Ok(()) };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len < offset {
        // Rewritten: start over.
        offset = 0;
        state = Value::Null;
    }
    if len == offset {
        return Ok(());
    }
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return Ok(());
    }
    let mut buf = Vec::new();
    let _ = file.take(len - offset).read_to_end(&mut buf);
    // A line still being written is read next time.
    let Some(end) = buf.iter().rposition(|b| *b == b'\n').map(|i| i + 1) else { return Ok(()) };

    let mut events = Vec::new();
    let mut pos = offset;
    for line in buf[..end].split(|b| *b == b'\n') {
        let at = pos;
        pos += line.len() as u64 + 1;
        let Ok(line) = std::str::from_utf8(line) else { continue };
        if let Some(e) = parse(line, path, at, &mut state).filter(|e| e.at >= cutoff) {
            events.push(e);
        }
    }
    let tx = conn.transaction()?;
    UsageHistory::insert(&tx, &events)?;
    tx.execute(
        "INSERT OR REPLACE INTO files (path, offset, state) VALUES (?1, ?2, ?3)",
        params![key, (offset + end as u64) as i64, (!state.is_null()).then(|| state.to_string())],
    )?;
    tx.commit()
}

/// `.jsonl` files under `root` (any depth) changed since `since`.
pub(crate) fn jsonl_files(root: &Path, since: i64) -> Vec<PathBuf> {
    let since = std::time::UNIX_EPOCH + std::time::Duration::from_millis(since.max(0) as u64);
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "jsonl")
                && entry.metadata().ok().and_then(|m| m.modified().ok()).is_some_and(|m| m >= since)
            {
                out.push(path);
            }
        }
    }
    out
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

fn timestamp(v: &Value) -> Option<i64> {
    v["timestamp"].as_str().and_then(crate::usage::parse_rfc3339)
}

// Claude Code ------------------------------------------------------------------------------------

pub(crate) fn claude_projects() -> Option<PathBuf> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".claude")))?;
    Some(dir.join("projects"))
}

/// An assistant message in a transcript. A response split into several lines repeats the
/// message id; the row is replaced, so the last line's (final) usage counts once.
fn claude_events(line: &str, _path: &Path, _at: u64, _state: &mut Value) -> Option<Event> {
    if !line.contains("\"usage\"") || !line.contains("\"assistant\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "assistant" {
        return None;
    }
    let m = &v["message"];
    let u = &m["usage"];
    let model = m["model"].as_str()?;
    if model == "<synthetic>" {
        return None;
    }
    let id = m["id"].as_str().or_else(|| v["uuid"].as_str())?;
    let request = v["requestId"].as_str().unwrap_or("");
    Some(Event {
        id: format!("claude:{id}:{request}"),
        at: timestamp(&v)?,
        provider: "claude".into(),
        model: model.into(),
        input: n(&u["input_tokens"]),
        output: n(&u["output_tokens"]),
        cache_read: n(&u["cache_read_input_tokens"]),
        cache_write: n(&u["cache_creation_input_tokens"]),
        cache_write_1h: n(&u["cache_creation"]["ephemeral_1h_input_tokens"]),
        cost: None,
        cwd: v["cwd"].as_str().map(norm_dir),
        session: v["sessionId"].as_str().map(String::from),
    })
    .filter(|e| e.input + e.output + e.cache_read + e.cache_write > 0)
}

// Codex -----------------------------------------------------------------------------------------

pub(crate) fn codex_sessions() -> Option<PathBuf> {
    let home = std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".codex")))?;
    Some(home.join("sessions"))
}

/// A `token_count` event after a turn. Codex repeats the event without new usage (e.g. for
/// rate limit updates), so a turn counts only when the session's running total grew. The
/// model comes from the latest `turn_context`. `state` carries both across scans.
fn codex_events(line: &str, path: &Path, at: u64, state: &mut Value) -> Option<Event> {
    if line.contains("\"turn_context\"") || line.contains("\"session_meta\"") {
        let v: Value = serde_json::from_str(line).ok()?;
        if let Some(model) = v["payload"]["model"].as_str() {
            state["model"] = model.into();
        }
        if let Some(cwd) = v["payload"]["cwd"].as_str() {
            state["cwd"] = norm_dir(cwd).into();
        }
        // A subagent's thread has its own id but counts toward the session that spawned it:
        // `session_id` is the root thread's (older versions only name the parent).
        let p = &v["payload"];
        let session = p["session_id"].as_str().or_else(|| p["parent_thread_id"].as_str()).or_else(|| p["id"].as_str());
        if line.contains("\"session_meta\"") && let Some(id) = session {
            state["session"] = id.into();
        }
        return None;
    }
    if !line.contains("\"token_count\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let info = &v["payload"]["info"];
    let total = info["total_token_usage"]["total_tokens"].as_u64()?;
    if state["total"].as_u64().is_some_and(|t| t >= total) {
        return None;
    }
    state["total"] = total.into();
    let u = &info["last_token_usage"];
    // OpenAI counts cached input inside `input_tokens`.
    let cache_read = n(&u["cached_input_tokens"]);
    let cache_write = n(&u["cache_write_input_tokens"]);
    // Key by the strictly monotonic `total` rather than byte offset `at`: micro-compaction can
    // trim earlier tool outputs and shrink the rollout, shifting byte offsets on re-scan.
    Some(Event {
        id: format!("codex:{}:t{total}", path.file_name()?.to_string_lossy()),
        at: timestamp(&v)?,
        provider: "codex".into(),
        model: state["model"].as_str().unwrap_or("unknown").into(),
        input: n(&u["input_tokens"]).saturating_sub(cache_read + cache_write),
        // Reasoning tokens are already part of the output.
        output: n(&u["output_tokens"]),
        cache_read,
        cache_write,
        cache_write_1h: 0,
        cost: None,
        cwd: state["cwd"].as_str().map(String::from),
        session: state["session"].as_str().map(String::from),
    })
    .filter(|e| e.input + e.output + e.cache_read + e.cache_write > 0)
}

// Pi --------------------------------------------------------------------------------------------

fn pi_sessions() -> Option<PathBuf> {
    let dir = std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".pi").join("agent")))?;
    Some(dir.join("sessions"))
}

/// An assistant message in a session log. The first line names the session and its folder;
/// `state` carries both across scans. Pi reports the cost at API prices itself.
fn pi_events(line: &str, _path: &Path, _at: u64, state: &mut Value) -> Option<Event> {
    if line.starts_with(r#"{"type":"session""#) {
        let v: Value = serde_json::from_str(line).ok()?;
        state["session"] = v["id"].clone();
        if let Some(cwd) = v["cwd"].as_str() {
            state["cwd"] = norm_dir(cwd).into();
        }
        return None;
    }
    if !line.contains("\"usage\"") || !line.contains("\"assistant\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let m = &v["message"];
    if v["type"] != "message" || m["role"] != "assistant" {
        return None;
    }
    let u = &m["usage"];
    let session = state["session"].as_str();
    Some(Event {
        id: format!("pi:{}:{}", session.unwrap_or(""), v["id"].as_str()?),
        at: timestamp(&v)?,
        provider: "pi".into(),
        model: m["model"].as_str()?.into(),
        input: n(&u["input"]),
        output: n(&u["output"]),
        cache_read: n(&u["cacheRead"]),
        cache_write: n(&u["cacheWrite"]),
        cache_write_1h: 0,
        cost: u["cost"]["total"].as_f64().filter(|c| *c > 0.0),
        cwd: state["cwd"].as_str().map(String::from),
        session: session.map(String::from),
    })
    .filter(|e| e.input + e.output + e.cache_read + e.cache_write > 0)
}

// Antigravity (Gemini) --------------------------------------------------------------------------

fn agy_transcripts(cutoff: i64) -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return Vec::new() };
    let since = std::time::UNIX_EPOCH + std::time::Duration::from_millis(cutoff.max(0) as u64);
    let mut out = Vec::new();
    for dir in [home.join(".gemini/antigravity-cli/brain"), home.join(".gemini/antigravity/brain")] {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path().join(".system_generated/logs/transcript.jsonl");
            if path.metadata().ok().and_then(|m| m.modified().ok()).is_some_and(|m| m >= since) {
                out.push(path);
            }
        }
    }
    out
}

fn strip_effort_suffix(model: &str) -> &str {
    for suffix in ["-xhigh", "-high", "-medium", "-low", "-default"] {
        if let Some(base) = model.strip_suffix(suffix) {
            return base;
        }
    }
    model
}

fn agy_session_id(path: &Path) -> Option<String> {
    // .../<session-id>/.system_generated/logs/transcript.jsonl
    path.parent()?.parent()?.parent()?.file_name().map(|s| s.to_string_lossy().into_owned())
}

/// One model turn in an Antigravity (`agy`) transcript. `agy` reports `input_tokens` excluding
/// `cache_read_tokens` and `cache_creation_tokens`.
fn agy_events(line: &str, path: &Path, at: u64, _state: &mut Value) -> Option<Event> {
    if !line.contains("\"PLANNER_RESPONSE\"") || !line.contains("\"input_tokens\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "PLANNER_RESPONSE" || v["status"] != "DONE" {
        return None;
    }
    let model = strip_effort_suffix(v["model"].as_str()?);
    let ts = v["created_at"].as_str().and_then(crate::usage::parse_rfc3339)?;
    let session = agy_session_id(path);
    let step = v["step_index"].as_u64().map_or(at, |s| s);
    let input = n(&v["input_tokens"]);
    let output = n(&v["output_tokens"]);
    let cache_read = n(&v["cache_read_tokens"]);
    let cache_write = n(&v["cache_creation_tokens"]).max(n(&v["cache_write_tokens"]));
    Some(Event {
        id: format!("agy:{}:{step}", session.as_deref().unwrap_or("")),
        at: ts,
        provider: "agy".into(),
        model: model.into(),
        input,
        output,
        cache_read,
        cache_write,
        cache_write_1h: 0,
        cost: None,
        cwd: None,
        session,
    })
    .filter(|e| e.input + e.output + e.cache_read + e.cache_write > 0)
}

// OpenCode --------------------------------------------------------------------------------------

/// Assistant messages updated since the last scan (with a day's margin for ones still running).
fn scan_opencode(conn: &mut Connection, cutoff: i64) -> rusqlite::Result<()> {
    let Some(db) = crate::usage::opencode_db() else { return Ok(()) };
    let mark: i64 = conn
        .query_row("SELECT value FROM kv WHERE key = 'opencode'", [], |r| r.get::<_, String>(0))
        .optional()?
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let since = cutoff.max(mark - DAY_MS);
    // The folder is the session's; databases without the sessions table go without.
    let mut stmt = db
        .prepare(
            "SELECT m.id, m.time_created, m.time_updated, m.data, s.directory, m.session_id FROM session_message m
             LEFT JOIN session_v2 s ON s.id = m.session_id WHERE m.type = 'assistant' AND m.time_updated >= ?1",
        )
        .or_else(|_| db.prepare("SELECT id, time_created, time_updated, data, NULL, session_id FROM session_message WHERE type = 'assistant' AND time_updated >= ?1"))?;
    let mut newest = mark;
    let events: Vec<Event> = stmt
        .query_map([since], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, Option<String>>(5)?))
        })?
        .flatten()
        .filter_map(|(id, created, updated, data, dir, session)| {
            newest = newest.max(updated);
            let mut e = opencode_event(&id, created, &serde_json::from_str(&data).ok()?)?;
            e.cwd = dir.as_deref().map(norm_dir);
            e.session = session;
            Some(e)
        })
        .filter(|e| e.at >= cutoff)
        .collect();
    let tx = conn.transaction()?;
    UsageHistory::insert(&tx, &events)?;
    tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('opencode', ?1)", [newest.to_string()])?;
    tx.commit()
}

fn opencode_event(id: &str, at: i64, data: &Value) -> Option<Event> {
    let t = &data["tokens"];
    let model = data["model"]["id"].as_str().or_else(|| data["modelID"].as_str())?;
    let e = Event {
        id: format!("opencode:{id}"),
        at,
        provider: "opencode".into(),
        model: model.into(),
        input: n(&t["input"]),
        output: n(&t["output"]) + n(&t["reasoning"]),
        cache_read: n(&t["cache"]["read"]),
        cache_write: n(&t["cache"]["write"]),
        cache_write_1h: 0,
        cost: data["cost"].as_f64().filter(|c| *c > 0.0),
        cwd: None,
        session: None,
    };
    (e.input + e.output + e.cache_read + e.cache_write > 0).then_some(e)
}

// Grok Build ------------------------------------------------------------------------------------

fn grok_sessions() -> Option<PathBuf> {
    Some(crate::usage::grok_home()?.join("agent-host").join("sessions"))
}

/// Grok keeps a `usage.json` in each session's folder and rewrites it after every turn. It's read
/// again when it changed (`files` holds its modification time instead of an offset).
fn scan_grok(conn: &mut Connection, root: &Path, cutoff: i64) -> rusqlite::Result<()> {
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()) {
        let file = dir.join("usage.json");
        let Some(changed) = std::fs::metadata(&file).ok().and_then(|m| m.modified().ok()).and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64) else { continue };
        let key = file.to_string_lossy().to_string();
        let seen: Option<i64> = conn.query_row("SELECT offset FROM files WHERE path = ?1", [&key], |r| r.get(0)).optional()?;
        if changed < cutoff || seen == Some(changed) {
            continue;
        }
        let read = |p: &Path| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        // Being written right now: next time.
        let Some(usage) = read(&file) else { continue };
        let meta = read(&dir.join("meta.json")).unwrap_or_default();
        let events: Vec<Event> = grok_events(&usage, meta["workspacePaths"][0].as_str()).into_iter().filter(|e| e.at >= cutoff).collect();
        let tx = conn.transaction()?;
        UsageHistory::insert(&tx, &events)?;
        tx.execute("INSERT OR REPLACE INTO files (path, offset, state) VALUES (?1, ?2, NULL)", params![key, changed])?;
        tx.commit()?;
    }
    Ok(())
}

/// A session's turns, one event per model used in each. Its subagents' calls are turns of their
/// own here. A fork repeats the turns it inherited, so they're told apart by their own id.
/// Whether a turn ran in fast mode (which costs more) isn't recorded.
fn grok_events(usage: &Value, cwd: Option<&str>) -> Vec<Event> {
    let session = usage["sessionId"].as_str().unwrap_or_default();
    let mut out = Vec::new();
    for (i, turn) in usage["turns"].as_array().into_iter().flatten().enumerate() {
        let Some(at) = turn["endedAt"].as_str().and_then(crate::usage::parse_rfc3339) else { continue };
        let id = turn["turnId"].as_str().map_or_else(|| format!("{session}:{i}"), String::from);
        for (model, u) in turn["modelUsage"].as_object().into_iter().flatten() {
            let (cache_read, cache_write) = (n(&u["cachedReadTokens"]), n(&u["cacheCreationTokens"]));
            let e = Event {
                id: format!("grok:{id}:{model}"),
                at,
                provider: "grok".into(),
                model: model.clone(),
                // Cached input is part of the input, and reasoning part of the output.
                input: n(&u["inputTokens"]).saturating_sub(cache_read + cache_write),
                output: n(&u["outputTokens"]),
                cache_read,
                cache_write,
                cache_write_1h: 0,
                // 10^10 ticks to the dollar.
                cost: u["costUsdTicks"].as_f64().filter(|c| *c > 0.0).map(|c| c / 1e10),
                cwd: cwd.map(norm_dir),
                session: (!session.is_empty()).then(|| session.to_string()),
            };
            if e.input + e.output + e.cache_read + e.cache_write > 0 {
                out.push(e);
            }
        }
    }
    out
}

// Prices ----------------------------------------------------------------------------------------

/// US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

impl Price {
    const fn new(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Self {
        Self { input, output, cache_read, cache_write }
    }

    pub fn cost(&self, input: u64, output: u64, cache_read: u64, cache_write: u64) -> f64 {
        (input as f64 * self.input + output as f64 * self.output + cache_read as f64 * self.cache_read + cache_write as f64 * self.cache_write) / 1e6
    }

    /// What writing `tokens` to the cache for an hour costs over the 5 minutes `cache_write` is
    /// priced at: Anthropic charges 2x the input price for it instead of 1.25x.
    pub fn hour_cache_premium(&self, tokens: u64) -> f64 {
        tokens as f64 * (2.0 * self.input - self.cache_write).max(0.0) / 1e6
    }
}

/// Standard API prices (base context tier). Longest matching prefix wins.
const PRICES: &[(&str, Price)] = &[
    ("claude-fable-5-1", Price::new(10.0, 50.0, 0.25, 12.5)),
    ("claude-fable-5", Price::new(10.0, 50.0, 1.0, 12.5)),
    ("claude-opus-5", Price::new(4.0, 20.0, 0.2, 5.0)),
    ("claude-sonnet-5", Price::new(2.0, 10.0, 0.1, 2.5)),
    ("claude-haiku-5", Price::new(0.1, 0.5, 0.01, 0.125)),
    ("claude-opus-4-1", Price::new(15.0, 75.0, 1.5, 18.75)),
    ("claude-opus-4-0", Price::new(15.0, 75.0, 1.5, 18.75)),
    ("claude-opus-4-2025", Price::new(15.0, 75.0, 1.5, 18.75)),
    ("claude-opus-4", Price::new(5.0, 25.0, 0.5, 6.25)),
    ("claude-sonnet-4", Price::new(3.0, 15.0, 0.3, 3.75)),
    ("claude-3-7-sonnet", Price::new(3.0, 15.0, 0.3, 3.75)),
    ("claude-haiku-4", Price::new(1.0, 5.0, 0.1, 1.25)),
    ("claude-3-5-haiku", Price::new(0.8, 4.0, 0.08, 1.0)),
    ("gpt-6.1-sol", Price::new(2.0, 10.0, 0.1, 2.5)),
    ("gpt-6-sol", Price::new(2.0, 10.0, 0.2, 2.5)),
    ("gpt-6-luna", Price::new(0.1, 0.5, 0.01, 0.125)),
    ("gpt-6-astra", Price::new(10.0, 50.0, 1.0, 12.5)),
    ("gpt-5.6-sol", Price::new(4.0, 20.0, 0.4, 5.0)),
    ("gpt-5.6-terra", Price::new(2.0, 12.0, 0.2, 2.5)),
    ("gpt-5.6-luna", Price::new(0.2, 1.2, 0.02, 0.25)),
    ("gpt-5.6", Price::new(4.0, 20.0, 0.4, 5.0)),
    ("gpt-5.5-pro", Price::new(30.0, 180.0, 30.0, 30.0)),
    ("gpt-5.5", Price::new(5.0, 30.0, 0.5, 5.0)),
    ("gpt-5.4-pro", Price::new(30.0, 180.0, 30.0, 30.0)),
    ("gpt-5.4-mini", Price::new(0.75, 4.5, 0.075, 0.75)),
    ("gpt-5.4-nano", Price::new(0.2, 1.25, 0.02, 0.2)),
    ("gpt-5.4", Price::new(2.5, 15.0, 0.25, 2.5)),
    ("gpt-5.3", Price::new(1.75, 14.0, 0.175, 1.75)),
    ("gpt-5.2-pro", Price::new(21.0, 168.0, 21.0, 21.0)),
    ("gpt-5.2", Price::new(1.75, 14.0, 0.175, 1.75)),
    ("gpt-5-pro", Price::new(15.0, 120.0, 15.0, 15.0)),
    ("gpt-5-mini", Price::new(0.25, 2.0, 0.025, 0.25)),
    ("gpt-5-nano", Price::new(0.05, 0.4, 0.005, 0.05)),
    ("gpt-5", Price::new(1.25, 10.0, 0.125, 1.25)),
    // docs.grok.com/build/agents-window/models-and-pricing, standard speed and context.
    ("grok-5-beta", Price::new(1.0, 3.0, 0.1, 1.0)),
    ("grok-4.7", Price::new(2.0, 6.0, 0.5, 2.0)),
    ("grok-4.6", Price::new(2.0, 6.0, 0.5, 2.0)),
    ("grok-4.5", Price::new(2.0, 6.0, 0.5, 2.0)),
    ("composer-2.5", Price::new(0.5, 2.5, 0.2, 0.5)),
    ("gemini-4-carbon", Price::new(4.0, 20.0, 0.2, 4.0)),
    ("gemini-4-argon", Price::new(4.0, 20.0, 0.2, 4.0)),
    ("gemini-4-neon", Price::new(3.0, 15.0, 0.15, 3.0)),
    ("gemini-4-hydrogen", Price::new(1.5, 7.5, 0.075, 1.5)),
    ("gemini-pro-orchestrator-neon", Price::new(3.0, 15.0, 0.15, 3.0)),
    ("gemini-3.8-flash", Price::new(0.75, 3.75, 0.075, 0.75)),
    ("gemini-3.6-flash", Price::new(0.75, 3.75, 0.075, 0.75)),
    ("gemini-3.5-flash-lite", Price::new(0.25, 1.5, 0.025, 0.25)),
    ("gemini-3.1-pro", Price::new(2.0, 12.0, 0.2, 2.0)),
    ("gemini-3.1-flash-lite", Price::new(0.25, 1.5, 0.025, 0.25)),
    ("gemini-3-pro", Price::new(2.0, 12.0, 0.2, 2.0)),
    ("gemini-3-flash", Price::new(0.5, 3.0, 0.05, 0.5)),
    ("gemini-2.5-pro", Price::new(1.25, 10.0, 0.125, 1.25)),
    ("gemini-2.5-flash-lite", Price::new(0.1, 0.4, 0.01, 0.1)),
    ("gemini-2.5-flash", Price::new(0.3, 2.5, 0.03, 0.3)),
    ("gemini-2.0-flash-lite", Price::new(0.075, 0.3, 0.01875, 0.075)),
    ("gemini-2.0-flash", Price::new(0.1, 0.4, 0.025, 0.1)),
];

/// The price table, plus the models.dev catalog OpenCode keeps (when it's installed) for
/// models the table doesn't know.
pub struct Prices {
    catalog: HashMap<String, Price>,
}

impl Prices {
    pub fn load() -> Self {
        Self { catalog: crate::usage::opencode_db().and_then(|db| models_dev_prices(&db)).unwrap_or_default() }
    }

    /// "anthropic/claude-sonnet-4-5-20250929", "claude-opus-5-5[1m]" → "claude-sonnet-4-5-20250929", "claude-opus-5-5".
    fn normalize(model: &str) -> String {
        let m = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
        let m = m.split('[').next().unwrap_or(&m).to_string();
        // Bedrock / Vertex ids: "us.anthropic.claude-…-v1:0", "claude-…@20250514".
        let m = m.rsplit("anthropic.").next().unwrap_or(&m).to_string();
        m.split(['@', ':']).next().unwrap_or(&m).to_string()
    }

    pub fn get(&self, model: &str) -> Option<Price> {
        let m = Self::normalize(model);
        PRICES
            .iter()
            .filter(|(prefix, _)| m.starts_with(prefix))
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, p)| *p)
            .or_else(|| self.catalog.get(&m).copied())
    }
}

fn models_dev_prices(db: &Connection) -> Option<HashMap<String, Price>> {
    let raw: String = db.query_row("SELECT value FROM kv WHERE key = 'models-dev:catalog'", [], |r| r.get(0)).ok()?;
    let outer: Value = serde_json::from_str(&raw).ok()?;
    let body: Value = match &outer["body"] {
        Value::String(s) => serde_json::from_str(s).ok()?,
        v => v.clone(),
    };
    let mut out = HashMap::new();
    for p in body.as_object()?.values() {
        for (id, m) in p["models"].as_object().into_iter().flatten() {
            let c = &m["cost"];
            let (Some(input), Some(output)) = (c["input"].as_f64(), c["output"].as_f64()) else { continue };
            out.entry(id.to_ascii_lowercase()).or_insert(Price {
                input,
                output,
                cache_read: c["cache_read"].as_f64().unwrap_or(input),
                cache_write: c["cache_write"].as_f64().unwrap_or(input),
            });
        }
    }
    Some(out)
}

// Commands ---------------------------------------------------------------------------------------

/// Rescans every half hour, so the history keeps what the agents later delete.
pub fn start(app: &tauri::AppHandle) {
    use tauri::Manager;
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            app.state::<UsageHistory>().scan();
            std::thread::sleep(std::time::Duration::from_secs(30 * 60));
        }
    });
}

#[tauri::command]
pub async fn usage_history(app: tauri::AppHandle, days: i64) -> Result<Vec<Bucket>, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let history = app.state::<UsageHistory>();
        history.scan();
        let since = now_ms() - days.clamp(1, KEEP_DAYS) * DAY_MS;
        history.buckets(since, &Prices::load()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// When a folder was made (unix ms). A removed worktree's folder name is reused by a later task,
/// so a folder's spend only counts from then on.
fn created_at(dir: &str) -> Option<i64> {
    let t = std::fs::metadata(dir).ok()?.created().ok()?;
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

/// What the agents spent in each of `dirs` (worktrees, typically) since the folder was made.
#[tauri::command]
pub async fn usage_dirs(app: tauri::AppHandle, dirs: Vec<String>) -> Result<Vec<DirUsage>, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let history = app.state::<UsageHistory>();
        history.scan_if_stale(std::time::Duration::from_secs(20));
        let prices = Prices::load();
        let floor = now_ms() - KEEP_DAYS * DAY_MS;
        dirs.iter()
            // A minute's margin: the agent can start before the folder's timestamp settles.
            .map(|d| history.dir_usage(d, created_at(d).map_or(floor, |c| (c - 60_000).max(floor)), &prices))
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What the agents spent in each of `sessions`, keyed by the session in `dir`.
#[tauri::command]
pub async fn usage_sessions(app: tauri::AppHandle, sessions: Vec<String>) -> Result<Vec<DirUsage>, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let history = app.state::<UsageHistory>();
        history.scan_if_stale(std::time::Duration::from_secs(20));
        let prices = Prices::load();
        sessions.iter().map(|s| history.session_usage(s, &prices)).collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Spend per folder over the last `days`, most expensive first.
#[tauri::command]
pub async fn usage_by_dir(app: tauri::AppHandle, days: i64) -> Result<Vec<DirUsage>, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let history = app.state::<UsageHistory>();
        history.scan_if_stale(std::time::Duration::from_secs(20));
        let since = now_ms() - days.clamp(1, KEEP_DAYS) * DAY_MS;
        history.by_dir(since, &Prices::load()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spend_per_folder_counts_subfolders_but_not_siblings() {
        let h = UsageHistory::in_memory();
        let ev = |id: &str, at: i64, cwd: Option<&str>, out: u64| Event {
            id: id.into(),
            at,
            provider: "claude".into(),
            model: "claude-opus-5-5".into(),
            output: out,
            cwd: cwd.map(norm_dir),
            ..Default::default()
        };
        UsageHistory::insert(
            &h.conn.lock().unwrap(),
            &[
                ev("a", 10, Some("/wt/claude-1"), 1_000_000),
                ev("b", 20, Some("/wt/claude-1/src/"), 1_000_000),
                ev("c", 30, Some("/wt/claude-10"), 1_000_000),
                ev("d", 5, Some("/wt/claude-1"), 1_000_000),
                ev("e", 40, None, 1_000_000),
            ],
        )
        .unwrap();
        let prices = Prices { catalog: HashMap::new() };
        let d = h.dir_usage("/wt/claude-1/", 10, &prices).unwrap();
        // "a" and "b" (subfolder); not the sibling "claude-10", nor "d" from before the folder was made.
        assert_eq!((d.calls, d.tokens, d.first_at, d.last_at), (2, 2_000_000, Some(10), Some(20)));
        assert!((d.cost - 40.0).abs() < 1e-9, "{}", d.cost);
        assert_eq!(h.dir_usage("/nowhere", 0, &prices).unwrap().calls, 0);

        // Per checkout: claude-1 (with its src), claude-10, and none for no folder.
        let as_checkout = |d: &str| if d.starts_with("/wt/claude-1/") { "/wt/claude-1".to_string() } else { d.to_string() };
        let all = h.by_dir_with(0, &prices, as_checkout).unwrap();
        let dirs: Vec<_> = all.iter().map(|d| (d.dir.as_str(), d.calls, d.models.len())).collect();
        assert_eq!(dirs, vec![("/wt/claude-1", 3, 1), ("/wt/claude-10", 1, 1)]);
        assert_eq!((all[0].first_at, all[0].last_at), (Some(5), Some(20)));
        assert_eq!(norm_dir(r"C:\wt\x\"), "C:/wt/x");
    }

    #[test]
    fn spend_per_session_ignores_others_in_the_same_folder() {
        let h = UsageHistory::in_memory();
        let ev = |id: &str, session: Option<&str>| Event {
            id: id.into(),
            at: 10,
            provider: "claude".into(),
            model: "claude-opus-5-5".into(),
            output: 1_000_000,
            cwd: Some("/repo".into()),
            session: session.map(String::from),
            ..Default::default()
        };
        UsageHistory::insert(&h.conn.lock().unwrap(), &[ev("a", Some("s1")), ev("b", Some("s1")), ev("c", Some("s2")), ev("d", None)]).unwrap();
        let prices = Prices { catalog: HashMap::new() };
        let d = h.session_usage("s1", &prices).unwrap();
        assert_eq!((d.dir.as_str(), d.calls, d.tokens), ("s1", 2, 2_000_000));
        assert_eq!(h.session_usage("nope", &prices).unwrap().calls, 0);
    }

    #[test]
    fn reads_claude_transcripts_once_per_message() {
        let dir = std::env::temp_dir().join(format!("winfer-usage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.jsonl");
        let at = "2026-10-14T10:00:00.000Z";
        let line = |out: u64| {
            format!(
                r#"{{"type":"assistant","timestamp":"{at}","requestId":"r1","message":{{"id":"m1","model":"claude-opus-5-5","usage":{{"input_tokens":10,"output_tokens":{out},"cache_read_input_tokens":1000,"cache_creation_input_tokens":100}}}}}}"#
            )
        };
        std::fs::write(&file, format!("{}\n{}\n{{\"type\":\"user\"}}\n{}", line(5), line(50), line(7))).unwrap();

        let h = UsageHistory::in_memory();
        let mut conn = h.conn.lock().unwrap();
        scan_file(&mut conn, &file, 0, claude_events).unwrap();
        let rows: Vec<(i64, i64)> = conn.prepare("SELECT input, output FROM events").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect();
        // The unfinished last line isn't read yet.
        assert_eq!(rows, vec![(10, 50)]);
        drop(conn);

        let b = h.buckets(0, &Prices { catalog: HashMap::new() }).unwrap();
        assert_eq!(b.len(), 1);
        assert!((b[0].cost - (10.0 * 4.0 + 50.0 * 20.0 + 1000.0 * 0.2 + 100.0 * 5.0) / 1e6).abs() < 1e-12);
        assert_eq!(b[0].hour, crate::usage::parse_rfc3339(at).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_grok_sessions_again_when_they_change() {
        let root = std::env::temp_dir().join(format!("winfer-grok-usage-{}", std::process::id()));
        let dir = root.join("s1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("meta.json"), r#"{"workspacePaths":["/w/app/"]}"#).unwrap();
        // No usage yet (a subagent's own folder never gets one).
        std::fs::create_dir_all(root.join("s2")).unwrap();
        let used = |input: u64, cached: u64, output: u64| serde_json::json!({ "inputTokens": input, "outputTokens": output, "cachedReadTokens": cached, "cacheCreationTokens": 0, "reasoningTokens": 5 });
        let turn = |id: &str, models: Value| serde_json::json!({ "turnNumber": 1, "endedAt": "2027-01-01T22:01:56.675705+00:00", "turnId": id, "modelUsage": models });
        let sub = turn("usage:sub:1", serde_json::json!({ "composer-2.5": used(100, 0, 10) }));
        let first = turn("t1", serde_json::json!({ "grok-4.6": used(40_823, 21_888, 89) }));
        let write = |turns: Vec<Value>, at: u64| {
            let file = dir.join("usage.json");
            std::fs::write(&file, serde_json::json!({ "sessionId": "s1", "turns": turns }).to_string()).unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(at)).unwrap();
        };
        let h = UsageHistory::in_memory();
        let rows = || {
            let mut conn = h.conn.lock().unwrap();
            scan_grok(&mut conn, &root, 0).unwrap();
            conn.prepare("SELECT model, input, cache_read, output, cwd, session FROM events ORDER BY id").unwrap()
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?))).unwrap().flatten().collect::<Vec<_>>()
        };
        let row = |m: &str, i, c, o| (m.to_string(), i, c, o, "/w/app".to_string(), "s1".to_string());
        write(vec![first.clone()], 1000);
        assert_eq!(rows(), [row("grok-4.6", 18_935, 21_888, 89)]);
        write(vec![sub, first], 2000);
        assert_eq!(rows(), [row("grok-4.6", 18_935, 21_888, 89), row("composer-2.5", 100, 0, 10)], "the first turn counts once");
        let b = h.buckets(0, &Prices { catalog: HashMap::new() }).unwrap();
        let cost: f64 = b.iter().map(|b| b.cost).sum();
        assert!(b.iter().all(|b| b.priced && b.provider == "grok"));
        assert!((cost - (18_935.0 * 2.0 + 21_888.0 * 0.5 + 89.0 * 6.0 + 100.0 * 0.5 + 10.0 * 2.5) / 1e6).abs() < 1e-12);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn counts_codex_turns_when_the_total_grows() {
        let mut state = Value::Null;
        let path = Path::new("rollout-x.jsonl");
        let ctx = r#"{"timestamp":"2026-10-14T10:00:00.000Z","type":"turn_context","payload":{"model":"gpt-6.1-sol"}}"#;
        let count = |total: u64| {
            format!(
                r#"{{"timestamp":"2026-10-14T10:01:00.000Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"total_tokens":{total}}},"last_token_usage":{{"input_tokens":1000,"cached_input_tokens":800,"output_tokens":50}}}}}}}}"#
            )
        };
        let meta = r#"{"timestamp":"2026-10-14T10:00:00.000Z","type":"session_meta","payload":{"cwd":"/w/codex-1/"}}"#;
        assert!(codex_events(meta, path, 0, &mut state).is_none());
        assert!(codex_events(ctx, path, 0, &mut state).is_none());
        let e = codex_events(&count(1050), path, 10, &mut state).unwrap();
        assert_eq!((e.model.as_str(), e.input, e.cache_read, e.output), ("gpt-6.1-sol", 200, 800, 50));
        assert_eq!(e.cwd.as_deref(), Some("/w/codex-1"));
        assert!(codex_events(&count(1050), path, 20, &mut state).is_none());
        assert!(codex_events(&count(2100), path, 30, &mut state).is_some());
    }

    #[test]
    fn reads_pi_sessions() {
        let mut state = Value::Null;
        let path = Path::new("s.jsonl");
        let head = r#"{"type":"session","version":3,"id":"s1","timestamp":"2026-10-17T09:02:36.379Z","cwd":"/w/pi-1/"}"#;
        let msg = r#"{"type":"message","id":"d72a326c","timestamp":"2026-10-17T09:02:45.913Z","message":{"role":"assistant","model":"gpt-6.1-sol","usage":{"input":1341,"output":122,"cacheRead":12288,"cacheWrite":0,"cost":{"total":0.0051}}}}"#;
        assert!(pi_events(head, path, 0, &mut state).is_none());
        let e = pi_events(msg, path, 10, &mut state).unwrap();
        assert_eq!((e.id.as_str(), e.model.as_str(), e.input, e.output, e.cache_read), ("pi:s1:d72a326c", "gpt-6.1-sol", 1341, 122, 12288));
        assert_eq!((e.cwd.as_deref(), e.session.as_deref(), e.cost), (Some("/w/pi-1"), Some("s1"), Some(0.0051)));
        assert!(pi_events(r#"{"type":"message","message":{"role":"user"}}"#, path, 20, &mut state).is_none());
    }

    #[test]
    fn prices_models() {
        let p = Prices { catalog: HashMap::new() };
        assert_eq!(p.get("claude-opus-5-5[1m]").unwrap().input, 4.0);
        assert_eq!(p.get("anthropic/claude-sonnet-4-5-20250929").unwrap().input, 3.0);
        assert_eq!(p.get("us.anthropic.claude-opus-4-1-20250805-v1:0").unwrap().input, 15.0);
        assert_eq!(p.get("claude-opus-4-6").unwrap().input, 5.0);
        assert_eq!(p.get("gpt-5.4-mini").unwrap().input, 0.75);
        assert_eq!(p.get("gemini-4-neon-medium").unwrap().input, 3.0);
        assert_eq!(p.get("google/gemini-4-argon").unwrap().output, 20.0);
        assert_eq!(p.get("gemini-3.8-flash-high").unwrap().input, 0.75);
        assert_eq!(p.get("gemini-2.5-pro").unwrap().cache_read, 0.125);
        assert!(p.get("llama-3").is_none());
    }

    #[test]
    fn parses_antigravity_transcript_events() {
        let path = Path::new("/Users/me/.gemini/antigravity-cli/brain/conv-42/.system_generated/logs/transcript.jsonl");
        let line = r#"{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-24T18:56:07Z","model":"gemini-4-neon-medium","input_tokens":2549,"cache_read_tokens":11989,"output_tokens":158}"#;
        let e = agy_events(line, path, 0, &mut Value::Null).unwrap();
        assert_eq!((e.id.as_str(), e.provider.as_str(), e.model.as_str()), ("agy:conv-42:4", "agy", "gemini-4-neon"));
        assert_eq!((e.input, e.output, e.cache_read, e.session.as_deref()), (2549, 158, 11989, Some("conv-42")));
        let pending = r#"{"step_index":5,"type":"PLANNER_RESPONSE","status":"ACTIVE","created_at":"2026-11-24T18:56:08Z","model":"gemini-4-neon-medium","input_tokens":100}"#;
        assert!(agy_events(pending, path, 10, &mut Value::Null).is_none());
    }

    #[test]
    fn hour_long_cache_writes_cost_twice_the_input() {
        // Recorded from Claude Code (haiku): the main thread caches for an hour, its subagent
        // for 5 minutes. Claude Code reported $0.01486285 for it.
        let prices = Prices { catalog: HashMap::new() };
        let (cost, _) = cost_of(&prices, "claude-haiku-5-5", 0, 1, None, [10, 369, 99_030, 79_200, 50_494]);
        assert!((cost - 0.014_862_85).abs() < 1e-9, "{cost}");
        let line = r#"{"type":"assistant","timestamp":"2026-10-24T10:00:00.000Z","sessionId":"s","message":{"id":"m","model":"claude-haiku-5-5","usage":{"input_tokens":2,"output_tokens":3,"cache_creation_input_tokens":614,"cache_creation":{"ephemeral_1h_input_tokens":614,"ephemeral_5m_input_tokens":0}}}}"#;
        let e = claude_events(line, Path::new("s.jsonl"), 0, &mut Value::Null).unwrap();
        assert_eq!((e.cache_write, e.cache_write_1h), (614, 614));
    }

    #[test]
    fn codex_subagent_threads_count_toward_the_session_that_spawned_them() {
        let path = Path::new("rollout-x.jsonl");
        let count = r#"{"timestamp":"2026-10-14T10:01:00.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":10},"last_token_usage":{"input_tokens":10}}}}"#;
        let session = |meta: &str| {
            let mut state = Value::Null;
            codex_events(meta, path, 0, &mut state);
            codex_events(count, path, 1, &mut state).unwrap().session
        };
        let main = r#"{"timestamp":"2026-10-14T10:00:00.000Z","type":"session_meta","payload":{"id":"root","session_id":"root"}}"#;
        let child = r#"{"timestamp":"2026-10-14T10:00:00.000Z","type":"session_meta","payload":{"id":"kid","session_id":"root","parent_thread_id":"mid"}}"#;
        let old_child = r#"{"timestamp":"2026-10-14T10:00:00.000Z","type":"session_meta","payload":{"id":"kid","parent_thread_id":"root"}}"#;
        let old_main = r#"{"timestamp":"2026-10-14T10:00:00.000Z","type":"session_meta","payload":{"id":"root"}}"#;
        for meta in [main, child, old_child, old_main] {
            assert_eq!(session(meta).as_deref(), Some("root"), "{meta}");
        }
    }

    #[test]
    fn codex_rescan_after_microcompact_shrink_does_not_duplicate() {
        let dir = std::env::temp_dir().join(format!("winfer-codex-shrink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rollout-2026-10-26T21-17-42-s1.jsonl");
        let meta = r#"{"timestamp":"2026-10-26T21:17:42.000Z","type":"session_meta","payload":{"id":"s1","cwd":"/w/codex"}}"#;
        let ctx = r#"{"timestamp":"2026-10-26T21:17:42.000Z","type":"turn_context","payload":{"model":"gpt-6.1-sol"}}"#;
        let big_tool = format!(r#"{{"type":"response_item","payload":{{"type":"function_call_output","output":"{}"}}}}"#, "x".repeat(4000));
        let tc1 = r#"{"timestamp":"2026-10-26T21:18:00.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":1050},"last_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":50}}}}"#;
        let tc2 = r#"{"timestamp":"2026-10-26T21:19:00.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":2200},"last_token_usage":{"input_tokens":1100,"cached_input_tokens":900,"output_tokens":50}}}}"#;
        let tc3 = r#"{"timestamp":"2026-10-26T21:20:00.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":3500},"last_token_usage":{"input_tokens":1200,"cached_input_tokens":1000,"output_tokens":100}}}}"#;

        std::fs::write(&file, format!("{meta}\n{ctx}\n{big_tool}\n{tc1}\n{tc2}\n")).unwrap();
        let h = UsageHistory::in_memory();
        {
            let mut conn = h.conn.lock().unwrap();
            scan_file(&mut conn, &file, 0, codex_events).unwrap();
        }
        // Micro-compaction trims `big_tool` (file shrinks, shifting byte offsets) and a 3rd turn lands.
        let small_tool = r#"{"type":"response_item","payload":{"type":"function_call_output","output":"[trimmed]"}}"#;
        std::fs::write(&file, format!("{meta}\n{ctx}\n{small_tool}\n{tc1}\n{tc2}\n{tc3}\n")).unwrap();
        {
            let mut conn = h.conn.lock().unwrap();
            scan_file(&mut conn, &file, 0, codex_events).unwrap();
        }
        let d = h.session_usage("s1", &Prices { catalog: HashMap::new() }).unwrap();
        assert_eq!(d.calls, 3, "shrunk rollout re-scan must not duplicate earlier turns");
        assert_eq!((d.models[0].input, d.models[0].cache_read, d.models[0].output), (1200, 2100, 200));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_id_v2_migration_deduplicates_offset_shifted_rows() {
        let dir = std::env::temp_dir().join(format!("winfer-codex-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("sessions");
        std::fs::create_dir_all(&root).unwrap();
        let live = root.join("rollout-live.jsonl");
        let outside = dir.join("rollout-outside.jsonl");
        let tc = r#"{"timestamp":"2026-10-26T21:18:00.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":550},"last_token_usage":{"input_tokens":1500,"cached_input_tokens":1000,"output_tokens":50}}}}"#;
        std::fs::write(&live, format!("{tc}\n")).unwrap();
        std::fs::write(&outside, format!("{tc}\n")).unwrap();

        let h = UsageHistory::in_memory();
        let mut conn = h.conn.lock().unwrap();
        let ev = |id: &str, at: i64| Event {
            id: id.into(),
            at,
            provider: "codex".into(),
            model: "gpt-6.1-sol".into(),
            input: 500,
            output: 50,
            cache_read: 1000,
            session: Some("s1".into()),
            ..Default::default()
        };
        UsageHistory::insert(
            &conn,
            &[
                // A deleted rollout read twice (offsets shifted): one call, stored twice.
                ev("codex:rollout-old.jsonl:99562", 1000),
                ev("codex:rollout-old.jsonl:58299", 1000),
                ev("codex:rollout-old.jsonl:73211", 2000),
                // Another rollout's call that happens to look the same: a different call.
                ev("codex:rollout-other.jsonl:58299", 1000),
                // Already stable ids: never touched.
                ev("codex:rollout-new.jsonl:t550", 1000),
                ev("codex:rollout-new.jsonl:t1100", 1000),
                // Rollouts still on disk: inside the scanned root, and outside it.
                ev("codex:rollout-live.jsonl:0", 1000),
                ev("codex:rollout-live.jsonl:300", 1000),
                ev("codex:rollout-outside.jsonl:0", 1000),
                // Other providers: never touched.
                Event { provider: "claude".into(), ..ev("claude:m1:r1", 1000) },
                Event { provider: "claude".into(), ..ev("claude:m2:r2", 1000) },
            ],
        )
        .unwrap();
        for f in [&live, &outside] {
            conn.execute("INSERT INTO files (path, offset) VALUES (?1, 999)", [f.to_string_lossy()]).unwrap();
        }
        conn.execute("DELETE FROM kv WHERE key = 'codex_id_v2'", []).unwrap();
        UsageHistory::migrate_codex_ids(&mut conn, Some(&root)).unwrap();
        let ids = |conn: &Connection| -> Vec<String> {
            conn.prepare("SELECT id FROM events ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect()
        };
        let after = ids(&conn);
        assert_eq!(
            after,
            [
                "claude:m1:r1",
                "claude:m2:r2",
                "codex:rollout-new.jsonl:t1100",
                "codex:rollout-new.jsonl:t550",
                "codex:rollout-old.jsonl:73211",
                "codex:rollout-old.jsonl:99562",
                "codex:rollout-other.jsonl:58299",
                // Its rows stay: the scan wouldn't read it again.
                "codex:rollout-outside.jsonl:0",
            ]
        );
        let bookmarks: Vec<String> = conn.prepare("SELECT path FROM files").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
        assert_eq!(bookmarks, [outside.to_string_lossy().to_string()], "the live rollout is read again from the start");
        // Marked done; and running it again changes nothing.
        let done: String = conn.query_row("SELECT value FROM kv WHERE key = 'codex_id_v2'", [], |r| r.get(0)).unwrap();
        assert_eq!(done, "1");
        UsageHistory::migrate_codex_ids(&mut conn, Some(&root)).unwrap();
        assert_eq!(ids(&conn), after);
        // The re-scan writes the live rollout's call once, with a stable id.
        scan_file(&mut conn, &live, 0, codex_events).unwrap();
        assert!(ids(&conn).contains(&"codex:rollout-live.jsonl:t550".to_string()));
        assert_eq!(ids(&conn).iter().filter(|i| i.starts_with("codex:rollout-live.jsonl:")).count(), 1);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_id_v2_migration_rolls_back_when_it_fails() {
        let h = UsageHistory::in_memory();
        let mut conn = h.conn.lock().unwrap();
        conn.execute("DELETE FROM kv WHERE key = 'codex_id_v2'", []).unwrap();
        UsageHistory::insert(
            &conn,
            &[
                Event { id: "codex:rollout-a.jsonl:1".into(), at: 1, provider: "codex".into(), model: "m".into(), output: 5, ..Default::default() },
                Event { id: "codex:rollout-a.jsonl:2".into(), at: 1, provider: "codex".into(), model: "m".into(), output: 5, ..Default::default() },
            ],
        )
        .unwrap();
        // Make its last step fail (after the dedupe already ran inside the transaction).
        conn.execute_batch("CREATE TRIGGER no_kv BEFORE INSERT ON kv BEGIN SELECT RAISE(ABORT, 'boom'); END;").unwrap();
        assert!(UsageHistory::migrate_codex_ids(&mut conn, None).is_err());
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 2, "nothing is deleted unless the whole migration commits");
        conn.execute_batch("DROP TRIGGER no_kv;").unwrap();
        UsageHistory::migrate_codex_ids(&mut conn, None).unwrap();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn mixed_reported_and_unreported_cost_rows_price_the_unreported_ones() {
        let h = UsageHistory::in_memory();
        let hour = 1_790_000_000_000_i64 / HOUR_MS * HOUR_MS;
        UsageHistory::insert(
            &h.conn.lock().unwrap(),
            &[
                Event {
                    id: "opencode:1".into(),
                    at: hour + 10,
                    provider: "opencode".into(),
                    model: "gpt-6.1-sol".into(),
                    input: 1_000_000,
                    cost: Some(0.50),
                    cwd: Some("/w/a".into()),
                    ..Default::default()
                },
                Event {
                    id: "opencode:2".into(),
                    at: hour + 20,
                    provider: "opencode".into(),
                    model: "gpt-6.1-sol".into(),
                    input: 1_000_000,
                    cost: None,
                    cwd: Some("/w/a".into()),
                    ..Default::default()
                },
            ],
        )
        .unwrap();
        let prices = Prices { catalog: HashMap::new() };
        // Row 1 reported $0.50; Row 2 is 1M uncached input on gpt-6.1-sol ($2.00/M) -> total $2.50.
        let buckets = h.buckets(0, &prices).unwrap();
        assert_eq!(buckets.len(), 1);
        assert!(buckets[0].priced);
        assert!((buckets[0].cost - 2.50).abs() < 1e-9, "got {}", buckets[0].cost);
        let dir = h.dir_usage("/w/a", 0, &prices).unwrap();
        assert!(dir.priced);
        assert!((dir.cost - 2.50).abs() < 1e-9, "got {}", dir.cost);
    }
}

#[cfg(test)]
mod machine {
    /// Scans this machine's real logs: `cargo test usage_history_on_this_machine -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn usage_history_on_this_machine() {
        use super::*;
        let path = std::env::temp_dir().join("winfer-usage-test.db");
        let _ = std::fs::remove_file(&path);
        let h = UsageHistory::open(&path).unwrap();
        let t = std::time::Instant::now();
        h.scan();
        println!("first scan {:?}", t.elapsed());
        let t = std::time::Instant::now();
        h.scan();
        println!("second scan {:?}", t.elapsed());
        let mut by_model: HashMap<String, (u64, f64, bool)> = HashMap::new();
        for b in h.buckets(0, &Prices::load()).unwrap() {
            let e = by_model.entry(format!("{}/{}", b.provider, b.model)).or_default();
            e.0 += b.input + b.output + b.cache_read + b.cache_write;
            e.1 += b.cost;
            e.2 = b.priced;
        }
        println!("{by_model:#?}");
        for d in h.by_dir(0, &Prices::load()).unwrap().iter().take(8) {
            println!("{:>9.2} $ {:>12} tok  {}", d.cost, d.tokens, d.dir);
        }
    }
}
