//! An Antigravity `/swarm` as winfer code shows it: the board's posts read into who wrote to whom
//! with what tag, and from them when each member worked, whom it waits on and what needs the user.
//!
//! The board (`board.jsonl`) only records posts, so work is inferred the way a swarm runs: a member
//! wakes when a post names it (its brief first), works, and posts; posts in a row without a wake in
//! between are one stretch of work. The live state of each worker comes from its task.

use serde::Deserialize;

use super::state::CodeTask;

/// One line of `board.jsonl` as the harness sends it with the board's task log.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct BoardPost {
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub agent: String,
    /// `brief` for the coordinator's assignment, else empty.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub text: String,
    /// Local `HH:MM:SS`, as the board stamps it.
    #[serde(default)]
    pub time: String,
    /// The same moment in Unix ms.
    #[serde(default)]
    pub at: Option<i64>,
}

/// A board post, read.
#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    pub seq: u64,
    pub agent: String,
    pub brief: bool,
    /// Unix ms (a post without a stamp takes the one before it).
    pub at: u64,
    /// `HH:MM`, as the board stamped it.
    pub clock: String,
    /// Whom it is addressed to: the `@names` it opens with.
    pub to: Vec<String>,
    /// The `[tag]` after them (`done`, `ready-for-verify`…).
    pub tag: Option<String>,
    /// The rest of the text.
    pub body: String,
}

impl Post {
    /// Reads the harness's posts, in board order.
    pub fn read(raw: Vec<BoardPost>) -> Vec<Post> {
        let mut out: Vec<Post> = Vec::with_capacity(raw.len());
        for (i, p) in raw.into_iter().enumerate() {
            let at = p.at.filter(|ms| *ms > 0).map(|ms| ms as u64).or_else(|| out.last().map(|q| q.at)).unwrap_or(0);
            let (to, tag, body) = split(&p.text);
            let clock = p.time.split(':').take(2).collect::<Vec<_>>().join(":");
            out.push(Post { seq: p.seq.unwrap_or(i as u64 + 1), agent: p.agent, brief: p.kind == "brief", at, clock, to, tag, body });
        }
        out.sort_by_key(|p| p.seq);
        out
    }

    pub fn names(&self, who: &str) -> bool {
        self.to.iter().any(|t| t == who)
    }

    pub fn is_done(&self) -> bool {
        self.tag.as_deref() == Some("done")
    }

    /// A tagged post to someone (`@verifier [ready-for-verify] …`): work changing hands.
    pub fn is_handoff(&self) -> bool {
        self.tag.is_some() && !self.to.is_empty() && !self.brief
    }

    /// Its tag in words (`ready for verify`).
    pub fn tag_words(&self) -> Option<String> {
        self.tag.as_ref().map(|t| t.replace(['-', '_'], " "))
    }
}

/// Splits a post into the `@names` it opens with, the `[tag]` after them, and the rest.
pub fn split(text: &str) -> (Vec<String>, Option<String>, String) {
    let mut rest = text.trim_start();
    let mut to = Vec::new();
    while let Some(after) = rest.strip_prefix('@') {
        let end = after.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).unwrap_or(after.len());
        if end == 0 {
            break;
        }
        to.push(after[..end].to_string());
        rest = after[end..].trim_start();
    }
    let mut tag = None;
    if let Some(after) = rest.strip_prefix('[') {
        if let Some(end) = after.find(']').filter(|e| *e > 0 && after[..*e].chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')) {
            tag = Some(after[..end].to_ascii_lowercase());
            rest = after[end + 1..].trim_start();
        }
    }
    (to, tag, rest.trim_end().to_string())
}

/// Where a member stands now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    /// Parked until a post names it.
    Waiting,
    /// The swarm's stall monitor, between checks.
    Watching,
    Done,
    Stopped,
    Failed,
    /// The coordinator between turns.
    Idle,
}

pub struct Member<'a> {
    pub name: String,
    pub task: Option<&'a CodeTask>,
    pub state: State,
    pub monitor: bool,
    /// Stretches of work (Unix ms), oldest first; the live one ends at the swarm's end.
    pub spans: Vec<(u64, u64)>,
    pub done_at: Option<u64>,
    /// Whom a waiting member waits on (the open question or handoff it last posted).
    pub waits_on: Vec<String>,
    /// When it last posted.
    pub last_post: Option<u64>,
}

impl Member<'_> {
    /// The step it is on (or the last it took).
    pub fn step(&self) -> Option<&str> {
        self.task.and_then(|t| t.recent_lines.last()).map(String::as_str)
    }

    /// What it was asked to do (its plan task or brief).
    pub fn job(&self) -> Option<&str> {
        self.task.and_then(|t| t.ev.description.as_deref()).filter(|d| !d.is_empty())
    }
}

