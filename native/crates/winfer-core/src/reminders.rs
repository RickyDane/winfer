//! Time-based reminders (the `remind` tool): when they're due, how they recur, what was missed
//! while winfer was closed, and their file. The app owns the clock and delivers what's due.

use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::usage::duration;

/// What the native app adds to winfer's MCP server instructions.
pub const INSTRUCTIONS: &str = "For \"remind me…\" or \"at 5 tell me…\" use remind; for \"tell me when X finishes or appears\" use watch (a persistent watcher winfer keeps running even after your session ends). Don't use sleep loops or wait_for_usage_reset for either. Agents and threads you start and wait for (wait) need none of these: winfer sends you their final reply when they finish.";

/// Every reminder's message starts with this; other features pick reminders out by it.
pub const PREFIX: &str = "[winfer] Reminder:";

/// Whether an event (or a batch of them, one per line) holds a fired reminder.
pub fn is_reminder_event(text: &str) -> bool {
    text.lines().any(|line| line.trim_start().starts_with(PREFIX))
}

const MINUTE: i64 = 60_000;
const DAY: i64 = 86_400_000;

/// Seconds local time is ahead of UTC at a Unix time in seconds ([`local_offset`], or a fixed
/// one in tests).
pub type Zone<'a> = &'a dyn Fn(i64) -> i64;

pub fn local_offset(secs: i64) -> i64 {
    let time = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    #[cfg(unix)]
    unsafe {
        libc::localtime_r(&time, &mut tm)
    };
    #[cfg(windows)]
    unsafe {
        libc::localtime_s(&mut tm, &time)
    };
    let days = days_from_civil(tm.tm_year as i64 + 1900, tm.tm_mon as i64 + 1, tm.tm_mday as i64);
    days * 86_400 + tm.tm_hour as i64 * 3600 + tm.tm_min as i64 * 60 + tm.tm_sec as i64 - secs
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Days since 1970-01-01 of a calendar date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// Local wall-clock time of `ms`, as if it were UTC.
fn to_local(ms: i64, zone: Zone) -> i64 {
    ms + zone(ms.div_euclid(1000)) * 1000
}

/// The Unix time of a local wall-clock time. The second step settles DST changes.
fn from_local(local: i64, zone: Zone) -> i64 {
    let guess = local - zone(local.div_euclid(1000)) * 1000;
    local - zone(guess.div_euclid(1000)) * 1000
}

/// A local date and time ("YYYY-MM-DD", "HH:MM") of a Unix time in milliseconds.
pub(crate) fn local_date_time(at: i64, zone: Zone) -> (String, String) {
    let local = to_local(at, zone);
    let (y, m, d) = civil_from_days(local.div_euclid(DAY));
    let minute = local.rem_euclid(DAY) / MINUTE;
    (format!("{y:04}-{m:02}-{d:02}"), format!("{:02}:{:02}", minute / 60, minute % 60))
}

/// A date ("YYYY-MM-DD": its midnight, and true) or an ISO 8601 date and time, local unless it
/// says its offset. Past ones too.
pub(crate) fn parse_local(text: &str, zone: Zone) -> Option<(i64, bool)> {
    let text = text.trim();
    let Some((day, time)) = text.split_once(['T', 't', ' ']) else {
        return Some((from_local(date(text)?.checked_mul(DAY)?, zone), true));
    };
    let (time, offset) = split_offset(time.trim())?;
    let local = date(day)?.checked_mul(DAY)? + clock(time)? * MINUTE;
    Some((offset.map_or_else(|| from_local(local, zone), |minutes| local - minutes * MINUTE), false))
}

/// "17:05" → minutes after midnight, with optional seconds (ignored).
fn clock(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let number = |s: &str, max: f64| s.parse::<f64>().ok().filter(|n| *n >= 0.0 && *n < max);
    let (h, m) = (number(parts[0], 24.0)?, number(parts[1], 60.0)?);
    if let Some(s) = parts.get(2) {
        number(s, 61.0)?;
    }
    Some(h as i64 * 60 + m as i64)
}

fn date(text: &str) -> Option<i64> {
    let mut parts = text.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    let days = days_from_civil(y, m, d);
    (parts.next().is_none() && civil_from_days(days) == (y, m, d)).then_some(days)
}

/// Splits a trailing `Z` or `±HH[:MM]` off a time: the offset in minutes, if it has one.
fn split_offset(time: &str) -> Option<(&str, Option<i64>)> {
    if let Some(t) = time.strip_suffix(['Z', 'z']) {
        return Some((t, Some(0)));
    }
    let Some(i) = time.find(['+', '-']) else { return Some((time, None)) };
    let (t, offset) = time.split_at(i);
    let digits = offset[1..].replace(':', "");
    if !matches!(digits.len(), 2 | 4) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i64 = digits[..2].parse().ok()?;
    let minutes: i64 = if digits.len() == 4 { digits[2..].parse().ok()? } else { 0 };
    let sign = if offset.starts_with('-') { -1 } else { 1 };
    Some((t, Some(sign * (hours * 60 + minutes))))
}

/// `at`: "HH:MM" (the next one: today, else tomorrow) or an ISO 8601 date and time, local
/// unless it says its offset.
pub fn parse_at(text: &str, now: i64, zone: Zone) -> Result<i64, String> {
    let text = text.trim();
    let bad = || format!("Can't read the time \"{text}\": use \"HH:MM\" or ISO 8601, e.g. 2026-03-01T17:00.");
    if let Some(minutes) = clock(text) {
        let today = to_local(now, zone).div_euclid(DAY);
        let on = |day: i64| from_local(day * DAY + minutes * MINUTE, zone);
        return Ok(if on(today) > now { on(today) } else { on(today + 1) });
    }
    let (day, time) = text.split_once(['T', 't', ' ']).ok_or_else(bad)?;
    let day = date(day).ok_or_else(bad)?;
    let (time, offset) = split_offset(time.trim()).ok_or_else(bad)?;
    let local = day * DAY + clock(time).ok_or_else(bad)? * MINUTE;
    let at = match offset {
        Some(minutes) => local - minutes * MINUTE,
        None => from_local(local, zone),
    };
    if at <= now {
        return Err(format!("\"{text}\" is in the past (now: {}).", words(now, now, zone)));
    }
    Ok(at)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Repeat {
    Every { minutes: f64 },
    /// Each day at this local time (minutes after midnight), whatever DST does.
    Daily { at: i64 },
}

impl Repeat {
    /// The first occurrence after `now` in the series that had one at `due`.
    pub fn next_after(&self, due: i64, now: i64, zone: Zone) -> i64 {
        match self {
            Repeat::Every { minutes } => {
                let step = ((minutes * MINUTE as f64) as i64).max(MINUTE);
                due + ((now - due).max(0) / step + 1) * step
            }
            Repeat::Daily { at } => {
                let mut day = to_local(now.max(due), zone).div_euclid(DAY);
                loop {
                    let next = from_local(day * DAY + at * MINUTE, zone);
                    if next > now && next > due {
                        return next;
                    }
                    day += 1;
                }
            }
        }
    }

    pub fn words(&self) -> String {
        match self {
            Repeat::Every { minutes } => format!("every {}", duration(minutes * MINUTE as f64)),
            Repeat::Daily { at } => format!("daily at {:02}:{:02}", at / 60, at % 60),
        }
    }
}

/// "today at 17:00 (in 2h 5m)".
pub fn words(at: i64, now: i64, zone: Zone) -> String {
    let local = to_local(at, zone);
    let (day, today) = (local.div_euclid(DAY), to_local(now, zone).div_euclid(DAY));
    let minute = local.rem_euclid(DAY) / MINUTE;
    let date = match day - today {
        0 => "today".to_string(),
        1 => "tomorrow".to_string(),
        -1 => "yesterday".to_string(),
        _ => {
            let (y, m, d) = civil_from_days(day);
            format!("{y:04}-{m:02}-{d:02}")
        }
    };
    let ahead = match at - now {
        left if left >= MINUTE => format!(" (in {})", duration(left as f64)),
        left if left > 0 => " (in under a minute)".to_string(),
        _ => String::new(),
    };
    format!("{date} at {:02}:{:02}{ahead}", minute / 60, minute % 60)
}

/// What `remind set` asks for.
#[derive(Debug, PartialEq)]
pub struct Request {
    pub message: String,
    pub due: i64,
    pub repeat: Option<Repeat>,
}

impl Request {
    pub fn from_args(a: &Value, now: i64, zone: Zone) -> Result<Self, String> {
        // One line, so the whole reminder keeps its prefix wherever it's shown or queued.
        let message = a["message"].as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        if message.is_empty() {
            return Err("message is empty".into());
        }
        let positive = |key: &str, min: f64| match &a[key] {
            Value::Null => Ok(None),
            v => v.as_f64().filter(|n| n.is_finite() && *n >= min && *n <= 5_256_000.0).map(Some).ok_or(format!("{key} must be a number of at least {min}")),
        };
        let every = positive("every_minutes", 1.0)?;
        let at = a["at"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let due = match (at, positive("in_minutes", 0.01)?) {
            (Some(_), Some(_)) => return Err("give at or in_minutes, not both".into()),
            (Some(at), None) => parse_at(at, now, zone)?,
            (None, Some(minutes)) => now + (minutes * MINUTE as f64) as i64,
            (None, None) => now + (every.ok_or("give at or in_minutes")? * MINUTE as f64) as i64,
        };
        let repeat = match (a["daily"] == true, every) {
            (true, Some(_)) => return Err("give daily or every_minutes, not both".into()),
            (true, None) => Some(Repeat::Daily { at: to_local(due, zone).rem_euclid(DAY) / MINUTE }),
            (false, every) => every.map(|minutes| Repeat::Every { minutes }),
        };
        Ok(Request { message, due, repeat })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    pub id: String,
    /// A pane id, a Home orchestrator's or "voice".
    pub owner: String,
    pub message: String,
    pub due: i64,
    #[serde(default)]
    pub repeat: Option<Repeat>,
    pub created_at: i64,
}

/// A message still to be handed to its owner: a fired reminder, or a watcher's report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub owner: String,
    pub text: String,
    /// Wait for the owner's agent to finish its turn (watcher reports), not only its questions.
    #[serde(default)]
    pub wait_idle: bool,
    /// Not before this (an agent that's still starting); not kept.
    #[serde(skip)]
    pub not_before: i64,
}

/// The reminders and the undelivered messages, as kept on disk.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Book {
    #[serde(default)]
    pub next: u64,
    #[serde(default)]
    pub reminders: Vec<Reminder>,
    #[serde(default)]
    pub pending: Vec<Delivery>,
}

impl Book {
    pub fn add(&mut self, owner: &str, request: Request, now: i64) -> Reminder {
        self.next += 1;
        let r = Reminder { id: format!("r{}", self.next), owner: owner.into(), message: request.message, due: request.due, repeat: request.repeat, created_at: now };
        self.reminders.push(r.clone());
        r
    }

    pub fn cancel(&mut self, id: &str) -> Option<Reminder> {
        let i = self.reminders.iter().position(|r| r.id == id)?;
        Some(self.reminders.remove(i))
    }

    /// Takes what's due into `pending` (and returns it): one-offs leave, recurring ones move to
    /// their next time after `now`, so a long gap fires them once. `missed`: this is winfer
    /// starting, so what's due came due while it was closed.
    pub fn take_due(&mut self, now: i64, missed: bool, zone: Zone) -> Vec<Delivery> {
        let mut fired = Vec::new();
        self.reminders.retain_mut(|r| {
            if r.due > now {
                return true;
            }
            let late = if missed { format!(" (missed while winfer was closed, was due {})", words(r.due, now, zone)) } else { String::new() };
            fired.push(Delivery { owner: r.owner.clone(), text: format!("{PREFIX} {}{late}", r.message), wait_idle: false, not_before: 0 });
            match &r.repeat {
                Some(repeat) => {
                    r.due = repeat.next_after(r.due, now, zone);
                    true
                }
                None => false,
            }
        });
        self.pending.extend(fired.iter().cloned());
        fired
    }
}

/// A saved file's contents; the default when there's none. An unreadable one is set aside rather
/// than overwritten.
pub fn read_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(bytes) = std::fs::read(path) else { return T::default() };
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        eprintln!("winfer: couldn't read {}: {e}", path.display());
        let _ = std::fs::rename(path, path.with_extension("json.bad"));
        T::default()
    })
}