pub struct Swarm<'a> {
    pub board: &'a CodeTask,
    pub title: String,
    pub goal: Option<String>,
    pub start: u64,
    /// Now while it runs, else when it ended.
    pub end: u64,
    pub active: bool,
    /// The coordinator first, then the workers in the order they were briefed (or started).
    pub members: Vec<Member<'a>>,
    pub posts: &'a [Post],
}

/// A member the monitor nudged that has not answered.
pub struct Stall {
    pub who: String,
    /// Its last post (or its start), for "quiet for N minutes".
    pub quiet_since: u64,
}

pub const COORDINATOR: &str = "coordinator";
/// How long a nudged member may stay silent before the swarm counts as stalled.
const STALL_MS: u64 = 120_000;
/// How long a stall monitor's check before a post is drawn.
const MONITOR_CHECK_MS: u64 = 30_000;

impl<'a> Swarm<'a> {
    /// The swarm from its board task, the session's tasks and the board's posts. `busy`: the
    /// coordinator (the main conversation) is in a turn.
    pub fn build(board: &'a CodeTask, tasks: &'a [CodeTask], posts: &'a [Post], busy: bool, now: u64) -> Swarm<'a> {
        let active = board.active();
        // Members in the order they were briefed (or first posted).
        let mut order: Vec<String> = Vec::new();
        for p in posts {
            for n in p.brief.then_some(&p.to).into_iter().flatten().chain(std::iter::once(&p.agent)) {
                if n != COORDINATOR && !order.contains(n) {
                    order.push(n.clone());
                }
            }
        }
        let rank = |t: &CodeTask| order.iter().position(|n| Some(n.as_str()) == t.ev.agent.as_deref());
        let mut picked: Vec<&CodeTask> = Vec::new();
        for t in tasks.iter().filter(|t| !t.is_swarm_board() && t.ev.agent.as_deref().is_some_and(|a| a != COORDINATOR) && (rank(t).is_some() || t.started_at + 5_000 >= board.started_at)) {
            // One member per name: the latest task under it.
            match picked.iter_mut().find(|p| p.ev.agent == t.ev.agent) {
                Some(p) if p.started_at <= t.started_at => *p = t,
                Some(_) => {}
                None => picked.push(t),
            }
        }
        picked.sort_by_key(|t| (rank(t).unwrap_or(usize::MAX), t.started_at));
        let start = posts.iter().map(|p| p.at).filter(|at| *at > 0).min().unwrap_or(board.started_at);
        let end = match posts.iter().map(|p| p.at).max() {
            _ if active => now.max(start),
            Some(last) => last.max(start),
            None => board.ended_at.unwrap_or(now).max(start),
        };
        let monitors: Vec<&str> = picked
            .iter()
            .filter_map(|t| t.ev.agent.as_deref())
            .filter(|n| *n == "monitor" || brief_of(posts, n).is_some_and(|b| b.body.to_ascii_lowercase().contains("stall monitor")))
            .collect();
        let mut members: Vec<Member> = Vec::with_capacity(picked.len() + 1);
        let coord_state = if active && busy { State::Working } else if active { State::Idle } else { State::Done };
        members.push(member(COORDINATOR, None, coord_state, posts, &monitors, start, end));
        for task in picked {
            let name = task.ev.agent.as_deref().unwrap_or_default();
            let monitor = monitors.contains(&name);
            let state = match task.ev.status.as_deref() {
                None | Some("running") => State::Working,
                Some("waiting") if monitor => State::Watching,
                Some("waiting") => State::Waiting,
                Some("failed" | "error") => State::Failed,
                Some("stopped" | "killed") => State::Stopped,
                _ => State::Done,
            };
            let mut m = member(name, Some(task), state, posts, &monitors, start, end);
            m.monitor = monitor;
            members.push(m);
        }
        // Whom each waiting member waits on: the live members its last post (or its brief's
        // "wait" line) names; the coordinator only when it was asked a question.
        let live: Vec<(String, State)> = members.iter().map(|m| (m.name.clone(), m.state)).collect();
        for m in members.iter_mut().filter(|m| m.state == State::Waiting) {
            let named: Vec<String> = match posts.iter().rev().find(|p| p.agent == m.name && !p.brief) {
                Some(p) if !p.is_done() => p.to.iter().filter(|n| **n != COORDINATOR || p.body.contains('?')).cloned().collect(),
                Some(_) => Vec::new(),
                None => brief_of(posts, &m.name).map(|b| wait_names(&b.body)).unwrap_or_default(),
            };
            m.waits_on = named
                .into_iter()
                .filter(|n| *n != m.name && live.iter().any(|(l, s)| l == n && matches!(s, State::Working | State::Waiting | State::Idle)))
                .collect();
        }
        let title = board.ev.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| "Swarm".into());
        Swarm { board, title, goal: board.ev.description.clone().filter(|g| !g.is_empty()), start, end, active, members, posts }
    }