/// Replaces the file in one step, so a crash never leaves half of it.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut file, &serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// UTC+1.
    fn zone(_: i64) -> i64 {
        3600
    }

    /// A local (UTC+1) time on 2026-03-10 + `day`.
    fn local(day: i64, h: i64, m: i64) -> i64 {
        (days_from_civil(2026, 3, 10) + day) * DAY + (h * 60 + m) * MINUTE - 3_600_000
    }

    #[test]
    fn at_clock_times_are_today_or_tomorrow() {
        let now = local(0, 12, 0);
        assert_eq!(parse_at("17:05", now, &zone), Ok(local(0, 17, 5)));
        assert_eq!(parse_at("9:00", now, &zone), Ok(local(1, 9, 0)));
        assert_eq!(parse_at("12:00", now, &zone), Ok(local(1, 12, 0)));
        for bad in ["25:00", "12", "soon", "2026-02-30T10:00", "2026-03-11", "2026-03-11T10:00+x"] {
            assert!(parse_at(bad, now, &zone).is_err(), "{bad}");
        }
    }

    #[test]
    fn at_iso_times_are_local_unless_they_say() {
        let now = local(0, 12, 0);
        assert_eq!(parse_at("2026-03-11T08:30", now, &zone), Ok(local(1, 8, 30)));
        assert_eq!(parse_at("2026-03-11 08:30:15", now, &zone), Ok(local(1, 8, 30)));
        assert_eq!(parse_at("2026-03-11T07:30Z", now, &zone), Ok(local(1, 8, 30)));
        assert_eq!(parse_at("2026-03-11T09:30:00+02:00", now, &zone), Ok(local(1, 8, 30)));
        assert!(parse_at("2026-03-09T08:30", now, &zone).unwrap_err().contains("past"));
    }

    #[test]
    fn local_offset_round_trips() {
        let now = now_ms() / MINUTE * MINUTE;
        assert_eq!(from_local(to_local(now, &local_offset), &local_offset), now);
    }

    #[test]
    fn requests_need_a_time_and_a_message() {
        let now = local(0, 12, 0);
        let ask = |a: Value| Request::from_args(&a, now, &zone);
        assert_eq!(ask(json!({ "message": " stand\nup ", "in_minutes": 5 })).unwrap(), Request { message: "stand up".into(), due: now + 5 * MINUTE, repeat: None });
        assert_eq!(ask(json!({ "message": "x", "every_minutes": 30 })).unwrap().due, now + 30 * MINUTE);
        assert_eq!(ask(json!({ "message": "x", "at": "17:00", "daily": true })).unwrap().repeat, Some(Repeat::Daily { at: 17 * 60 }));
        for bad in [json!({ "in_minutes": 1 }), json!({ "message": "x" }), json!({ "message": "x", "in_minutes": -1 }), json!({ "message": "x", "in_minutes": 1, "at": "17:00" }), json!({ "message": "x", "every_minutes": 0.5 }), json!({ "message": "x", "daily": true, "every_minutes": 5 })] {
            assert!(ask(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn recurrences_jump_to_the_next_future_time() {
        let due = local(0, 9, 0);
        let every = Repeat::Every { minutes: 10.0 };
        assert_eq!(every.next_after(due, due, &zone), due + 10 * MINUTE);
        assert_eq!(every.next_after(due, due + 35 * MINUTE, &zone), due + 40 * MINUTE);
        let daily = Repeat::Daily { at: 9 * 60 };
        assert_eq!(daily.next_after(due, due, &zone), local(1, 9, 0));
        assert_eq!(daily.next_after(due, local(3, 8, 0), &zone), local(3, 9, 0));
        assert_eq!(daily.next_after(due, local(3, 10, 0), &zone), local(4, 9, 0));
    }

    #[test]
    fn due_reminders_fire_and_missed_ones_say_so() {
        let now = local(0, 12, 0);
        let mut book = Book::default();
        let add = |book: &mut Book, message: &str, due, repeat| book.add("p-1", Request { message: message.into(), due, repeat }, now);
        add(&mut book, "once", now - MINUTE, None);
        add(&mut book, "hourly", now - 150 * MINUTE, Some(Repeat::Every { minutes: 60.0 }));
        add(&mut book, "later", now + MINUTE, None);

        let fired = book.take_due(now, true, &zone);
        assert_eq!(fired.len(), 2);
        assert_eq!(fired[0].text, "[winfer] Reminder: once (missed while winfer was closed, was due today at 11:59)");
        assert!(fired.iter().all(|d| is_reminder_event(&d.text)));
        assert_eq!(book.reminders.iter().map(|r| (r.id.as_str(), r.due)).collect::<Vec<_>>(), [("r2", now + 30 * MINUTE), ("r3", now + MINUTE)]);
        assert_eq!(book.pending, fired);

        let fired = book.take_due(now + MINUTE, false, &zone);
        assert_eq!(fired[0].text, "[winfer] Reminder: later");
        assert!(book.take_due(now + MINUTE, false, &zone).is_empty());
    }

    #[test]
    fn reminder_events_are_found_in_batches() {
        assert!(is_reminder_event("[winfer] Task 3 finished.\n[winfer] Reminder: tea"));
        assert!(!is_reminder_event("[winfer] Task 3 finished: Reminder: tea"));
    }

    #[test]
    fn the_book_survives_a_round_trip_through_its_file() {
        let dir = std::env::temp_dir().join(format!("winfer-reminders-{}", std::process::id()));
        let path = dir.join("reminders.json");
        let mut book = Book::default();
        book.add("p-1", Request { message: "tea".into(), due: 5, repeat: Some(Repeat::Daily { at: 60 }) }, 1);
        book.add("voice", Request { message: "call".into(), due: 9, repeat: None }, 1);
        book.pending.push(Delivery { owner: "p-1".into(), text: "[winfer] Reminder: x".into(), wait_idle: true, not_before: 0 });
        write_json(&path, &book).unwrap();
        assert_eq!(read_json::<Book>(&path), book);
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(read_json::<Book>(&path), Book::default());
        assert!(path.with_extension("json.bad").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