    pub fn workers(&self) -> impl Iterator<Item = &Member<'a>> {
        self.members.iter().filter(|m| m.name != COORDINATOR)
    }

    /// The workers that deliver something (the stall monitor doesn't).
    pub fn deliverers(&self) -> impl Iterator<Item = &Member<'a>> {
        self.workers().filter(|m| !m.monitor)
    }

    pub fn member(&self, name: &str) -> Option<&Member<'a>> {
        self.members.iter().find(|m| m.name == name)
    }

    pub fn done(&self) -> usize {
        self.deliverers().filter(|m| m.state == State::Done).count()
    }

    pub fn total(&self) -> usize {
        self.deliverers().count()
    }

    /// The newest post that isn't a brief.
    pub fn latest(&self) -> Option<&Post> {
        self.posts.iter().rev().find(|p| !p.brief)
    }

    /// A member the monitor nudged that hasn't posted since, after `STALL_MS`.
    pub fn stall(&self, now: u64) -> Option<Stall> {
        if !self.active {
            return None;
        }
        let monitors: Vec<&str> = self.workers().filter(|m| m.monitor).map(|m| m.name.as_str()).collect();
        let nudge = self.posts.iter().rev().find(|p| monitors.contains(&p.agent.as_str()) && !p.to.is_empty())?;
        let who = nudge.to.iter().find(|n| self.member(n).is_some_and(|m| !matches!(m.state, State::Done | State::Stopped | State::Failed)))?;
        let answered = self.posts.iter().any(|p| p.seq > nudge.seq && p.agent == *who);
        (!answered && now.saturating_sub(nudge.at) >= STALL_MS).then(|| Stall {
            who: who.clone(),
            quiet_since: self.member(who).and_then(|m| m.last_post).unwrap_or(self.start),
        })
    }

    /// A worker that failed while the swarm runs.
    pub fn failed(&self) -> Option<&Member<'a>> {
        self.workers().find(|m| m.state == State::Failed)
    }

    /// Posts by `name` or addressed to it.
    pub fn about(&self, name: &str) -> impl Iterator<Item = &Post> {
        self.posts.iter().filter(move |p| !p.brief && (p.agent == name || p.names(name)))
    }

    /// The replies a post got from the people it addressed (what came of a handoff).
    pub fn replies(&self, post: &Post) -> Vec<&Post> {
        self.posts.iter().filter(|r| r.seq > post.seq && !r.brief && post.names(&r.agent) && r.names(&post.agent)).take(2).collect()
    }
}

/// The brief the coordinator gave `name`.
pub fn brief_of<'p>(posts: &'p [Post], name: &str) -> Option<&'p Post> {
    posts.iter().find(|p| p.brief && p.to.first().is_some_and(|t| t == name))
}

/// The `@names` in the sentences of a brief that say to wait for someone.
fn wait_names(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for sentence in body.split(['.', '\n']) {
        if !sentence.to_ascii_lowercase().contains("wait") {
            continue;
        }
        for word in sentence.split_whitespace() {
            if let Some(n) = word.strip_prefix('@') {
                let n: String = n.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-').collect();
                if !n.is_empty() && !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }
    out
}

/// When `name` worked: from the post that woke it (the latest since its own last post; a
/// monitor's nudge counts only when nothing else woke it and it hadn't posted) to its next post,
/// and since then while it works now. A stall monitor sleeps between checks: its stretches are the
/// moments before its posts.
fn member<'a>(name: &str, task: Option<&'a CodeTask>, state: State, posts: &[Post], monitors: &[&str], start: u64, end: u64) -> Member<'a> {
    let watches = monitors.contains(&name);
    let mut spans: Vec<(u64, u64)> = Vec::new();
    let mut woke: Option<u64> = None;
    let mut nudged: Option<u64> = None;
    let mut last_own: Option<u64> = None;
    let mut done_at = None;
    for p in posts {
        if p.agent == name {
            let from = woke.or(last_own).or(nudged).unwrap_or(p.at).min(p.at);
            spans.push((if watches { from.max(p.at.saturating_sub(MONITOR_CHECK_MS)) } else { from }, p.at));
            (woke, nudged, last_own) = (None, None, Some(p.at));
            if p.is_done() {
                done_at = Some(p.at);
            }
        } else if p.names(name) {
            if monitors.contains(&p.agent.as_str()) {
                nudged.get_or_insert(p.at);
            } else {
                woke = Some(p.at);
            }
        }
    }
    if state == State::Working {
        let from = woke.or(last_own).or(nudged).or(task.map(|t| t.started_at)).unwrap_or(start).clamp(start, end);
        spans.push((from, end));
    }
    // Stretches that touch are one; a post with nothing before it is a moment, not a stretch.
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged.retain(|(a, b)| b > a);
    let done_at = if state == State::Done { done_at.or(task.and_then(|t| t.ended_at)) } else { None };
    Member { name: name.to_string(), task, state, monitor: false, spans: merged, done_at, waits_on: Vec::new(), last_post: last_own }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::protocol::TaskEv;

    const MIN: u64 = 60_000;
    const T0: u64 = 1_800_000_000_000;

    fn post(seq: u64, agent: &str, min: f64, kind: &str, text: &str) -> BoardPost {
        BoardPost { seq: Some(seq), agent: agent.into(), kind: kind.into(), text: text.into(), time: "12:30:00".into(), at: Some((T0 + (min * MIN as f64) as u64) as i64), ..Default::default() }
    }

    fn task(id: &str, name: &str, status: &str) -> CodeTask {
        CodeTask { ev: TaskEv { id: id.into(), agent: Some(name.into()), title: Some(name.into()), status: Some(status.into()), ..Default::default() }, started_at: T0, ..Default::default() }
    }

    fn board(status: &str) -> CodeTask {
        CodeTask { ev: TaskEv { id: "swarm-board:s".into(), agent: Some("swarm-board".into()), title: Some("Web OS".into()), description: Some("Build it, then verify.".into()), status: Some(status.into()), ..Default::default() }, started_at: T0, ..Default::default() }
    }

    fn sample() -> Vec<Post> {
        Post::read(vec![
            post(1, "coordinator", 0.0, "brief", "@shell You own the scaffold."),
            post(2, "coordinator", 0.1, "brief", "@apps You own the apps. WAIT FIRST for `[scaffold-ready]` from @shell."),
            post(3, "coordinator", 0.2, "brief", "@verifier You are QA. Report to @shell."),
            post(4, "coordinator", 0.3, "brief", "@monitor You are this swarm's stall monitor."),
            post(5, "shell", 2.0, "", "@apps [scaffold-ready] Scaffold is ready."),
            post(6, "shell", 4.0, "", "Wiring the registry."),
            post(7, "apps", 6.0, "", "@verifier [ready-for-verify] Apps are in."),
            post(8, "verifier", 7.0, "", "@apps Is the terminal meant to scroll?"),
        ])
    }

    #[test]
    fn posts_split_into_recipients_tag_and_body() {
        assert_eq!(split("@apps @games [scaffold-ready] Ready."), (vec!["apps".into(), "games".into()], Some("scaffold-ready".into()), "Ready.".into()));
        assert_eq!(split("[done] Built and verified."), (vec![], Some("done".into()), "Built and verified.".into()));
        assert_eq!(split("Plain note about @shell's work"), (vec![], None, "Plain note about @shell's work".into()));
        assert_eq!(split("@shell [see notes below] text").1, None, "a bracket with spaces is prose, not a tag");
        let p = &sample()[6];
        assert!(p.is_handoff() && p.names("verifier") && p.tag_words().as_deref() == Some("ready for verify"));
    }

    #[test]
    fn work_is_read_from_wakes_and_posts() {
        let posts = sample();
        let tasks = vec![board("running"), task("w1", "shell", "waiting"), task("w2", "apps", "running"), task("w3", "verifier", "waiting"), task("w4", "monitor", "waiting")];
        let now = T0 + 9 * MIN;
        let s = Swarm::build(&tasks[0], &tasks, &posts, false, now);
        let names: Vec<&str> = s.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["coordinator", "shell", "apps", "verifier", "monitor"]);
        // shell: woken by its brief; two posts in a row are one stretch.
        assert_eq!(s.member("shell").unwrap().spans, vec![(T0, T0 + 4 * MIN)]);
        // apps waited for scaffold-ready, worked until its handoff, and works again since the
        // question to it.
        let apps = s.member("apps").unwrap();
        assert_eq!(apps.state, State::Working);
        assert_eq!(apps.spans, vec![(T0 + 2 * MIN, T0 + 6 * MIN), (T0 + 7 * MIN, now)]);
        assert_eq!(s.member("verifier").unwrap().spans, vec![(T0 + 6 * MIN, T0 + 7 * MIN)]);
        assert!(s.member("monitor").unwrap().spans.is_empty());
        assert_eq!(s.member("monitor").unwrap().state, State::Watching);
        assert!(s.member("monitor").unwrap().monitor);
        // verifier asked apps a question and waits on it; the coordinator is idle.
        assert_eq!(s.member("verifier").unwrap().waits_on, vec!["apps".to_string()]);
        assert_eq!(s.member("coordinator").unwrap().state, State::Idle);
        assert_eq!((s.done(), s.total()), (0, 3));
        assert_eq!(s.goal.as_deref(), Some("Build it, then verify."));
        assert_eq!(s.end, now);
    }

    #[test]
    fn a_brief_that_says_wait_names_whom() {
        let posts = Post::read(vec![post(1, "coordinator", 0.0, "brief", "@apps You own the apps. Leave the shell to @shell. WAIT FIRST for `[scaffold-ready]` from @shell.")]);
        let tasks = vec![board("running"), task("w1", "shell", "running"), task("w2", "apps", "waiting")];
        let s = Swarm::build(&tasks[0], &tasks, &posts, true, T0 + MIN);
        assert_eq!(s.member("apps").unwrap().waits_on, vec!["shell".to_string()]);
        assert_eq!(s.member("coordinator").unwrap().state, State::Working);
    }

    #[test]
    fn a_nudge_without_an_answer_is_a_stall_and_done_is_counted() {
        let mut raw = vec![
            post(1, "coordinator", 0.0, "brief", "@shell You own it."),
            post(2, "coordinator", 0.0, "brief", "@monitor You are this swarm's stall monitor."),
            post(3, "shell", 1.0, "", "Working on it."),
            post(4, "monitor", 5.0, "", "@shell No post from you in 4m. Still on it?"),
        ];
        let tasks = vec![board("running"), task("w1", "shell", "running"), task("w2", "monitor", "waiting")];
        let posts = Post::read(raw.clone());
        let s = Swarm::build(&tasks[0], &tasks, &posts, false, T0 + 6 * MIN);
        assert!(s.stall(T0 + 6 * MIN).is_none(), "only a minute since the nudge");
        let stall = s.stall(T0 + 8 * MIN).expect("stalled");
        assert_eq!((stall.who.as_str(), stall.quiet_since), ("shell", T0 + MIN));
        // The monitor slept between checks: one short stretch before its nudge.
        assert_eq!(s.member("monitor").unwrap().spans, vec![(T0 + 5 * MIN - 30_000, T0 + 5 * MIN)]);
        raw.push(post(5, "shell", 7.5, "", "@monitor [done] Still here, and done."));
        let posts = Post::read(raw);
        let tasks = vec![board("completed"), task("w1", "shell", "completed"), task("w2", "monitor", "completed")];
        let s = Swarm::build(&tasks[0], &tasks, &posts, false, T0 + 9 * MIN);
        assert!(s.stall(T0 + 9 * MIN).is_none());
        assert_eq!((s.done(), s.total()), (1, 1));
        assert_eq!(s.member("shell").unwrap().done_at, Some(T0 + 7 * MIN + MIN / 2));
        assert_eq!(s.end, T0 + 7 * MIN + MIN / 2, "a finished swarm ends with its last post");
    }

    #[test]
    fn a_reply_after_done_keeps_the_done() {
        let posts = Post::read(vec![
            post(1, "coordinator", 0.0, "brief", "@apps You own the apps."),
            post(2, "apps", 3.0, "", "@shell [done] 5 apps ready."),
            post(3, "shell", 4.0, "", "@apps One TS error in Terminal.tsx."),
            post(4, "apps", 4.5, "", "@shell Fixed."),
        ]);
        let tasks = vec![board("running"), task("w1", "apps", "completed"), task("w2", "shell", "running")];
        let s = Swarm::build(&tasks[0], &tasks, &posts, false, T0 + 5 * MIN);
        let apps = s.member("apps").unwrap();
        assert_eq!((apps.state, apps.done_at), (State::Done, Some(T0 + 3 * MIN)));
        assert_eq!(apps.spans, vec![(T0, T0 + 3 * MIN), (T0 + 4 * MIN, T0 + 4 * MIN + MIN / 2)]);
        assert_eq!(s.replies(&posts[1]).iter().map(|p| p.seq).collect::<Vec<_>>(), vec![3]);
    }
}
