// winfer bench: runs bench/run.py (shipped in this plugin) on the harnesses, models and tasks
// picked on the page, in the background, and shows live progress, charts and results.

const STORE_KEY = "winfer.harness-bench";
const POLL_MS = 1500;
const USAGE_MS = 60_000; // how often a run reads the plan limits
const CHECKS = ["oracle", "noop"]; // self-tests of the checks, not harnesses

const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const isWindows = () => /win/i.test(navigator.platform);
/** Quotes one argument for the shell vault.exec uses: cmd.exe on Windows (where the program
 * splits its own command line: `"` can't appear in paths, and a trailing `\` is doubled so it
 * doesn't escape the closing quote), sh elsewhere. */
export const quoteArg = (s, windows = isWindows()) =>
  windows ? `"${String(s).replace(/"/g, "").replace(/(\\+)$/, "$1$1")}"` : `'${String(s).replace(/'/g, `'\\''`)}'`;
const tokens = (n) => (n >= 1e6 ? `${(n / 1e6).toFixed(2)}M` : n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(Math.round(n || 0)));
/** Seconds → "42s", "3m 05s", "2h 14m". */
export function secs(s) {
  const n = Math.round(s);
  const pad = (v) => String(Math.floor(v)).padStart(2, "0");
  return n >= 3600 ? `${Math.floor(n / 3600)}h ${pad((n % 3600) / 60)}m` : n >= 60 ? `${Math.floor(n / 60)}m ${pad(n % 60)}s` : `${n}s`;
}
/** Unix ms → "14:05", with the date ("17 Oct, 14:05") when it isn't today. */
export function clock(ms, now = Date.now()) {
  const d = new Date(ms);
  const pad = (n) => String(n).padStart(2, "0");
  const time = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  return d.toDateString() === new Date(now).toDateString() ? time : `${d.toLocaleDateString("en-GB", { day: "numeric", month: "short" })}, ${time}`;
}
const median = (xs) => {
  if (!xs.length) return 0;
  const a = [...xs].sort((x, y) => x - y);
  const m = a.length >> 1;
  return a.length % 2 ? a[m] : (a[m - 1] + a[m]) / 2;
};

function loadPrefs() {
  try {
    return JSON.parse(localStorage.getItem(STORE_KEY)) ?? {};
  } catch {
    return {};
  }
}

function savePrefs(prefs) {
  try {
    localStorage.setItem(STORE_KEY, JSON.stringify(prefs));
  } catch {}
}

/** Fill missing costs in saved runs without rewriting their logs or replacing reported costs. */
export function withEstimatedCost(r, prices = {}) {
  if (r.cost != null) return r;
  const model = r.model ?? "";
  const price = prices[model] ?? prices[model.split("/").pop()];
  if (!price || !(r.input > 0 || r.output > 0)) return r;
  const cached = Math.min(r.input || 0, Math.max(0, r.cached || 0));
  const cost = (((r.input || 0) - cached) * price.input + cached * price.cached + (r.output || 0) * price.output) / 1e6;
  return { ...r, cost, cost_estimated: true };
}

function costNote(estimated, partial) {
  const note = estimated
    ? "Includes costs estimated from standard API list prices (short context). Excludes tool fees, cache-write premiums and long-context, speed or regional surcharges. These estimates are not subscription charges."
    : "Cost reported by the harness.";
  return note + (partial ? " Some runs have no known cost; only available costs are summed." : "");
}

/** What a run ran on: the model, plus the reasoning effort when one was picked ("sonnet · high"). */
export const variantOf = (r) => [r.model ?? "", r.effort ?? ""].filter(Boolean).join(" · ");

/** Whether a run's first request found (most of) its system prompt and tools in the provider's
    cache: true if it didn't, null when the harness doesn't report single requests. */
export const coldStart = (r) => (r.first_input > 0 && r.first_cached != null ? r.first_cached < r.first_input / 2 : null);

/**
 * Per run, the new input it would have had with a warm start. Whether a new session hits the
 * provider's cache is luck of its routing, not the harness's doing, so a cold run is given the
 * start that warm runs of the same contender found cached, or else (all were cold) those of the
 * harness's other models on that provider. With no warm run to go by, it stays as it is.
 */
export function steadyInputs(results) {
  const warm = new Map();
  for (const r of results) {
    if (r.error || coldStart(r) !== false) continue;
    for (const key of [`${r.harness}|${variantOf(r)}`, `lane:${laneOf(r)}`]) warm.set(key, [...(warm.get(key) ?? []), r.first_cached]);
  }
  return new Map(
    results.map((r) => {
      const found = coldStart(r) ? (warm.get(`${r.harness}|${variantOf(r)}`) ?? warm.get(`lane:${laneOf(r)}`)) : null;
      const missed = found ? Math.max(0, Math.min(median(found), r.first_input) - r.first_cached) : 0;
      return [r, Math.max(0, r.input - r.cached - missed)];
    }),
  );
}

/** Per-run results → summary per harness+model+effort. */
export function summarize(results, prices = {}) {
  const steady = steadyInputs(results);
  const groups = new Map();
  for (const r of results) {
    const key = `${r.harness}|${variantOf(r)}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(r);
  }
  return [...groups.entries()].map(([key, all]) => {
    const [harness, model] = key.split("|");
    // Runs where the harness itself errored (rate limit, crash) say nothing about the task.
    const counted = all.filter((r) => !r.error);
    const rs = counted.map((r) => withEstimatedCost(r, prices));
    const sum = (k) => rs.reduce((a, r) => a + (r[k] || 0), 0);
    const starts = rs.map(coldStart).filter((x) => x != null);
    return {
      errors: all.length - rs.length,
      key,
      harness,
      model,
      runs: rs.length,
      passed: rs.filter((r) => r.pass).length,
      // Harnesses whose output carries no usage report 0 tokens: that's "unknown", not "none".
      hasTokens: rs.some((r) => r.input > 0),
      seconds: median(rs.map((r) => r.seconds)),
      input: median(rs.map((r) => r.input)),
      cached: median(rs.map((r) => r.cached)),
      // Everything not read from the prompt cache; `cacheWrite` is the part of it that was stored
      // there (null: the harness doesn't say, or the run predates it).
      uncached: median(rs.map((r) => r.input - r.cached)),
      cacheWrite: rs.some((r) => r.cache_write != null) ? median(rs.filter((r) => r.cache_write != null).map((r) => r.cache_write)) : null,
      // The same with cold starts evened out: what the score counts.
      steadyInput: median(counted.map((r) => steady.get(r))),
      // The share of all input tokens that came from the cache.
      cacheHit: sum("input") > 0 ? sum("cached") / sum("input") : null,
      cold: starts.filter(Boolean).length,
      // The runs whose first request is known (none: the harness doesn't say, or older results).
      starts: starts.length,
      output: median(rs.map((r) => r.output)),
      clean: rs.length > 0 && rs.every((r) => r.clean),
      tools: median(rs.map((r) => r.tools)),
      cost: rs.some((r) => r.cost != null) ? rs.reduce((a, r) => a + (r.cost || 0), 0) : null,
      // Median cost of one run, over the runs with a known cost.
      runCost: rs.some((r) => r.cost != null) ? median(rs.filter((r) => r.cost != null).map((r) => r.cost)) : null,
      passRate: rs.length ? rs.filter((r) => r.pass).length / rs.length : 0,
      costEstimated: rs.some((r) => r.cost != null && r.cost_estimated),
      costPartial: rs.some((r) => r.cost == null),
    };
  });
}

/** The contenders that ran on the user's own setup (at least once) while others ran clean. */
export function unevenSetup(rows) {
  const ran = rows.filter((r) => r.runs > 0);
  return ran.some((r) => r.clean) ? ran.filter((r) => !r.clean).map((r) => r.key) : [];
}

const usd = (v) => `$${v >= 1 ? v.toFixed(2) : Number(v.toFixed(4))}`; // $0, $0.02, $0.0312, $1.50
const pctOf = (v) => `${Math.round(v * 100)}%`;
/** A cache hit rate; 100% only when nothing was new. */
const hitOf = (v) => (v < 1 && v > 0.99 ? `${(Math.floor(v * 1000) / 10).toFixed(1)}%` : pctOf(v));

/** The trade-off chart's modes: one dot per harness, `x` against `y` (medians), aiming for the
 * `corner` named in `hint`. `has` says whether a summary row can be plotted in that mode. */
export const TRADEOFFS = [
  { id: "input", icon: '<path d="M12 17V3"/><path d="m6 11 6 6 6-6"/><path d="M19 21H5"/>', tab: "Input tokens", title: "Speed vs. input tokens", sub: "Bottom-left is best: fast and lean. Counts new input; what came from the prompt cache is left out.", x: { key: "uncached", fmt: tokens, label: "new input tokens (median) →" }, y: { key: "seconds", fmt: secs, label: "↑ time (median)" }, hint: "↙ faster and leaner", has: (r) => r.hasTokens },
  { id: "output", icon: '<path d="m18 9-6-6-6 6"/><path d="M12 3v14"/><path d="M5 21h14"/>', tab: "Output tokens", title: "Speed vs. output tokens", sub: "Bottom-left is best: fast and terse. Output includes reasoning and is billed at the output rate.", x: { key: "output", fmt: tokens, label: "output tokens (median) →" }, y: { key: "seconds", fmt: secs, label: "↑ time (median)" }, hint: "↙ faster and terser", has: (r) => r.hasTokens },
  { id: "tools", icon: '<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>', tab: "Tool calls", title: "Speed vs. tool calls", sub: "Bottom-left is best: fast, in few steps. Each tool call is one read, edit or command.", x: { key: "tools", fmt: (v) => String(Math.round(v)), label: "tool calls (median) →" }, y: { key: "seconds", fmt: secs, label: "↑ time (median)" }, hint: "↙ faster, fewer steps", has: () => true },
  { id: "cost", icon: '<circle cx="12" cy="12" r="10"/><path d="M16 8h-6a2 2 0 1 0 0 4h4a2 2 0 1 1 0 4H8"/><path d="M12 18V6"/>', tab: "Cost", title: "Speed vs. cost", sub: "Bottom-left is best: fast and cheap. Median cost of one run at API list prices.", x: { key: "runCost", fmt: usd, label: "cost per run (median) →" }, y: { key: "seconds", fmt: secs, label: "↑ time (median)" }, hint: "↙ faster and cheaper", has: (r) => r.runCost != null },
  { id: "pass", icon: '<circle cx="12" cy="12" r="10"/><path d="m9 12 2 2 4-4"/>', tab: "Pass rate", title: "Pass rate vs. speed", sub: "Top-left is best: passes the most tasks in the least time.", x: { key: "seconds", fmt: secs, label: "time (median) →" }, y: { key: "passRate", fmt: pctOf, label: "↑ pass rate", max: 1 }, hint: "↖ faster and more reliable", top: true, has: () => true },
];

/** The trade-off mode to show: the picked one if it has data, else the first that does. */
export function tradeoffMode(rows, picked) {
  const usable = (m) => rows.some((r) => r.runs > 0 && m.has(r));
  const want = TRADEOFFS.find((m) => m.id === picked);
  return want && usable(want) ? want : (TRADEOFFS.find(usable) ?? TRADEOFFS[0]);
}

/** What the runner is doing now: a list (parallel runs) or, from older runners, one object. */
export function runningJobs(progress) {
  const r = progress?.running;
  return (Array.isArray(r) ? r : r ? [r] : []).map(withOneWinfer);
}

// WinferCode was one harness per provider before 0.11; these were their default models.
const OLD_WINFER = { chatgpt: "gpt-6.1-sol", claude: "sonnet", codex: "gpt-6.1-sol", agy: "gemini-4-neon" };

/** Reads what those left behind (results, picks) as today's one harness: "winfer-claude" on
 * "sonnet" is WinferCode on "claude/sonnet". */
export function withOneWinfer(r) {
  const provider = /^winfer-(\w+)$/.exec(r.harness)?.[1];
  return OLD_WINFER[provider] ? { ...r, harness: "winfer", model: `${provider}/${r.model || OLD_WINFER[provider]}` } : r;
}

/** Results from runners before error detection: a run that did nothing (no tokens, no tool
 * calls) and ended within seconds was the harness failing to start, not the task failing. */
export function withLegacyErrors(r) {
  if (r.error !== undefined || CHECKS.includes(r.harness)) return r;
  const idle = !r.pass && r.input === 0 && r.tools === 0 && r.seconds < 10 && !r.timed_out;
  return idle ? { ...r, error: "The harness exited within seconds without doing anything (likely a rate limit or crash)." } : r;
}

export function parseJsonl(text) {
  return text
    .split("\n")
    .filter((l) => l.trim().startsWith("{"))
    .map((l) => {
      try {
        return JSON.parse(l);
      } catch {
        return null;
      }
    })
    .filter(Boolean);
}

/** A task id without its number prefix: "u03-data-flow" → "data-flow", "04-question" → "question". */
export const taskName = (id) => String(id).replace(/^[a-z]?\d+-/, "");

/** The suite a result belongs to: its own field (newer runners), else its task's suite in the
 * catalog, else coding (every task was a coding task before suites). */
export function suiteOf(r, tasks = []) {
  return r.suite ?? tasks.find((t) => t.id === r.task)?.suite ?? "coding";
}

/** Suite ids that occur in `results`, in the catalog's suite order (unknown ones last). */
export function suitesIn(results, catalog) {
  const order = (catalog?.suites ?? []).map((s) => s.id);
  const found = [...new Set(results.map((r) => suiteOf(r, catalog?.tasks)))];
  const rank = (s) => (order.includes(s) ? order.indexOf(s) : order.length);
  return found.sort((a, b) => rank(a) - rank(b) || a.localeCompare(b));
}

/** Pass counts per harness+model and suite; harness errors aren't counted. */
export function suiteMatrix(results, catalog) {
  const suites = suitesIn(results, catalog);
  const rows = new Map();
  for (const r of results) {
    const key = `${r.harness}|${variantOf(r)}`;
    if (!rows.has(key)) rows.set(key, { key, harness: r.harness, model: variantOf(r), cells: {} });
    if (r.error) continue;
    const s = suiteOf(r, catalog?.tasks);
    const cell = (rows.get(key).cells[s] ??= { passed: 0, runs: 0 });
    cell.runs += 1;
    if (r.pass) cell.passed += 1;
  }
  return { suites, rows: [...rows.values()] };
}

// ---- plan usage limits over a run ----

/** Runs that share an account's rate limit: a harness's own, or for WinferCode a provider's ("winfer/claude"). */
export const laneOf = (r) => (r.harness === "winfer" ? `winfer/${(r.model ?? "").split("/")[0]}` : r.harness);

const PLANS = { codex: "codex", claude: "claude", "winfer/chatgpt": "codex", "winfer/codex": "codex", "winfer/claude": "claude" };
/** Whose plan limits a run uses (a ChatGPT sign-in shares Codex's); null when winfer doesn't track them. */
export const planOf = (r) => PLANS[laneOf(r)] ?? null;

const LIMIT_ERROR = /usage limit|rate.?limit|limit (?:reached|exceeded)|quota|too many requests|\b429\b|out of (?:credits|usage)/i;

/** A harness error that says the plan ran out (not the old runners' "likely a rate limit or crash" guess). */
export const isLimitError = (error) => !!error && LIMIT_ERROR.test(error) && !/likely a rate limit or crash/.test(error);

/**
 * Adds one `api.usage()` reading to a run's usage record (`{ plans: { [provider]: { [kind]: window } } }`).
 * Per window: % used at the first and latest reading, when it was first seen at 100% (`outAt`) and the
 * last reading before that (`okAt`, so it ran out in between), and whether it reset during the run.
 * Readings older than the latest kept are ignored (a failed refresh returns the cached one).
 */
export function trackUsage(record, snapshots) {
  const plans = { ...(record?.plans ?? {}) };
  for (const s of snapshots ?? []) {
    const windows = { ...(plans[s.provider] ?? {}) };
    for (const w of s.windows ?? []) {
      const prev = windows[w.kind];
      const used = w.usedPercent;
      const out = used >= 100;
      if (!prev) {
        windows[w.kind] = { label: w.label, start: used, end: used, startAt: s.at, endAt: s.at, resetsAt: w.resetsAt, outAt: out ? s.at : null, okAt: null, outAtStart: out, reset: false };
        continue;
      }
      if (s.at <= prev.endAt) continue;
      const reset = prev.reset || (prev.resetsAt != null && s.at >= prev.resetsAt);
      const outAt = prev.outAt ?? (out ? s.at : null);
      windows[w.kind] = { ...prev, label: w.label, end: used, endAt: s.at, resetsAt: w.resetsAt, outAt, okAt: prev.outAt == null && out ? prev.endAt : prev.okAt, reset };
    }
    plans[s.provider] = windows;
  }
  return { ...(record ?? {}), plans };
}

/**
 * Rows for the usage panel: one per plan window, plus when a harness first failed on a limit
 * (from the results, ms), which can be earlier than the next usage reading.
 */
export function usageRows(record, results = []) {
  const firstLimitError = {};
  for (const r of results) {
    const plan = planOf(r);
    if (!plan || !isLimitError(r.error) || !r.started) continue;
    const at = (r.started + (r.seconds || 0)) * 1000;
    if (!(firstLimitError[plan] <= at)) firstLimitError[plan] = at;
  }
  const rows = [];
  for (const [provider, windows] of Object.entries(record?.plans ?? {})) {
    for (const [kind, w] of Object.entries(windows)) rows.push({ provider, kind, ...w, limitErrorAt: firstLimitError[provider] ?? null });
  }
  for (const [provider, at] of Object.entries(firstLimitError)) {
    if (!record?.plans?.[provider]) rows.push({ provider, kind: null, label: null, limitErrorAt: at });
  }
  return rows;
}

/** What the overall score weighs. Lower is better for all but the pass rate. */
export const METRICS = [
  { id: "pass", label: "Pass rate", short: "pass" },
  { id: "uncached", label: "New input tokens", short: "cost" },
  { id: "seconds", label: "Time", short: "speed" },
  { id: "input", label: "Total input tokens", short: "volume" },
  { id: "output", label: "Output tokens", short: "output" },
  { id: "tools", label: "Tool calls", short: "steps" },
];

/** Weight presets (relative; they're normalized). */
export const PRESETS = {
  balanced: { label: "Balanced", weights: { pass: 50, uncached: 20, seconds: 20, input: 5, output: 5, tools: 5 } },
  cheap: { label: "Cheapest", weights: { pass: 40, uncached: 40, seconds: 10, input: 5, output: 10, tools: 5 } },
  fast: { label: "Fastest", weights: { pass: 40, uncached: 10, seconds: 45, input: 0, output: 0, tools: 5 } },
  quality: { label: "Quality only", weights: { pass: 100, uncached: 0, seconds: 0, input: 0, output: 0, tools: 0 } },
};

/**
 * One overall score (0-100) per harness from its summary row. Each metric scores 0..1: the pass
 * rate as is, the others relative to the best harness (best / value, so half as good scores 0.5).
 * A harness without token counts scores 0 on token metrics (unknown can't win). Ranked best first;
 * `parts` is each metric's weighted contribution, for the breakdown.
 */
export function scoreRows(rows, weights) {
  const counted = rows.filter((r) => r.runs > 0);
  const total = METRICS.reduce((a, m) => a + Math.max(0, weights[m.id] ?? 0), 0) || 1;
  const tokenMetric = (id) => id === "uncached" || id === "input" || id === "output";
  // New input counts without the cold starts, which are the provider's luck.
  const value = (r, id) => (id === "uncached" ? (r.steadyInput ?? r.uncached) : r[id]);
  const best = {};
  for (const m of METRICS) {
    if (m.id === "pass") continue;
    const vals = counted.filter((r) => !tokenMetric(m.id) || r.hasTokens).map((r) => value(r, m.id));
    best[m.id] = vals.length ? Math.min(...vals) : 0;
  }
  return counted
    .map((r) => {
      const parts = {};
      for (const m of METRICS) {
        const w = Math.max(0, weights[m.id] ?? 0) / total;
        let v;
        if (m.id === "pass") v = r.runs ? r.passed / r.runs : 0;
        else if (tokenMetric(m.id) && !r.hasTokens) v = 0;
        else v = (best[m.id] + 1) / (value(r, m.id) + 1); // +1 keeps a 0 from dividing
        parts[m.id] = w * Math.min(1, v) * 100;
      }
      return { ...r, parts, score: Object.values(parts).reduce((a, b) => a + b, 0) };
    })
    .sort((a, b) => b.score - a.score || b.passed / b.runs - a.passed / a.runs);
}

/** A "nice" axis maximum and tick step for values up to `max`. */
export function niceScale(max, ticks = 4) {
  if (!(max > 0)) return { max: 1, step: 1 };
  const raw = max / ticks;
  const mag = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((s) => s >= raw);
  return { max: Math.ceil(max / step) * step, step };
}

/** Seconds between the ticks of a time axis: whole seconds, minutes or hours, at most `ticks` of them. */
export const timeStep = (span, ticks = 6) => [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14400].find((s) => span / s <= ticks) ?? Math.ceil(span / ticks / 21600) * 21600;
/** A tick of that axis: "45s", "10m", "1h", "1h 30m". */
export function tickTime(v) {
  const [h, m, s] = [Math.floor(v / 3600), Math.floor((v % 3600) / 60), v % 60];
  return [h && `${h}h`, m && `${m}m`, s && `${s}s`].filter(Boolean).join(" ") || "0";
}

// Categorical series colors (validated for CVD separation, normal-vision distance and 3:1
// contrast on winfer's dark surface; the light steps for the light theme, where labels and the
// tables carry the values too), and the text color that reads on each when a label sits inside.
const SERIES = {
  dark: ["#3987e5", "#d95926", "#199e70", "#c98500", "#d55181", "#008300", "#9085e9", "#e66767"],
  light: ["#2a78d6", "#eb6834", "#1baf7a", "#eda100", "#e87ba4", "#008300", "#6250d6", "#e34948"],
};
const INKS = {
  dark: ["#0b0b0d", "#0b0b0d", "#0b0b0d", "#0b0b0d", "#0b0b0d", "#fff", "#0b0b0d", "#0b0b0d"],
  light: ["#fff", "#0b0b0d", "#0b0b0d", "#0b0b0d", "#0b0b0d", "#fff", "#fff", "#0b0b0d"],
};

// ---- contenders: a harness on a model (and effort) ----

/** A contender's key: "codex|gpt-6-luna · high". */
export const keyOf = (r) => `${r.harness}|${variantOf(r)}`;

/** Keys in a fixed order: harnesses as in the catalog, then by model. */
export function sortKeys(keys, order) {
  const rank = (k) => {
    const i = order.indexOf(k.split("|")[0]);
    return i < 0 ? order.length : i;
  };
  return [...new Set(keys)].sort((a, b) => rank(a) - rank(b) || a.localeCompare(b));
}

/**
 * The color slot of each contender in a run (-1: gray). A harness's first contender has the
 * harness's own color, as in every other run; its further models take the next free ones, so
 * several models of one harness can be told apart. It depends only on who takes part, so
 * sorting or filtering never repaints anyone.
 */
export function colorSlots(keys, order, size = SERIES.dark.length) {
  const slots = {};
  const taken = new Set();
  const sorted = sortKeys(keys, order);
  const seen = new Set();
  for (const k of sorted) {
    const harness = k.split("|")[0];
    const i = order.indexOf(harness);
    if (i < 0) slots[k] = -1;
    if (i < 0 || i >= size || seen.has(harness)) continue;
    seen.add(harness);
    slots[k] = i;
    taken.add(i);
  }
  for (const k of sorted) {
    if (k in slots) continue;
    let i = 0;
    while (taken.has(i)) i++;
    slots[k] = i < size ? i : -1;
    taken.add(i);
  }
  return slots;
}

/** A contender's harness and what it runs on, as shown: a custom API's models without their address. */
export function partsOf(key) {
  const [harness, variant = ""] = key.split("|");
  return [harness, variant.replace(/^local\/(@[^/]*\/)?/, "")];
}

/**
 * A harness's models that match what was typed (every word, anywhere in the id, name or provider),
 * by provider where it has several: `[{ label, models: [{ id, label }], more }]`, `more` counting
 * those past `cap`.
 */
export function findModels(h, query = "", cap = 40) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const groups = new Map();
  for (const id of h.models ?? []) {
    const provider = h.providers ? id.split("/")[0] : "";
    const group = h.providers?.[provider]?.label ?? provider;
    const label = h.labels?.[id] || (provider ? id.slice(provider.length + 1) : id);
    const text = `${id} ${label} ${group}`.toLowerCase();
    if (!words.every((w) => text.includes(w))) continue;
    if (!groups.has(provider)) groups.set(provider, { label: group, models: [], more: 0 });
    const g = groups.get(provider);
    if (g.models.length < cap) g.models.push({ id, label });
    else g.more++;
  }
  const order = Object.keys(h.providers ?? {});
  const rank = (id) => (order.includes(id) ? order.indexOf(id) : order.length);
  return [...groups].sort(([a], [b]) => rank(a) - rank(b)).map(([, g]) => g);
}

/** What to call a contender among others: its harness, its model, or both, whichever tells it apart. */
export function contenderName(key, keys, label = (h) => h) {
  const [harness, variant] = partsOf(key);
  const mates = keys.filter((k) => k.split("|")[0] === harness).length;
  if (mates > 1 && variant) return mates === keys.length ? variant : `${label(harness)} ${variant}`;
  return label(harness);
}

/** A run's title from who took part: "Codex vs Claude Code", "Codex on 3 models", "Codex, pi + 2 more". */
export function runTitle(keys, label = (h) => h) {
  if (!keys.length) return "Empty run";
  const harnesses = [...new Set(keys.map((k) => k.split("|")[0]))];
  if (keys.length === 1) return [label(harnesses[0]), partsOf(keys[0])[1]].filter(Boolean).join(" · ");
  if (harnesses.length === 1) return `${label(harnesses[0])} on ${keys.length} models`;
  if (keys.length === 2) return harnesses.map(label).join(" vs ");
  return `${harnesses.slice(0, 2).map(label).join(", ")}${keys.length > 2 ? ` + ${keys.length - 2} more` : ""}`;
}

const listed = (xs) => (xs.length < 2 ? (xs[0] ?? "") : `${xs.slice(0, -1).join(", ")} and ${xs[xs.length - 1]}`);

/**
 * The result in words, from rows ranked by `scoreRows`: who leads (two keys for a tie) and why,
 * against the runner-up. Differences under 5% aren't worth a mention.
 */
export function verdict(ranked, name = (r) => r.harness, unit = "tasks") {
  const [a, b] = ranked;
  if (!a) return null;
  if (!b) {
    const known = [`a median of ${secs(a.seconds)}`, a.hasTokens ? `${tokens(a.uncached)} new input tokens` : "", a.runCost != null ? `${a.costEstimated ? "about " : ""}${usd(a.runCost)}` : ""].filter(Boolean);
    return { leaders: [a.key], alone: true, tie: false, why: `It took ${listed(known)} per run.` };
  }
  const tie = a.score - b.score < 0.5;
  // Like the score, leaves cold starts out where there were any.
  const evened = [a, b].some((r) => r.steadyInput != null && r.steadyInput !== r.uncached);
  const measures = [
    { key: evened ? "steadyInput" : "uncached", ok: a.hasTokens && b.hasTokens, win: (p) => `used ${p} fewer new input tokens${evened ? " (cold starts aside)" : ""}` },
    { key: "seconds", ok: true, win: (p) => `took ${p} less time` },
    { key: "runCost", ok: a.runCost != null && b.runCost != null, win: (p) => `cost ${p} less` },
  ];
  const wins = (x, y) =>
    measures
      .filter((m) => m.ok && y[m.key] > 0 && 1 - x[m.key] / y[m.key] >= 0.05)
      .map((m) => m.win(`${Math.round((1 - x[m.key] / y[m.key]) * 100)}%`));
  const even = Math.abs(a.passRate - b.passRate) < 1e-9;
  const count = (r) => `${r.passed} of ${r.runs}`;
  const units = a.runs === 1 ? unit.replace(/s$/, "") : unit;
  const passed = even
    ? a.runs === b.runs
      ? `${name(a)} and ${name(b)} both passed ${count(a)} ${units}.`
      : `${name(a)} and ${name(b)} both passed ${pctOf(a.passRate)} of their ${unit}.`
    : `${name(a)} passed ${count(a)} ${units}, ${name(b)} ${count(b)}.`;
  const mine = wins(a, b);
  const theirs = wins(b, a);
  const parts = [passed];
  if (mine.length) parts.push(`${name(a)} ${listed(mine)}.`);
  if (theirs.length) parts.push(`${name(b)} ${listed(theirs)}.`);
  return { leaders: tie ? [a.key, b.key] : [a.key], alone: false, tie, why: parts.join(" ") };
}

/**
 * What a run would take, from past results: seconds of wall time and cost. Each task counts with
 * the contender's own median on it, else its median over all tasks. Null when a contender has no
 * past results, and `cost` is null when one has no known cost.
 */
export function estimateRun(past, picks, tasks, { runs = 1, parallel = "harness" } = {}) {
  if (!picks.length || !tasks.length) return null;
  const usable = past.filter((r) => !r.error);
  const lanes = {};
  let longest = 0;
  let cost = 0;
  for (const p of picks) {
    const own = usable.filter((r) => keyOf(r) === keyOf(p));
    if (!own.length) return null;
    const price = (rs) => rs.filter((r) => r.cost != null).map((r) => r.cost);
    if (!price(own).length) cost = null;
    for (const task of tasks) {
      const same = own.filter((r) => r.task === task);
      const s = median((same.length ? same : own).map((r) => r.seconds));
      lanes[keyOf(p)] = (lanes[keyOf(p)] ?? 0) + s * runs;
      longest = Math.max(longest, s);
      if (cost != null) cost += median(price(same).length ? price(same) : price(own)) * runs;
    }
  }
  const sums = Object.values(lanes);
  const seconds = parallel === "all" ? longest : parallel === "none" ? sums.reduce((a, b) => a + b, 0) : Math.max(...sums);
  return { seconds, cost };
}

/** A small, representative pick: the first `n` tasks of every suite. */
export function quickTasks(tasks, n = 2) {
  const seen = {};
  return tasks.filter((t) => (seen[t.suite ?? "coding"] = (seen[t.suite ?? "coding"] ?? 0) + 1) <= n).map((t) => t.id);
}

/** When a run started: from its results, else from its file name (local time). */
export function runDate(file, results) {
  const starts = (results ?? []).map((r) => r.started).filter(Boolean);
  if (starts.length) return new Date(Math.min(...starts) * 1000);
  const m = /^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})/.exec(file ?? "");
  return m ? new Date(+m[1], +m[2] - 1, +m[3], +m[4], +m[5], +m[6]) : null;
}

/** The heading a run is listed under: Today, Yesterday, This week, or its month. */
export function dayGroup(date, now = new Date()) {
  if (!date) return "Earlier";
  const day = (d) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const days = Math.round((day(now) - day(date)) / 86400000);
  if (days <= 0) return "Today";
  if (days === 1) return "Yesterday";
  if (days < 7) return "This week";
  return date.toLocaleDateString("en-GB", { month: "long", ...(date.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }) });
}

/** A run file's name for `date` in local time, as run.py names its own. */
export function runStamp(date) {
  const p = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}${p(date.getMonth() + 1)}${p(date.getDate())}-${p(date.getHours())}${p(date.getMinutes())}${p(date.getSeconds())}`;
}

const STYLE = `
.hb { position: relative; height: 100%; min-height: 420px; container: hb / inline-size; color: var(--color-fg); font-size: 13px; letter-spacing: -.003em;
  --card: var(--fill); --well: var(--color-app); --fill: color-mix(in srgb, var(--color-fg) 4%, transparent); --fill-2: color-mix(in srgb, var(--color-fg) 8%, transparent);
  --ring: color-mix(in srgb, var(--color-accent) 34%, transparent); --lift: 0 1px 1px rgb(0 0 0 / .3);
  --none: var(--color-fg-subtle); ${SERIES.dark.map((c, i) => `--s${i}: ${c};`).join(" ")} ${INKS.dark.map((c, i) => `--i${i}: ${c};`).join(" ")} }
:root[data-mode="light"] .hb { --lift: 0 1px 2px rgb(0 0 0 / .07); --card: var(--color-panel-raised); --well: var(--color-panel-raised); ${SERIES.light.map((c, i) => `--s${i}: ${c};`).join(" ")} ${INKS.light.map((c, i) => `--i${i}: ${c};`).join(" ")} }
.hb *, .hb *::before { box-sizing: border-box; }
.hb h1, .hb h2, .hb h3, .hb p, .hb ul, .hb pre { margin: 0; padding: 0; }
.hb button { font-family: inherit; letter-spacing: inherit; }
.hb :is(button, summary, tr, a):focus-visible { outline: none; box-shadow: 0 0 0 3px var(--ring); }
.hb .mono { font-family: var(--font-mono, ui-monospace, monospace); }
.hb .num { font-variant-numeric: tabular-nums; }
.hb .sub { color: var(--color-fg-subtle); }
.hb svg.ic { flex: none; display: block; }
.hb-dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; flex: none; background: var(--c, var(--none)); }

/* Controls, as in the desktop app's kit: hairline secondary, ink primary, muted ghost. */
.hb-btn { display: inline-flex; align-items: center; justify-content: center; gap: 6px; height: 28px; padding: 0 11px; border-radius: 6px; border: 1px solid var(--color-border-strong); background: var(--color-panel-raised); box-shadow: var(--lift); color: var(--color-fg); font-size: 12.5px; font-weight: 500; white-space: nowrap; cursor: pointer; transition: background .12s, color .12s; }
.hb-btn:hover:not(:disabled) { background: var(--color-active); }
.hb-btn:disabled { opacity: .4; cursor: default; }
.hb-btn.ink { border-color: transparent; background: var(--color-fg); color: var(--color-panel); }
.hb-btn.ink:hover:not(:disabled) { background: color-mix(in srgb, var(--color-fg) 86%, var(--color-panel)); }
.hb-btn.ghost { border-color: transparent; background: transparent; box-shadow: none; color: var(--color-fg-muted); }
.hb-btn.ghost:hover:not(:disabled) { background: var(--fill-2); color: var(--color-fg); }
.hb-btn.bad { border-color: transparent; background: transparent; box-shadow: none; color: var(--color-danger); }
.hb-btn.bad:hover:not(:disabled) { background: color-mix(in srgb, var(--color-danger) 12%, transparent); }
.hb-btn.lg { height: 34px; padding: 0 18px; font-size: 13px; border-radius: 8px; }
.hb-btn.sq { width: 28px; padding: 0; }
.hb-link { border: 0; background: none; padding: 2px 4px; margin: 0 -4px; border-radius: 5px; color: var(--color-fg-muted); font-size: 12px; cursor: pointer; }
.hb-link:hover { color: var(--color-fg); }
.hb-field { height: 30px; min-width: 0; padding: 0 9px; border: 1px solid var(--color-border-strong); border-radius: 6px; background: var(--color-panel-raised); color: var(--color-fg); font: inherit; font-size: 12.5px; outline: none; user-select: text; }
.hb-field:focus-visible { border-color: var(--color-accent); box-shadow: 0 0 0 3px var(--ring); }
.hb-field.mono { font-family: var(--font-mono, ui-monospace, monospace); font-size: 12px; }
.hb-seg { display: inline-flex; flex-wrap: wrap; max-width: 100%; gap: 2px; padding: 2px; border: 1px solid var(--color-border); border-radius: 8px; background: var(--color-app); }
.hb-seg button { display: inline-flex; align-items: center; gap: 6px; height: 24px; padding: 0 10px; border: 1px solid transparent; border-radius: 6px; background: transparent; color: var(--color-fg-muted); font-size: 12px; font-weight: 500; white-space: nowrap; cursor: pointer; transition: color .12s; }
.hb-seg button:hover { color: var(--color-fg); }
.hb-seg button[aria-pressed="true"] { background: var(--color-panel-raised); border-color: var(--color-border-strong); box-shadow: var(--lift); color: var(--color-fg); }
.hb-seg .n { color: var(--color-fg-subtle); font-variant-numeric: tabular-nums; }
.hb input[type=checkbox].hb-switch { appearance: none; position: relative; width: 28px; height: 16px; margin: 0; border-radius: 8px; background: var(--color-active); cursor: pointer; transition: background .15s; }
.hb-switch::after { content: ""; position: absolute; top: 2px; left: 2px; width: 12px; height: 12px; border-radius: 50%; background: #fff; box-shadow: 0 1px 2px rgb(0 0 0 / .3); transition: transform .15s; }
.hb input[type=checkbox].hb-switch:checked { background: var(--color-accent); }
.hb-switch:checked::after { transform: translateX(12px); }
.hb-switch:focus-visible { outline: none; box-shadow: 0 0 0 3px var(--ring); }

/* Frame: runs on the left, one run or the new-run form on the right. */
.hb-app { position: relative; display: grid; grid-template-columns: 240px minmax(0, 1fr); height: 100%; }
.hb-rail { display: flex; flex-direction: column; min-height: 0; border-right: 1px solid var(--color-border); background: color-mix(in srgb, var(--color-app) 50%, var(--color-panel)); }
.hb-main { min-width: 0; min-height: 0; overflow-y: auto; container: main / inline-size; background: var(--color-panel); }
.hb-railtop { padding: 13px 12px 10px; display: flex; flex-direction: column; gap: 12px; }
.hb-railtop h1 { font-size: 13px; font-weight: 600; padding: 2px 6px 0; display: flex; align-items: center; height: 22px; }
.hb-railtop .hb-btn { width: 100%; justify-content: flex-start; }
.hb-railtop .hb-btn[aria-current] { background: var(--color-active); }
.hb-runlist { flex: 1; min-height: 0; overflow-y: auto; padding: 0 8px 12px; }
.hb-group { font-size: 10.5px; font-weight: 600; letter-spacing: .06em; text-transform: uppercase; color: var(--color-fg-subtle); padding: 12px 10px 5px; }
.hb-run { position: relative; border-radius: 8px; }
.hb-run > button:first-child { width: 100%; display: flex; align-items: center; gap: 10px; padding: 7px 9px; border: 0; border-radius: 8px; background: transparent; color: inherit; text-align: left; cursor: pointer; }
.hb-run:hover { background: var(--fill); }
.hb-run.on { background: var(--fill-2); }
.hb-run .t { font-size: 12.5px; font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.hb-run .m { font-size: 11px; color: var(--color-fg-subtle); font-variant-numeric: tabular-nums; margin-top: 1px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.hb-run .x { position: absolute; right: 6px; top: 50%; translate: 0 -50%; opacity: 0; background: var(--color-panel-raised); }
.hb-run:hover .x, .hb-run .x:focus-visible { opacity: 1; }
.hb-box { width: 16px; height: 16px; margin: 0 2px; border-radius: 5px; border: 1px solid var(--color-border-strong); background: var(--color-panel-raised); display: grid; place-items: center; flex: none; color: transparent; }
.hb-box.on { background: var(--color-fg); border-color: var(--color-fg); color: var(--color-panel); }
.hb-railfoot { display: flex; align-items: center; gap: 4px; padding: 8px 10px; border-top: 1px solid var(--color-border); }
.hb-railfoot .hb-btn { height: 26px; padding: 0 8px; font-size: 12px; }
.hb-ringic circle { fill: none; stroke-width: 2.5; }
.hb-menu { display: none; }
.hb-shade { display: none; }
@container hb (max-width: 820px) {
  .hb-app { grid-template-columns: minmax(0, 1fr); }
  .hb-rail { position: absolute; inset: 0 auto 0 0; width: 264px; z-index: 30; translate: -100% 0; visibility: hidden; transition: translate .18s ease, visibility .18s; background: var(--color-panel); }
  .hb-app.rail .hb-rail { translate: 0 0; visibility: visible; box-shadow: 0 0 50px rgb(0 0 0 / .4); }
  .hb-app.rail .hb-shade { display: block; position: absolute; inset: 0; z-index: 20; background: rgb(0 0 0 / .35); }
  .hb-menu { display: inline-flex; margin: 0 6px 0 -6px; }
}

/* Top bar of the right side */
.hb-bar { position: sticky; top: 0; z-index: 10; display: flex; align-items: center; gap: 4px; height: 48px; padding: 0 20px 0 24px; background: var(--color-panel); border-bottom: 1px solid var(--color-border); }
.hb-bar .gap { flex: 1; }
.hb-tab { height: 28px; padding: 0 10px; border: 0; border-radius: 6px; background: transparent; color: var(--color-fg-subtle); font-size: 12.5px; font-weight: 500; cursor: pointer; display: inline-flex; align-items: center; gap: 6px; }
.hb-tab:first-of-type { margin-left: -10px; }
.hb-tab:hover { color: var(--color-fg); }
.hb-tab[aria-selected="true"] { color: var(--color-fg); background: var(--fill-2); }
/* The form has no tabs: its bar only holds the menu button of narrow windows. */
.hb-bar.bare { display: none; }
@container hb (max-width: 820px) { .hb-bar.bare { display: flex; } }
.hb-page { max-width: 1000px; margin: 0 auto; padding: 0 32px 64px; }
@container main (max-width: 620px) {
  .hb-page { padding: 0 18px 48px; }
  .hb-bar { padding: 0 12px 0 16px; }
  .hb-bar .wide { display: none; }
  .hb-bar .hb-btn:has(.wide) { width: 28px; padding: 0; }
}

/* The run: verdict first */
.hb-hero { padding: 34px 0 6px; }
.hb-when { font-size: 12px; color: var(--color-fg-subtle); }
.hb-hero h2 { font-size: 27px; line-height: 1.22; font-weight: 600; letter-spacing: -.024em; margin-top: 8px; text-wrap: balance; }
.hb-hero h2 .soft { color: var(--color-fg-subtle); }
.hb-hero h2 .mono { font-size: .72em; letter-spacing: -.02em; font-weight: 500; }
.hb-hero .why { font-size: 14px; line-height: 1.6; color: var(--color-fg-muted); margin-top: 8px; max-width: 66ch; text-wrap: pretty; }
.hb-facts { display: flex; flex-wrap: wrap; gap: 14px 34px; margin-top: 22px; }
.hb-facts dt { font-size: 11.5px; color: var(--color-fg-subtle); }
.hb-facts dd { margin: 1px 0 0; font-size: 15px; font-weight: 600; letter-spacing: -.01em; }
.hb-facts dd small { font-size: 12px; font-weight: 500; color: var(--color-fg-subtle); letter-spacing: 0; }
@container main (max-width: 620px) { .hb-hero { padding-top: 24px; } .hb-hero h2 { font-size: 22px; } .hb-facts { gap: 12px 24px; } }

.hb-live { margin-top: 24px; }
.hb-live .row { display: flex; align-items: center; gap: 9px; font-size: 12.5px; }
.hb-live .row b { font-weight: 600; }
.hb-live .row span:last-child { margin-left: auto; }
.hb-track { height: 4px; border-radius: 2px; background: var(--fill-2); overflow: hidden; margin: 9px 0 10px; }
.hb-track > div { height: 100%; border-radius: 2px; background: var(--color-accent); transition: width .5s ease; }
.hb-now { display: flex; flex-wrap: wrap; gap: 4px 18px; font-size: 12px; color: var(--color-fg-muted); }
.hb-now span { display: inline-flex; align-items: center; gap: 7px; }
.hb-beat { width: 7px; height: 7px; border-radius: 50%; background: var(--color-accent); flex: none; animation: hb-beat 1.6s ease-in-out infinite; }
@keyframes hb-beat { 50% { opacity: .35; } }
.hb-pulse { animation: hb-beat 1.6s ease-in-out infinite; }
.hb-note { display: flex; align-items: baseline; gap: 8px; margin-top: 18px; padding: 9px 12px; border-radius: 8px; font-size: 12.5px; line-height: 1.5; color: var(--color-fg); background: color-mix(in srgb, var(--color-warning) 11%, transparent); }
.hb-note svg { align-self: center; color: var(--color-warning); }

.hb-sec { margin-top: 40px; }
.hb-sechead { display: flex; align-items: center; flex-wrap: wrap; gap: 8px 10px; min-height: 30px; margin-bottom: 8px; }
.hb-sechead h3 { font-size: 14px; font-weight: 600; letter-spacing: -.01em; }
.hb-sechead .gap { flex: 1; }
.hb-hint { font-size: 12px; color: var(--color-fg-subtle); line-height: 1.5; }

/* Standings */
.hb-stand { width: 100%; border-collapse: collapse; font-variant-numeric: tabular-nums; }
.hb-stand th { padding: 0 10px 8px; text-align: left; font-weight: 500; border-bottom: 1px solid var(--color-border); vertical-align: bottom; }
.hb-stand th button { border: 0; background: none; padding: 2px 4px; margin: 0 -4px; border-radius: 4px; color: var(--color-fg-subtle); font-size: 11.5px; font-weight: 500; white-space: nowrap; cursor: pointer; display: inline-flex; align-items: center; gap: 3px; }
.hb-stand th button:hover, .hb-stand th[aria-sort] button { color: var(--color-fg); }
.hb-stand td { padding: 14px 10px 15px; border-bottom: 1px solid var(--color-border); vertical-align: middle; color: var(--color-fg-muted); }
.hb-stand :is(th, td):first-child { padding-left: 0; }
.hb-stand :is(th, td):last-child { padding-right: 0; }
.hb-stand tbody tr:last-child td { border-bottom: 0; }
.hb .who { display: flex; align-items: center; gap: 10px; color: var(--color-fg); }
.hb .who b { display: block; font-size: 13.5px; font-weight: 600; letter-spacing: -.01em; white-space: nowrap; }
.hb .who .mono { display: block; font-size: 11px; color: var(--color-fg-subtle); white-space: nowrap; }
.hb .who .hb-dot { width: 10px; height: 10px; }
.hb-stand .score { font-size: 21px; font-weight: 600; letter-spacing: -.03em; color: var(--color-fg-muted); line-height: 1; }
.hb-stand tr.top .score { color: var(--color-fg); }
.hb-stand .v { font-size: 13px; white-space: nowrap; }
.hb-stand .best .v { color: var(--color-fg); font-weight: 600; }
.hb-barline { height: 4px; border-radius: 2px; background: var(--fill-2); margin-top: 6px; min-width: 44px; }
.hb-barline > div { height: 100%; border-radius: 2px; background: var(--c, var(--none)); opacity: .55; }
.hb-stand .best .hb-barline > div { opacity: 1; }
.hb-tune { margin: 14px 0 18px; padding: 16px 18px 18px; border: 1px solid var(--color-border); border-radius: 10px; background: var(--card); }
.hb-weights { display: grid; grid-template-columns: repeat(auto-fill, minmax(max(150px, 27%), 1fr)); gap: 16px 32px; margin-top: 16px; }
.hb-weights label { display: block; font-size: 12px; color: var(--color-fg-muted); }
.hb-weights label span { display: flex; justify-content: space-between; margin-bottom: 6px; }
.hb-weights b { font-weight: 600; color: var(--color-fg); }
.hb-weights input { appearance: none; -webkit-appearance: none; display: block; width: 100%; height: 16px; margin: 0; background: linear-gradient(var(--color-fg), var(--color-fg)) 0 50% / calc(var(--v) * 1%) 3px no-repeat, linear-gradient(var(--color-border-strong), var(--color-border-strong)) 0 50% / 100% 3px no-repeat; cursor: pointer; }
.hb-weights input::-webkit-slider-thumb { -webkit-appearance: none; width: 13px; height: 13px; border-radius: 50%; border: 0; background: var(--color-fg); }
.hb-weights input::-webkit-slider-runnable-track { background: none; border: 0; }
@container main (max-width: 860px) { .hb-stand .c-tools, .hb-stand .c-output, .hb-stand .c-cold { display: none; } }
/* Narrow: one block per contender instead of a table that scrolls sideways. */
@container main (max-width: 640px) {
  .hb-stand thead { display: none; }
  .hb-stand, .hb-stand tbody { display: block; }
  .hb-stand tr { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); gap: 12px; padding: 16px 0; border-bottom: 1px solid var(--color-border); }
  .hb-stand tbody tr:last-child { border-bottom: 0; }
  .hb-stand td { padding: 0; border: 0; }
  .hb-stand td.c-who { grid-column: 1 / 5; }
  .hb-stand td.c-score { text-align: right; align-self: center; }
  .hb-stand td[data-label]:not(.c-score)::before { content: attr(data-label); display: block; font-size: 11px; color: var(--color-fg-subtle); }
}

/* What went wrong */
.hb-fails { list-style: none; border-top: 1px solid var(--color-border); }
.hb-fails button { width: 100%; display: grid; grid-template-columns: minmax(110px, 180px) minmax(110px, 250px) minmax(0, 1fr) 14px; gap: 14px; align-items: center; padding: 10px 6px; margin: 0 -6px; width: calc(100% + 12px); border: 0; background: none; color: inherit; font-size: 12.5px; text-align: left; border-radius: 6px; cursor: pointer; }
.hb-fails li + li { border-top: 1px solid var(--color-border); }
.hb-fails button:hover { background: var(--fill); }
.hb-fails .task { font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.hb-fails .c { display: flex; align-items: center; gap: 8px; color: var(--color-fg-muted); min-width: 0; }
.hb-fails .c span { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.hb-fails .r { font-size: 11.5px; color: var(--color-fg-subtle); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.hb-fails svg { color: var(--color-fg-subtle); }
@container main (max-width: 640px) { .hb-fails button { grid-template-columns: minmax(0, 1fr) auto 14px; } .hb-fails .r { display: none; } }

.hb-duo { display: grid; grid-template-columns: minmax(0, 1fr); column-gap: 40px; }
@container main (min-width: 900px) { .hb-duo.two { grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); } }
.hb-suites { width: 100%; border-collapse: collapse; font-size: 12.5px; font-variant-numeric: tabular-nums; }
.hb-suites th { text-align: left; font-weight: 500; font-size: 11.5px; color: var(--color-fg-subtle); padding: 0 14px 8px 0; border-bottom: 1px solid var(--color-border); white-space: nowrap; }
.hb-suites td { padding: 10px 14px 10px 0; border-bottom: 1px solid var(--color-border); }
.hb-suites .who { gap: 9px; }
.hb-suites .who b { font-size: 12.5px; }
.hb-suites .who .hb-dot { width: 8px; height: 8px; }
.hb-suites :is(th, td):last-child { padding-right: 0; }
.hb-suites tr:last-child td { border-bottom: 0; }
.hb-suites .hb-barline { margin-top: 5px; min-width: 34px; }
.hb-suites .hb-barline > div { opacity: 1; }
.hb-tag { display: inline-flex; align-items: center; gap: 8px; white-space: nowrap; }
.hb-scroll { overflow-x: auto; }

/* Charts */
.hb-chart svg { display: block; overflow: visible; }
.hb-chart text { fill: var(--color-fg-subtle); font-size: 11px; font-family: inherit; }
.hb-chart text.ink { fill: var(--color-fg); }
.hb-chart .grid { stroke: var(--color-border); }
.hb-chart .axis { stroke: var(--color-border-strong); }
.hb-chart .hit { fill: transparent; }

/* Tasks */
.hb-grid { width: 100%; border-collapse: collapse; font-size: 12.5px; font-variant-numeric: tabular-nums; }
.hb-grid thead th { position: sticky; top: 48px; z-index: 5; background: var(--color-panel); text-align: left; font-weight: 500; font-size: 12px; padding: 10px 10px 9px; border-bottom: 1px solid var(--color-border); vertical-align: bottom; white-space: nowrap; }
.hb-grid thead th .mono { display: block; font-size: 10.5px; color: var(--color-fg-subtle); padding-left: 16px; font-weight: 400; }
.hb-grid :is(th, td):first-child { padding-left: 0; width: 34%; }
.hb-legend { display: none; flex-wrap: wrap; gap: 5px 16px; padding: 8px 0 4px; font-size: 12px; color: var(--color-fg-muted); }
.hb-grid.dense { table-layout: fixed; }
.hb-grid.dense :is(th, td):first-child { width: 24%; }
.hb-grid.dense .t { display: none; }
.hb-grid.dense th :is(.hb-tag, .hb-tag > span, .mono) { max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.hb-grid.dense th { padding-right: 4px; }
.hb-grid.dense .name { overflow: hidden; text-overflow: ellipsis; }
.hb-grid tr.suite td { padding: 20px 10px 7px; font-size: 11.5px; color: var(--color-fg-subtle); }
.hb-grid tr.suite td:first-child { padding-left: 0; font-weight: 600; color: var(--color-fg); font-size: 12.5px; }
.hb-grid tr.task { cursor: pointer; }
.hb-grid tr.task td { padding: 0 10px; height: 34px; border-top: 1px solid var(--color-border); }
.hb-grid tr.task td:first-child { padding-left: 0; }
.hb-grid tr.task:hover td { background: var(--fill); }
.hb-grid tr.open td { background: var(--fill); }
.hb-grid .name { display: flex; align-items: center; gap: 7px; width: 100%; border: 0; background: none; padding: 0 0 0 4px; color: inherit; font-size: 12.5px; cursor: pointer; text-align: left; white-space: nowrap; border-radius: 4px; }
.hb-grid .name svg { color: var(--color-fg-subtle); transition: rotate .15s; }
.hb-grid .open .name svg { rotate: 90deg; }
.hb-res { display: inline-flex; align-items: center; gap: 8px; white-space: nowrap; color: var(--color-fg-muted); }
.hb-mark { width: 16px; height: 16px; border-radius: 5px; display: grid; place-items: center; flex: none; background: color-mix(in srgb, var(--m) 16%, transparent); color: var(--m); }
.hb-mark.ok { --m: var(--color-success); } .hb-mark.no { --m: var(--color-danger); } .hb-mark.err { --m: var(--color-warning); }
.hb-res.no { color: var(--color-fg); }
.hb-detail > td { padding: 4px 0 20px 24px !important; background: var(--fill); width: auto !important; }
.hb-prompt { font-size: 12.5px; line-height: 1.6; color: var(--color-fg-muted); white-space: pre-wrap; max-width: 78ch; max-height: 150px; overflow-y: auto; padding: 6px 16px 12px 0 !important; user-select: text; }
.hb-prompt code { font-family: var(--font-mono, ui-monospace, monospace); font-size: 11.5px; color: var(--color-fg); }
.hb-one { padding: 11px 16px 0 0; border-top: 1px solid var(--color-border); margin-bottom: 11px; }
.hb-one .l { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 12px; }
.hb-one .l b { font-weight: 600; }
.hb-one .s { font-size: 12px; color: var(--color-fg-subtle); }
.hb-out { font-family: var(--font-mono, ui-monospace, monospace); font-size: 11.5px; line-height: 1.55; white-space: pre-wrap; word-break: break-word; max-height: 220px; overflow: auto; margin-top: 9px !important; padding: 9px 12px !important; border-radius: 8px; background: var(--well); border: 1px solid var(--color-border); color: var(--color-fg-muted); user-select: text; }
@container main (max-width: 640px) { .hb-grid:not(.dense) :is(th, td):first-child { width: auto; } .hb-grid .t { display: none; } }
@container main (max-width: 760px) { .hb-legend { display: flex; } .hb-grid.dense th :is(.hb-tag > span, .mono) { display: none; } .hb-grid.dense .of { display: none; }
  .hb-grid.dense tr:not(.hb-detail) > :is(th, td) { padding-left: 0; padding-right: 4px; } .hb-grid.dense :is(th, td):first-child { width: 34%; } .hb-grid.dense tr.suite td + td { visibility: hidden; white-space: nowrap; overflow: hidden; } .hb-grid.dense th .hb-tag { padding-left: 4px; } }

/* Limits table */
.hb-plain { width: 100%; border-collapse: collapse; font-size: 12.5px; font-variant-numeric: tabular-nums; }
.hb-plain th { text-align: left; font-weight: 500; font-size: 11.5px; color: var(--color-fg-subtle); padding: 0 14px 8px 0; border-bottom: 1px solid var(--color-border); white-space: nowrap; }
.hb-plain td { padding: 9px 14px 9px 0; border-bottom: 1px solid var(--color-border); white-space: nowrap; }
.hb-plain tr:last-child td { border-bottom: 0; }

/* New run */
.hb-new { max-width: 760px; margin: 0 auto; padding: 34px 32px 0; }
.hb-new > h2 { font-size: 27px; font-weight: 600; letter-spacing: -.024em; line-height: 1.22; }
.hb-new > p { font-size: 14px; color: var(--color-fg-muted); margin-top: 6px; }
.hb-new .hb-sec { margin-top: 34px; }
.hb-list { border: 1px solid var(--color-border); border-radius: 10px; }
.hb-cont { display: grid; grid-template-columns: 10px minmax(120px, 5fr) minmax(120px, 6fr) minmax(100px, 3.4fr) auto; gap: 8px; align-items: center; padding: 9px 8px 9px 14px; }
.hb-cont + .hb-cont { border-top: 1px solid var(--color-border); }
.hb-cont .hb-dot { width: 10px; height: 10px; }
.hb-cont .hb-field { width: 100%; }
.hb-cont .pick { border-color: transparent; background: transparent; font-weight: 500; font-size: 13px; padding-left: 4px; }
.hb-cont .pick:hover { background: var(--fill-2); }
.hb-cont .acts { display: flex; }
.hb-combo { position: relative; display: block; }
.hb-combo .hb-field { padding-right: 26px; text-overflow: ellipsis; }
.hb-combo svg { position: absolute; right: 9px; top: 9px; color: var(--color-fg-subtle); pointer-events: none; }
.hb-pick { position: absolute; z-index: 40; overflow-y: auto; overscroll-behavior: contain; padding: 5px; border: 1px solid var(--color-border-strong); border-radius: 10px; background: var(--color-panel-raised); box-shadow: 0 14px 40px rgb(0 0 0 / .32); }
.hb-pick > div + div { margin-top: 5px; padding-top: 5px; border-top: 1px solid var(--color-border); }
.hb .hb-pick p { padding: 5px 8px 4px; font-size: 11px; font-weight: 500; color: var(--color-fg-subtle); }
.hb-pick button { display: flex; align-items: center; gap: 10px; width: 100%; min-height: 28px; padding: 4px 8px; border: 0; border-radius: 6px; background: none; color: var(--color-fg); font-size: 12.5px; text-align: left; cursor: pointer; }
.hb-pick button span:first-child { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.hb-pick .mono { margin-left: auto; font-size: 11px; color: var(--color-fg-subtle); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.hb-pick button > svg { color: var(--color-fg-muted); }
.hb-pick button > span:first-child + svg { margin-left: auto; }
.hb-pick button.at, .hb-pick button:hover { background: var(--fill-2); }
.hb-cont .warn { grid-column: 2 / -1; font-size: 11.5px; color: var(--color-warning); padding-left: 5px; margin-top: -3px; }
.hb-addrow { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 10px 12px 10px 14px; }
.hb-cont ~ .hb-addrow { border-top: 1px solid var(--color-border); }
.hb-addrow span { font-size: 12px; color: var(--color-fg-subtle); margin-right: 4px; }
.hb-add { display: inline-flex; align-items: center; gap: 6px; height: 26px; padding: 0 10px 0 8px; border-radius: 6px; border: 1px dashed var(--color-border-strong); background: transparent; color: var(--color-fg-muted); font-size: 12px; cursor: pointer; transition: color .12s, background .12s; }
.hb-add:hover { color: var(--color-fg); background: var(--fill-2); border-style: solid; }
@container main (max-width: 640px) {
  .hb-new { padding: 24px 18px 0; } .hb-new > h2 { font-size: 22px; }
  .hb-cont { grid-template-columns: 10px minmax(0, 3fr) minmax(0, 2fr) auto; }
  .hb-cont .pick { grid-column: 2 / 4; } .hb-cont .acts { grid-column: 4; grid-row: 1; }
  .hb-cont .model { grid-column: 2; grid-row: 2; } .hb-cont .effort { grid-column: 3 / 5; grid-row: 2; }
}
.hb-tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(230px, 1fr)); gap: 10px; }
.hb-tile { position: relative; border: 1px solid var(--color-border); border-radius: 10px; transition: border-color .12s, background .12s; }
.hb-tile:hover { border-color: var(--color-border-strong); }
.hb-tile.on { background: var(--card); border-color: var(--color-border-strong); }
.hb-tile > button.all { display: block; width: 100%; padding: 13px 14px 40px; border: 0; border-radius: 10px; background: none; color: inherit; text-align: left; cursor: pointer; }
.hb-tile .h { display: flex; align-items: center; gap: 9px; font-size: 13px; font-weight: 600; }
.hb-tile .h .hb-box { margin: 0; }
.hb-tile .h span:last-child { margin-left: auto; font-weight: 500; font-size: 12px; color: var(--color-fg-subtle); font-variant-numeric: tabular-nums; }
.hb-tile .d { font-size: 12px; line-height: 1.5; color: var(--color-fg-subtle); margin-top: 6px; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.hb-tile .hb-link { position: absolute; left: 14px; bottom: 9px; margin: 0 0 0 -4px; display: inline-flex; align-items: center; gap: 4px; }
.hb-tile .hb-link svg { transition: rotate .15s; }
.hb-tile .hb-link[aria-expanded="true"] svg { rotate: 90deg; }
.hb-chips { display: flex; flex-wrap: wrap; gap: 5px; margin-top: 10px; padding: 14px; border: 1px solid var(--color-border-strong); border-radius: 10px; }
.hb-chips p { width: 100%; margin-bottom: 5px; }
.hb-chip { height: 24px; padding: 0 9px; border-radius: 6px; border: 1px solid var(--color-border); background: transparent; color: var(--color-fg-subtle); font-size: 12px; cursor: pointer; }
.hb-chip:hover { color: var(--color-fg); }
.hb-chip[aria-pressed="true"] { background: var(--color-panel-raised); border-color: var(--color-border-strong); color: var(--color-fg); }
.hb-opt { display: flex; align-items: center; flex-wrap: wrap; gap: 8px 20px; padding: 12px 14px; }
.hb-opt + .hb-opt { border-top: 1px solid var(--color-border); }
.hb-opt > div:first-child { flex: 1 1 220px; }
.hb-opt b { display: block; font-weight: 500; font-size: 13px; }
.hb-step { display: inline-flex; align-items: center; border: 1px solid var(--color-border-strong); border-radius: 6px; background: var(--color-panel-raised); }
.hb-step button { width: 28px; height: 28px; border: 0; background: none; color: var(--color-fg-muted); display: grid; place-items: center; cursor: pointer; border-radius: 5px; }
.hb-step button:hover:not(:disabled) { color: var(--color-fg); background: var(--fill-2); }
.hb-step button:disabled { opacity: .35; cursor: default; }
.hb-step output { min-width: 24px; text-align: center; font-weight: 600; font-variant-numeric: tabular-nums; }
.hb-launch { position: sticky; bottom: 0; z-index: 8; margin: 36px -32px 0; padding: 14px 32px 16px; display: flex; align-items: center; gap: 8px 20px; background: var(--color-panel); border-top: 1px solid var(--color-border); }
.hb-launch .n { font-size: 15px; font-weight: 600; letter-spacing: -.01em; font-variant-numeric: tabular-nums; }
.hb-launch > div { flex: 1; min-width: 0; }
@container main (max-width: 640px) { .hb-launch { margin: 28px -18px 0; padding: 12px 18px 14px; } }

.hb-blank { height: 100%; min-height: 360px; display: grid; place-content: center; justify-items: center; gap: 10px; text-align: center; padding: 24px; color: var(--color-fg-muted); }
.hb-blank h2 { font-size: 16px; font-weight: 600; color: var(--color-fg); }
.hb-blank p { max-width: 44ch; line-height: 1.55; font-size: 12.5px; }
.hb-tip { position: fixed; z-index: 1000; pointer-events: none; background: var(--color-panel-raised); border: 1px solid var(--color-border-strong); border-radius: 8px; padding: 8px 11px; font-size: 12px; line-height: 1.55; color: var(--color-fg); box-shadow: 0 10px 30px rgb(0 0 0 / .3); max-width: 300px; white-space: pre-line; opacity: 0; transition: opacity .08s; font-variant-numeric: tabular-nums; }
.hb-tip.on { opacity: 1; }
`;

const ICONS = {
  plus: '<path d="M12 5v14M5 12h14"/>',
  minus: '<path d="M5 12h14"/>',
  x: '<path d="M18 6 6 18M6 6l12 12"/>',
  check: '<path d="m5 12.5 4.5 4.5L19 7.5"/>',
  dash: '<path d="M6 12h12"/>',
  alert: '<path d="M12 8v5M12 16.5v.01"/>',
  warning: '<path d="M12 9v4M12 17v.01M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/>',
  chevron: '<path d="m9 6 6 6-6 6"/>',
  down: '<path d="m6 9 6 6 6-6"/>',
  up: '<path d="m6 15 6-6 6 6"/>',
  copy: '<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>',
  trash: '<path d="M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6M10 11v6M14 11v6"/>',
  file: '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/>',
  again: '<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/>',
  runs: '<path d="M4 6h16M4 12h16M4 18h10"/>',
  sliders: '<path d="M4 7h10M18 7h2M4 17h2M10 17h10"/><circle cx="16" cy="7" r="2"/><circle cx="8" cy="17" r="2"/>',
};
const icon = (name, size = 14, width = 1.8) =>
  `<svg class="ic" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="${width}" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICONS[name]}</svg>`;

/** The plugin's folder. winfer before 0.1.73 has no `api.dir`: use its plugins folder (the app
 * data folder from Rust's `dirs::data_dir`). */
async function pluginDir(api) {
  if (api.dir) return api.dir;
  const windows = isWindows();
  const r = await api.vault.exec({ command: windows ? "echo %APPDATA%" : 'printf %s "$HOME"', cwd: "", keys: [], timeoutSec: 10 });
  const home = r.output.trim();
  const base = windows ? home : /mac/i.test(navigator.platform) ? `${home}/Library/Application Support` : `${home}/.local/share`;
  return `${base}/dev.winfer.app/plugins/${api.id}`;
}

export async function activate(api) {
  const dir = await pluginDir(api);
  const bench = `${dir}/bench`;
  // Results live outside the plugin folder so updates don't delete them.
  const data = `${dir.replace(/[\\/]plugins[\\/][^\\/]+[\\/]?$/, "")}/harness-bench`;
  const status = `${data}/status.json`;

  const state = {
    catalog: null, // { harnesses, tasks, suites, prices }
    error: null,
    prefs: loadPrefs(),
    running: null, // { pid, log, plan, usage, started }
    progress: null,
    starting: false,
    history: [], // result file names, newest first
    loaded: false, // whether the history was read
    saved: {}, // file name → its results (null: unreadable)
    viewing: null, // log path of the run shown
    usage: null, // plan limits over the viewed run (see trackUsage)
    page: "run", // or "new": the new-run form
    tab: "overview", // of a run: "overview", "tasks" or "timeline"
    suite: "all", // suite the run is narrowed to
    filter: "all", // tasks listed: "all", "failed" or "split" (contenders disagree)
    sort: { id: "score", up: false }, // standings
    open: new Set(), // tasks opened in the task list
    picking: null, // suite whose tasks are listed in the new-run form
    rail: false, // the run list, where it's a drawer (narrow windows)
    selecting: false, // choosing runs to delete
    selected: new Set(), // their file names
  };
  let root = null;
  let tip = null;
  let timer = null;
  let usageAt = 0; // last usage reading during a run (ms)
  let usageBusy = null;

  const sh = async (command, timeoutSec = 60) => {
    const r = await api.vault.exec({ command, cwd: bench, keys: [], timeoutSec });
    if (r.code !== 0) throw new Error(r.output.trim() || `exit ${r.code}`);
    return r.output;
  };

  // Python 3, found once: Windows has the `py` launcher or `python` (`python3` there is often
  // the Microsoft Store placeholder); everything else has python3.
  let python = null;
  const findPython = async () => {
    const candidates = isWindows() ? ["py -3", "python", "python3"] : ["python3", "python"];
    for (const c of candidates) {
      const ok = await sh(`${c} -c "import sys; print(sys.version_info[0])"`, 20).then((o) => o.trim().endsWith("3")).catch(() => false);
      if (ok) return c;
    }
    throw new Error(isWindows() ? "Python 3 not found (install it from python.org with the py launcher)" : "python3 not found");
  };
  /** Runs run.py with `args`: every bench operation goes through it, so no POSIX shell is needed. */
  const runPy = async (args, timeoutSec) => {
    python ??= findPython().catch((e) => {
      python = null;
      throw e;
    });
    return sh(`${await python} run.py ${args.map((a) => quoteArg(a)).join(" ")}`, timeoutSec);
  };

  const usageFile = (log) => log.replace(/\.jsonl$/, ".usage.json");
  const withTimeout = (p, ms) => Promise.race([p, new Promise((_, no) => setTimeout(() => no(new Error("timeout")), ms))]);

  /** Reads the plan limits the run's harnesses use (none for winfer before `api.usage`). */
  async function readUsage(providers) {
    if (!api.usage || !providers.length) return [];
    const all = await withTimeout(api.usage(), 15000).catch(() => []);
    return all.filter((u) => providers.includes(u.provider));
  }

  /** Adds a usage reading to the running run's record and saves it next to its results. */
  function sampleUsage(final = false) {
    const run = state.running;
    if (!run?.usage?.providers?.length) return Promise.resolve();
    if (usageBusy && !final) return usageBusy;
    usageAt = Date.now();
    const go = (usageBusy ?? Promise.resolve()).then(async () => {
      const rec = trackUsage(run.usage, await readUsage(run.usage.providers));
      if (final) rec.endedAt = Date.now();
      run.usage = rec;
      if (state.viewing === run.log) state.usage = rec;
      await api.writeFile(usageFile(run.log), JSON.stringify(rec)).catch(() => {});
    });
    usageBusy = go.finally(() => {
      if (usageBusy === go) usageBusy = null;
    });
    return go;
  }

  const prefs = () => state.prefs;
  const setPrefs = (patch) => {
    state.prefs = { ...state.prefs, ...patch };
    savePrefs(state.prefs);
  };

  // ---- catalog ----

  const harnesses = () => (state.catalog?.harnesses ?? []).filter((h) => !CHECKS.includes(h.id));
  const harnessOf = (id) => state.catalog?.harnesses.find((h) => h.id === id);
  const order = () => harnesses().map((h) => h.id);
  const label = (id) => ({ oracle: "Reference solution", noop: "No-op" })[id] ?? harnessOf(id)?.label ?? id;
  const suites = () => state.catalog?.suites ?? [{ id: "coding", label: "Coding", description: "" }];
  const suiteLabel = (id) => suites().find((s) => s.id === id)?.label ?? (id ? id.charAt(0).toUpperCase() + id.slice(1) : "");
  const taskSuite = (t) => t.suite ?? "coding";

  // ---- the runs ----

  const fileOf = (log) => log?.split(/[\\/]/).pop() ?? null;
  const liveFile = () => fileOf(state.running?.log);
  const isLive = () => !!state.running && state.running.log === state.viewing;
  const isSelfTest = (file = fileOf(state.viewing)) => !!file?.includes("-selftest");
  const resultsOf = (file) => (file && state.saved[file]) || [];
  /** The viewed run's results; the checks (reference solution, no-op) only count in a self-test. */
  const results = () => resultsOf(fileOf(state.viewing)).filter((r) => isSelfTest() || !CHECKS.includes(r.harness));
  const shown = () => (state.suite === "all" ? results() : results().filter((r) => suiteOf(r, state.catalog?.tasks) === state.suite));
  /** Whether a result is what it should be: a pass, or the no-op failing in a self-test. */
  const good = (r) => !r.error && (r.harness === "noop" ? !r.pass : !!r.pass);

  /** The viewed run's contenders. */
  const keys = () => sortKeys([...(isLive() ? (state.running.plan?.cols ?? []) : []), ...results().map(keyOf)], order());
  const nameOf = (key, among = keys()) => contenderName(key, among, label);
  const paint = (among = keys()) => {
    const slots = colorSlots(among, order());
    return { color: (key) => (slots[key] >= 0 ? `var(--s${slots[key]})` : "var(--none)"), ink: (key) => (slots[key] >= 0 ? `var(--i${slots[key]})` : "#fff") };
  };

  // ---- the new-run form ----

  /** The contenders picked for the next run. */
  function lineup() {
    const { lineup: list, harnesses: old } = prefs();
    if (Array.isArray(list)) return list.map(withOneWinfer);
    const have = (c) => harnessOf(c.harness)?.installed;
    if (!old) return ["winfer", "codex"].map((harness) => ({ harness, model: "", effort: "" })).filter(have);
    // Before 0.11 harnesses were switched on, each with its own list of models.
    return Object.entries({ "winfer-chatgpt": {}, codex: {}, ...old })
      .filter(([id, h]) => h.on ?? ["winfer-chatgpt", "codex"].includes(id))
      .flatMap(([harness, h]) => [h, ...(h.extra ?? [])].map((v) => withOneWinfer({ harness, model: v.model ?? "", effort: v.effort ?? "" })))
      .filter(have);
  }
  const setLineup = (list) => setPrefs({ lineup: list });
  /** The effort levels of a harness on a model: its provider's own, where it has several. */
  const effortsOf = (h, model) => h?.providers?.[model.split("/")[0]]?.efforts ?? h?.efforts ?? [];
  /** A lineup row as it will run: the harness's default model filled in, an effort it doesn't know left out. */
  const resolved = (c) => {
    const h = harnessOf(c.harness);
    const model = c.model || h?.model || "";
    return { harness: c.harness, model, effort: effortsOf(h, model).includes(c.effort) ? c.effort : "" };
  };
  /** What the run will really start: installed harnesses, each contender once. */
  const picks = () => [...new Map(lineup().map(resolved).filter((c) => harnessOf(c.harness)?.installed).map((c) => [keyOf(c), c])).values()];
  const taskOn = (t) => prefs().tasks?.[t.id] ?? true;
  const setTasks = (on) => setPrefs({ tasks: Object.fromEntries((state.catalog?.tasks ?? []).map((t) => [t.id, !!on(t)])) });
  const runsPref = () => Math.max(1, Math.min(20, Math.round(Number(prefs().runs)) || 1));
  const timeoutPref = () => Math.max(60, Number(prefs().timeout) || 900);
  const cleanPref = () => prefs().clean !== false;
  const orderPref = () => (["harness", "all", "none"].includes(prefs().parallel) ? prefs().parallel : "harness");

  // ---- loading ----

  /** Tells the runner which winfer to use. Without `api.appExe` (before 0.1.73) it finds one itself. */
  const winferBin = async () => {
    const exe = api.appExe ? await api.appExe().catch(() => "") : "";
    return exe ? ["--winfer-bin", exe] : [];
  };

  const CATALOG_FORMAT = 2; // as in run.py's listing()
  async function loadCatalog() {
    try {
      // Through a file: exec output keeps only its last 20,000 characters, and the task
      // prompts alone are more than that.
      const file = `${data}/catalog.json`;
      // The last listing shows at once; which models are available can take a few seconds.
      const last = state.catalog ? null : await api.readFile(file).then(JSON.parse).catch(() => null);
      if (last?.format === CATALOG_FORMAT) {
        state.catalog = last;
        render();
      }
      await runPy(["--list", file, ...(await winferBin())]);
      state.catalog = JSON.parse(await api.readFile(file));
      state.error = null;
    } catch (e) {
      state.error = `Couldn't read the bench: ${e.message}. It needs Python 3 and git.`;
    }
    render();
  }

  const readResults = (log) => api.readFile(log).then((text) => parseJsonl(text).map((r) => withOneWinfer(withLegacyErrors(r))));

  async function loadHistory() {
    try {
      const out = await runPy(["--history", data]);
      state.history = out.split("\n").map((l) => l.trim()).filter(Boolean);
    } catch {
      state.history = [];
    }
    for (const f of state.selected) if (!state.history.includes(f)) state.selected.delete(f);
    if (!state.history.length) state.selecting = false;
    // A first visit opens on the form.
    if (!state.loaded && !state.history.length && !state.running) state.page = "new";
    state.loaded = true;
    if (!state.viewing && state.history[0]) await view(state.history[0]);
    render();
    // Finished runs don't change, so each file is read once.
    const todo = state.history.filter((f) => !(f in state.saved) && f !== liveFile());
    await Promise.all(todo.map(async (f) => (state.saved[f] = await readResults(`${data}/${f}`).catch(() => null))));
    if (todo.length) render();
  }

  /** Shows a run (by file name). */
  async function view(file) {
    const log = file === liveFile() ? state.running.log : `${data}/${file}`;
    if (state.viewing !== log) {
      state.suite = "all";
      state.filter = "all";
      state.open.clear();
    }
    state.viewing = log;
    if (file !== liveFile()) state.saved[file] ??= await readResults(log).catch(() => null);
    const usage = file === liveFile() ? state.running.usage : await api.readFile(usageFile(log)).then(JSON.parse).catch(() => null);
    if (state.viewing === log) state.usage = usage;
  }

  /** Deletes saved runs (results and runner output) after asking; never the one still running. */
  async function deleteRuns(files) {
    files = files.filter((f) => f !== liveFile() && state.history.includes(f));
    if (!files.length) return;
    const message =
      files.length === 1
        ? `Delete the run from ${when(files[0])}? Its results can't be restored.`
        : `Delete ${files.length} runs? Their results can't be restored.`;
    const ask = api.confirm ? api.confirm(message, { title: "Delete runs", okLabel: "Delete", kind: "warning" }) : Promise.resolve(window.confirm(message));
    if (!(await ask)) return;
    const paths = files.flatMap((f) => [`${data}/${f}`, `${data}/${f.replace(/\.jsonl$/, ".out")}`, usageFile(`${data}/${f}`)]);
    try {
      await runPy(["--delete", ...paths]);
    } catch (e) {
      return void api.toast(`Couldn't delete: ${e.message}`, "error");
    }
    for (const f of files) delete state.saved[f];
    state.selecting = false;
    state.selected.clear();
    if (files.includes(fileOf(state.viewing))) {
      state.viewing = null;
      state.usage = null;
    }
    api.toast(files.length === 1 ? "Run deleted" : `${files.length} runs deleted`, "success");
    await loadHistory();
  }

  // ---- running ----

  /** Starts a run; `selfTest` runs the reference solutions and the no-op on every task instead. */
  async function start(selfTest = false) {
    const c = state.catalog;
    if (!c || state.starting) return;
    if (state.running) return void api.toast("Another run is still going. Wait for it or stop it first.", "error");
    const who = selfTest ? c.harnesses.filter((h) => CHECKS.includes(h.id)).map((h) => ({ harness: h.id, model: h.model ?? "", effort: "" })) : picks();
    const ts = selfTest ? c.tasks : c.tasks.filter(taskOn);
    if (!who.length || !ts.length) return void api.toast("Add at least one contender and one task.", "error");
    const runs = selfTest ? 1 : runsPref();
    const log = `${data}/${runStamp(new Date())}${selfTest ? "-selftest" : ""}.jsonl`;
    const ids = [...new Set(who.map((p) => p.harness))];
    state.starting = true;
    render();
    // run.py --detach starts the runner in the background with its own output (a background job
    // holding vault.exec's output pipe would keep the call waiting for the whole run) and prints its pid.
    const args = [
      "-H", ids.join(","), "-t", ts.map((t) => t.id).join(","), "-n", String(runs), "--timeout", String(timeoutPref()), "-p", selfTest ? "all" : orderPref(),
      ...(selfTest ? [] : who.flatMap((p) => ["-m", `${p.harness}=${p.model}${p.effort ? `::${p.effort}` : ""}`])),
      ...(prefs().keep && !selfTest ? ["--keep"] : []), ...(cleanPref() && !selfTest ? ["--clean"] : []), ...(await winferBin()),
      "--log", log, "--status", status, "--detach", log.replace(/\.jsonl$/, ".out"),
    ];
    // The limits before the first run starts, for the harnesses' plans.
    const providers = [...new Set(who.map(planOf).filter(Boolean))];
    const usage = providers.length ? { ...trackUsage(null, await readUsage(providers)), providers, startedAt: Date.now() } : null;
    try {
      const pid = Number((await runPy(args, 30)).trim().split("\n").pop());
      if (!pid) throw new Error("the runner didn't start");
      state.running = { pid, log, usage, started: Date.now() / 1000, plan: { cols: who.map(keyOf), tasks: ts.map((t) => t.id) } };
      state.progress = { total: who.length * ts.length * runs, done: 0 };
      state.saved[fileOf(log)] = [];
      usageAt = Date.now();
      if (usage) api.writeFile(usageFile(log), JSON.stringify(usage)).catch(() => {});
      await view(fileOf(log));
      go("run", "overview");
      poll();
    } catch (e) {
      api.toast(`Couldn't start the bench: ${e.message}`, "error");
    } finally {
      state.starting = false;
    }
    render();
  }

  async function stop() {
    const run = state.running;
    if (!run) return;
    // The runner and the agents it started share a process group.
    await runPy(["--stop", String(run.pid)]).catch(() => {});
    await sampleUsage(true);
    const file = fileOf(run.log);
    state.saved[file] = await readResults(run.log).catch(() => state.saved[file]);
    state.running = null;
    state.progress = null;
    api.toast("Bench stopped", "info");
    loadHistory();
  }

  async function poll() {
    clearTimeout(timer);
    const run = state.running;
    if (!run) return;
    const file = fileOf(run.log);
    state.progress = await api.readFile(status).then(JSON.parse).catch(() => state.progress);
    state.saved[file] = await readResults(run.log).catch(() => state.saved[file] ?? []);
    const finished = state.progress?.finished || state.progress?.done >= state.progress?.total;
    const alive = finished || (await runPy(["--alive", String(run.pid)]).then((o) => o.includes("yes")).catch(() => true));
    if (state.running !== run) return; // stopped meanwhile
    if (finished || !alive) {
      await sampleUsage(true);
      if (state.running !== run) return;
      const rs = resultsOf(file);
      api.toast(`Bench finished: ${rs.filter(good).length} of ${rs.length} ${isSelfTest(file) ? "checks as expected" : "passed"}`, "success");
      state.running = null;
      render();
      loadHistory();
      return;
    }
    if (Date.now() - usageAt > USAGE_MS) sampleUsage().then(render);
    render();
    timer = setTimeout(poll, POLL_MS);
  }

  /** Fills the form with the viewed run's contenders and tasks. */
  function again() {
    if (isSelfTest()) return void start(true);
    const rs = results();
    const first = new Map(rs.map((r) => [keyOf(r), r]));
    const ran = new Set(rs.map((r) => r.task));
    const times = {};
    for (const r of rs) times[`${keyOf(r)}|${r.task}`] = (times[`${keyOf(r)}|${r.task}`] ?? 0) + 1;
    setLineup(sortKeys([...first.keys()], order()).map((k) => ({ harness: first.get(k).harness, model: first.get(k).model ?? "", effort: first.get(k).effort ?? "" })));
    setTasks((t) => ran.has(t.id));
    setPrefs({ runs: Math.max(1, ...Object.values(times)) });
    go("new");
  }

  // ---- building blocks ----

  const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
  const money = (v, estimated) => `${estimated ? "~" : ""}$${v.toFixed(2)}`;
  const dot = (color) => `<i class="hb-dot" style="--c:${color}"></i>`;
  /** A contender on two lines: the harness, then its model and effort. */
  const who = (key, c) => {
    const [h, v] = partsOf(key);
    return `<div class="who">${dot(c.color(key))}<div><b>${esc(label(h))}</b>${v ? `<span class="mono">${esc(v)}</span>` : ""}</div></div>`;
  };
  const mark = (kind) => `<span class="hb-mark ${kind}">${icon({ ok: "check", no: "x", err: "alert" }[kind], 11, 2.6)}</span>`;
  const seg = (act, current, options, aria) =>
    `<div class="hb-seg" role="group" aria-label="${esc(aria)}">${options.map(([id, text, n]) => `<button data-act="${act}" data-arg="${esc(id)}" aria-pressed="${id === current}">${text}${n != null ? ` <span class="n">${n}</span>` : ""}</button>`).join("")}</div>`;
  const when = (file) => {
    const d = runDate(file, state.saved[file]);
    return d ? d.toLocaleString("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }) : file;
  };
  const ring = (part, color, size = 20) => {
    const r = size / 2 - 2;
    const len = 2 * Math.PI * r;
    return `<svg class="ic hb-ringic" width="${size}" height="${size}" viewBox="0 0 ${size} ${size}" aria-hidden="true"><circle cx="${size / 2}" cy="${size / 2}" r="${r}" stroke="var(--color-border-strong)"/>${part > 0 ? `<circle cx="${size / 2}" cy="${size / 2}" r="${r}" stroke="${color}" stroke-linecap="${part < 1 ? "round" : "butt"}" stroke-dasharray="${(len * part).toFixed(2)} ${len.toFixed(2)}" transform="rotate(-90 ${size / 2} ${size / 2})"/>` : ""}</svg>`;
  };
  /** A failure reason on one line: what the check printed, or what the harness said. */
  const reason = (r) => (r.error ? `Harness error: ${r.error}` : r.timed_out ? "Timed out" : r.why || "The check failed").replace(/\s+/g, " ").trim();

  // ---- the run list ----

  function rail() {
    const live = liveFile();
    const files = live && !state.history.includes(live) ? [live, ...state.history] : state.history;
    const item = (f) => {
      const isRunning = f === live;
      const rs = state.saved[f];
      const self = isSelfTest(f);
      const who = sortKeys([...(isRunning ? (state.running.plan?.cols ?? []) : []), ...(rs ?? []).filter((r) => self || !CHECKS.includes(r.harness)).map(keyOf)], order());
      const title = self ? "Self-test" : rs || isRunning ? runTitle(who, label) : rs === null ? "Unreadable run" : "…";
      const counted = (rs ?? []).filter((r) => !r.error);
      const ok = counted.filter(good).length;
      const d = runDate(f, rs);
      const today = dayGroup(d) === "Today" || dayGroup(d) === "Yesterday";
      const time = d ? d.toLocaleString("en-GB", { ...(today ? {} : { day: "numeric", month: "short" }), hour: "2-digit", minute: "2-digit" }) : "";
      const p = state.progress;
      const meta = isRunning ? `${p?.done ?? 0} of ${p?.total ?? "?"} done` : `${time}${rs ? ` · ${ok}/${counted.length} ${self ? "ok" : "passed"}` : ""}`;
      const on = state.page === "run" && fileOf(state.viewing) === f;
      const picked = state.selected.has(f);
      const lead = state.selecting && !isRunning
        ? `<span class="hb-box ${picked ? "on" : ""}">${icon("check", 11, 3)}</span>`
        : isRunning ? ring(p?.total ? p.done / p.total : 0, "var(--color-accent)") : ring(counted.length ? ok / counted.length : 0, "var(--color-success)");
      return `<li class="hb-run ${on && !state.selecting ? "on" : ""}">
        <button data-act="${state.selecting && !isRunning ? "pick-run" : "open-run"}" data-arg="${esc(f)}" ${on ? `aria-current="true"` : ""} ${state.selecting && !isRunning ? `aria-pressed="${picked}"` : ""}>${lead}<span style="min-width:0"><div class="t">${esc(title)}</div><div class="m">${esc(meta)}</div></span></button>
        ${isRunning || state.selecting ? "" : `<button class="hb-btn sq ghost x" data-act="delete-run" data-arg="${esc(f)}" title="Delete this run" aria-label="Delete the run from ${esc(when(f))}">${icon("trash", 13)}</button>`}
      </li>`;
    };
    const groups = new Map();
    for (const f of files) {
      const g = f === live ? "Running" : dayGroup(runDate(f, state.saved[f]));
      groups.set(g, [...(groups.get(g) ?? []), f]);
    }
    const list = [...groups].map(([g, fs]) => `<div class="hb-group">${esc(g)}</div><ul>${fs.map(item).join("")}</ul>`).join("");
    const foot = state.selecting
      ? `<button class="hb-btn bad" data-act="delete-picked" ${state.selected.size ? "" : "disabled"}>Delete${state.selected.size ? ` ${state.selected.size}` : ""}</button>
         <button class="hb-btn ghost" data-act="pick-all">All</button><span style="flex:1"></span><button class="hb-btn ghost" data-act="select-off">Cancel</button>`
      : state.history.length > 1 ? `<button class="hb-btn ghost" data-act="select-on">Select runs</button>` : "";
    return `<div class="hb-railtop"><h1>winfer bench</h1>
        <button class="hb-btn" data-act="new" ${state.page === "new" ? `aria-current="page"` : ""}>${icon("plus")}New run</button></div>
      <nav class="hb-runlist" aria-label="Runs">${list || (state.loaded ? `<p class="hb-hint" style="padding:12px 10px">Your runs will be listed here.</p>` : "")}</nav>
      ${foot ? `<div class="hb-railfoot">${foot}</div>` : ""}`;
  }

  // ---- a run ----

  function bar() {
    const menu = `<button class="hb-btn sq ghost hb-menu" data-act="rail" title="Runs" aria-label="Show the runs">${icon("runs", 16)}</button>`;
    if (state.page === "new") return `<div class="hb-bar ${state.running ? "" : "bare"}">${menu}<span class="gap"></span>${state.running ? `<button class="hb-btn ghost" data-act="open-run" data-arg="${esc(liveFile())}">${ring(state.progress?.total ? state.progress.done / state.progress.total : 0, "var(--color-accent)", 16)}Show the current run</button>` : ""}</div>`;
    const tab = (id, text) => `<button class="hb-tab" role="tab" data-act="tab" data-arg="${id}" aria-selected="${state.tab === id}">${text}</button>`;
    const has = suitesIn(results(), state.catalog);
    const file = fileOf(state.viewing);
    return `<div class="hb-bar">${menu}
      <div role="tablist" style="display:flex;gap:2px">${tab("overview", "Overview")}${tab("tasks", "Tasks")}${tab("timeline", "Timeline")}</div>
      <span class="gap"></span>
      ${has.length > 1 ? `<select class="hb-field" style="height:28px" data-set="suite" aria-label="Suite"><option value="all">All suites</option>${has.map((s) => `<option value="${esc(s)}" ${state.suite === s ? "selected" : ""}>${esc(suiteLabel(s))}</option>`).join("")}</select>` : ""}
      <button class="hb-btn sq ghost" data-act="reveal" title="Show the results file" aria-label="Show the results file">${icon("file", 15)}</button>
      ${
        isLive()
          ? `<button class="hb-btn bad" data-act="stop">Stop</button>`
          : `<button class="hb-btn" data-act="again" ${state.running || state.starting || !results().length ? "disabled" : ""} title="${isSelfTest(file) ? "Run the self-test again" : "Set up a new run with the same contenders and tasks"}">${icon("again")}<span class="wide">Run again</span></button>`
      }
    </div>`;
  }

  /** What the viewed run's plan limits did that matters: one ran out. */
  function setupNote(rows, all) {
    const own = isSelfTest() ? [] : unevenSetup(rows).map((k) => nameOf(k, all));
    return own.length ? `<div class="hb-note">${icon("warning", 15)}<span>${esc(`${listed(own)} ran on your own setup, the others on a clean one. That can add tokens and cost to ${own.length > 1 ? "their" : "its"} runs.`)}</span></div>` : "";
  }

  function limitNote() {
    const out = usageRows(state.usage, results()).filter((u) => u.outAt || u.outAtStart || u.limitErrorAt);
    if (!out.length) return "";
    const said = out.map((u) => `${u.provider === "codex" ? "ChatGPT" : u.provider === "claude" ? "Claude" : u.provider}${u.label ? ` ${u.label.toLowerCase()}` : ""} limit ${u.outAtStart ? "was already used up at the start" : `ran out at ${clock(u.outAt ?? u.limitErrorAt)}`}`);
    return `<div class="hb-note">${icon("warning", 15)}<span>${esc([...new Set(said)].join("; "))}. Runs after that may have errored.</span></div>`;
  }

  function progress() {
    const p = state.progress ?? { done: 0, total: 1 };
    const jobs = runningJobs(p);
    const all = keys();
    const c = paint(all);
    const elapsed = Math.max(0, Date.now() / 1000 - (state.running.started ?? Date.now() / 1000));
    const left = p.done >= 4 ? (elapsed / p.done) * (p.total - p.done) : null;
    return `<div class="hb-live">
      <div class="row"><i class="hb-beat"></i><b>${p.done} of ${p.total} runs done</b><span class="sub num">${secs(elapsed)}${left != null ? ` · about ${rough(left)} left` : ""}</span><span class="num">${Math.round((p.total ? p.done / p.total : 0) * 100)}%</span></div>
      <div class="hb-track"><div style="width:${((p.total ? p.done / p.total : 0) * 100).toFixed(1)}%"></div></div>
      <div class="hb-now">${jobs.map((j) => `<span>${dot(c.color(keyOf(j)))}${esc(nameOf(keyOf(j), all))}<span class="sub">${esc(taskName(j.task))}</span></span>`).join("")}</div>
    </div>`;
  }
  /** A duration to plan by: "under a minute", "8 min", "1 h 20 min". */
  const rough = (s) => (s < 50 ? "a minute" : s < 3600 ? `${Math.round(s / 60)} min` : `${Math.floor(s / 3600)} h${Math.round((s % 3600) / 60) ? ` ${Math.round((s % 3600) / 60)} min` : ""}`);

  const ENOUGH = 3; // results per contender before a live run names a leader
  function hero(rows) {
    const file = fileOf(state.viewing);
    const rs = shown();
    const counted = rs.filter((r) => !r.error);
    const errors = rs.length - counted.length;
    const tasks = new Set(rs.map((r) => r.task)).size;
    const all = keys();
    const narrowed = state.suite !== "all" ? ` in ${suiteLabel(state.suite).toLowerCase()}` : "";
    let title;
    let why = "";
    if (isSelfTest()) {
      const bad = counted.filter((r) => !good(r)).length;
      title = !counted.length ? `Checking the checks<span class="soft">…</span>` : bad ? `${plural(bad, "check")} <span class="soft">did not behave as expected</span>` : `Every check <span class="soft">behaves as expected${isLive() ? " so far" : ""}</span>`;
      why = "The reference solution should pass every task and doing nothing should fail it. No AI is involved.";
    } else if (!counted.length) {
      title = isLive() ? `${esc(runTitle(all, label))}` : `No countable results`;
      why = isLive() ? "The first results will show up here in a moment." : errors ? "Every run ended in a harness error, so there is nothing to compare." : "This run has no results.";
    } else {
      const least = Math.min(...all.map((k) => counted.filter((r) => keyOf(r) === k).length));
      const v = verdict(scoreRows(rows, weights()), (r) => nameOf(r.key, all), counted.length > tasks * new Set(counted.map(keyOf)).size ? "runs" : "tasks");
      const lead = v.leaders.map((k) => esc(nameOf(k, all)));
      const [r] = rows.filter((x) => x.key === v.leaders[0]);
      title = v.alone
        ? `${lead[0]} <span class="soft">passed</span> ${r.passed} of ${r.runs}<span class="soft">${narrowed}</span>`
        : v.tie
          ? `${lead[0]} <span class="soft">and</span> ${lead[1]} <span class="soft">are level${isLive() ? " so far" : ""}${narrowed}</span>`
          : `${lead[0]} <span class="soft">${isLive() ? "is ahead so far" : "comes out ahead"}${narrowed}</span>`;
      why = v.why;
      if (isLive() && all.length > 1 && least < ENOUGH) {
        title = `Too early <span class="soft">to call</span>`;
        why = `A leader shows once every contender has ${ENOUGH} results.`;
      }
    }
    const timed = rs.filter((r) => r.started);
    const wall = timed.length ? Math.max(...timed.map((r) => r.started + r.seconds)) - Math.min(...timed.map((r) => r.started)) : 0;
    const cost = rows.some((r) => r.cost != null) ? rows.reduce((a, r) => a + (r.cost || 0), 0) : null;
    const estimated = rows.some((r) => r.costEstimated);
    const fact = (k, v, t = "") => `<div ${t ? `title="${esc(t)}"` : ""}><dt>${k}</dt><dd>${v}</dd></div>`;
    const ok = counted.filter(good).length;
    return `<header class="hb-hero">
      <div class="hb-when">${esc(when(file))}${isSelfTest() ? " · Self-test" : ""}${rows.some((r) => r.clean) ? " · Clean setup" : ""}</div>
      <h2>${title}</h2>${why ? `<p class="why">${esc(why)}</p>` : ""}
      ${isLive() ? progress() : ""}
      ${
        counted.length
          ? `<dl class="hb-facts">${fact(isSelfTest() ? "As expected" : "Passed", `${ok}<small> of ${counted.length}</small>`)}${fact("Tasks", tasks)}${isSelfTest() ? "" : fact("Contenders", all.length)}${wall ? fact("Wall time", secs(wall)) : ""}${cost != null ? fact("Cost", money(cost, estimated), costNote(estimated, rows.some((r) => r.costPartial))) : ""}${errors ? fact("Not counted", `${errors}<small> harness error${errors === 1 ? "" : "s"}</small>`, "Runs where the harness itself failed (rate limit, crash, not signed in)") : ""}</dl>`
          : ""
      }
      ${limitNote()}
      ${setupNote(rows, all)}
    </header>`;
  }

  function weights() {
    const w = prefs().weights;
    return w && METRICS.every((m) => typeof w[m.id] === "number") ? w : PRESETS.balanced.weights;
  }

  const COLUMNS = [
    { id: "score", label: "Score", high: true, value: (r) => r.score ?? null },
    { id: "pass", label: "Passed", high: true, value: (r) => (r.runs ? r.passRate : null), text: (r) => `${r.passed}/${r.runs}`, max: 1 },
    { id: "seconds", label: "Time", value: (r) => (r.runs ? r.seconds : null), text: (r) => secs(r.seconds), title: "Median time of one run" },
    { id: "uncached", label: "New input", value: (r) => (r.runs && r.hasTokens ? r.uncached : null), text: (r) => tokens(r.uncached), title: "Input tokens that didn't come from the prompt cache, cache writes included; median per run" },
    { id: "cache", label: "Cache hit", high: true, value: (r) => (r.runs && r.hasTokens ? r.cacheHit : null), text: (r) => hitOf(r.cacheHit), title: "The share of all input tokens that came from the prompt cache. Runs with few requests have a lower one by nature", max: 1 },
    { id: "cold", label: "Cold starts", value: (r) => (r.starts ? r.cold / r.starts : null), text: (r) => `${r.cold}/${r.starts}`, title: "Runs whose first request didn't find the system prompt in the provider's cache. Mostly luck, so the score leaves their extra input out", max: 1 },
    { id: "output", label: "Output", value: (r) => (r.runs && r.hasTokens ? r.output : null), text: (r) => tokens(r.output), title: "Output tokens, reasoning included; median per run" },
    { id: "tools", label: "Tool calls", value: (r) => (r.runs ? r.tools : null), text: (r) => String(Math.round(r.tools)), title: "Reads, edits and commands; median per run" },
    { id: "cost", label: "Cost", value: (r) => r.cost, text: (r) => `${money(r.cost, r.costEstimated)}${r.costPartial ? "*" : ""}`, title: "The whole run at API list prices" },
  ];

  /** Everyone side by side: one row per contender, each number with a bar against the column's largest. */
  function standings(rows) {
    if (isSelfTest()) return "";
    const all = keys();
    const c = paint(all);
    const ranked = scoreRows(rows, weights());
    // Contenders without a counted run yet are listed too.
    const full = all.map((k) => ranked.find((r) => r.key === k) ?? rows.find((r) => r.key === k) ?? { key: k, harness: k.split("|")[0], model: k.split("|")[1], runs: 0, passed: 0, cost: null });
    const col = COLUMNS.find((x) => x.id === state.sort.id) ?? COLUMNS[0];
    full.sort((a, b) => {
      const [x, y] = [col.value(a), col.value(b)];
      if (x == null || y == null) return (x == null) - (y == null);
      return state.sort.up ? x - y : y - x;
    });
    const several = ranked.length > 1;
    // Cold starts only get a column when some harness reports them.
    const cols = COLUMNS.filter((x) => (several || x.id !== "score") && (x.id !== "cold" || full.some((r) => r.starts > 0)));
    const max = Object.fromEntries(cols.map((x) => [x.id, x.max ?? Math.max(...full.map((r) => x.value(r) ?? 0))]));
    const best = Object.fromEntries(
      cols.map((x) => {
        const vs = full.filter((r) => x.id === "pass" || r.passed).map(x.value).filter((v) => v != null);
        return [x.id, vs.length ? (x.high ? Math.max(...vs) : Math.min(...vs)) : null];
      }),
    );
    const cell = (r, x) => {
      const v = x.value(r);
      if (x.id === "score") return `<td class="c-score" data-label="Score" data-tip="${esc(scoreTip(r))}"><span class="score">${v == null ? "–" : v.toFixed(0)}</span></td>`;
      if (v == null) return `<td class="c-${x.id}" data-label="${x.label}"><span class="v sub">–</span></td>`;
      const bar = several || x.id === "pass" ? `<div class="hb-barline"><div style="--c:${c.color(r.key)};width:${max[x.id] ? Math.max(v ? 2 : 0, (v / max[x.id]) * 100).toFixed(1) : 0}%"></div></div>` : "";
      const extra = x.id === "uncached" ? `${r.cacheWrite > 0 ? `\n${tokens(r.cacheWrite)} of it was written to the cache` : ""}\n${tokens(r.input)} in all; the rest came from the prompt cache${r.steadyInput !== r.uncached ? `\nThe score counts ${tokens(r.steadyInput)}, without cold starts` : ""}` : x.id === "cost" ? `\n${costNote(r.costEstimated, r.costPartial)}` : "";
      return `<td class="c-${x.id} ${several && v === best[x.id] ? "best" : ""}" data-label="${x.label}" data-tip="${esc(`${nameOf(r.key, all)}: ${x.text(r)}\n${x.title ?? "Runs that passed their hidden check"}${extra}`)}"><span class="v">${x.text(r)}</span>${bar}</td>`;
    };
    const th = (x) => `<th class="c-${x.id}" ${several && state.sort.id === x.id ? `aria-sort="${state.sort.up ? "ascending" : "descending"}"` : ""}>${several ? `<button data-act="sort" data-arg="${x.id}" title="${esc(x.title ?? "")}">${x.label}${state.sort.id === x.id ? icon(state.sort.up ? "up" : "down", 11, 2.4) : ""}</button>` : `<span class="sub" style="font-size:11.5px">${x.label}</span>`}</th>`;
    const preset = Object.entries(PRESETS).find(([, p]) => METRICS.every((m) => (p.weights[m.id] ?? 0) === (weights()[m.id] ?? 0)))?.[0];
    const body = full
      .map((r) => {
        return `<tr class="${r.score != null && r.score === ranked[0]?.score ? "top" : ""}"><td class="c-who">${who(r.key, c)}</td>${cols.map((x) => cell(r, x)).join("")}</tr>`;
      })
      .join("");
    return `<section class="hb-sec"><div class="hb-sechead"><h3>Standings</h3><span class="gap"></span>
        ${several ? `<span class="hb-hint">What matters</span>${seg("preset", preset, Object.entries(PRESETS).map(([id, p]) => [id, esc(p.label)]), "What matters")}<button class="hb-btn sq ghost" data-act="tune" aria-expanded="${!!prefs().weightsOpen}" title="Set the weights yourself" aria-label="Set the weights yourself">${icon("sliders", 15)}</button>` : ""}</div>
      ${several && prefs().weightsOpen ? tune() : ""}
      <table class="hb-stand"><thead><tr><th class="c-who"></th>${cols.map(th).join("")}</tr></thead><tbody>${body}</tbody></table></section>`;
  }

  const scoreTip = (r) =>
    r.parts
      ? `${r.score.toFixed(0)} of 100\n${METRICS.filter((m) => (weights()[m.id] ?? 0) > 0).map((m) => `${m.label}: +${r.parts[m.id].toFixed(1)}`).join("\n")}${r.hasTokens ? "" : "\nNo token counts, so no points for tokens"}`
      : "No counted runs yet";

  function tune() {
    const w = weights();
    return `<div class="hb-tune"><p class="hb-hint" style="max-width:74ch">The score adds up to 100. Passing counts as it is; everything else is measured against the best contender, so taking twice as long earns half the points. Harness errors don't count, nor does the extra input of cold starts.</p>
      <div class="hb-weights">${METRICS.map((m) => `<label><span>${esc(m.label)}<b class="num">${Math.round(w[m.id] ?? 0)}</b></span><input type="range" min="0" max="100" step="5" value="${w[m.id] ?? 0}" style="--v:${w[m.id] ?? 0}" data-set="weight" data-arg="${m.id}" /></label>`).join("")}</div></div>`;
  }

  /** The runs that need a look, each a way into its task. */
  function failures() {
    const bad = shown().filter((r) => !good(r));
    if (!bad.length) return "";
    const all = keys();
    const c = paint(all);
    const top = bad.slice(0, 5);
    return `<section class="hb-sec"><div class="hb-sechead"><h3>What went wrong</h3><span class="hb-hint num">${bad.length} of ${shown().length} runs</span><span class="gap"></span>${bad.length > top.length ? `<button class="hb-link" data-act="failed">Show all</button>` : ""}</div>
      <ul class="hb-fails">${top
        .map((r) => `<li><button data-act="show-task" data-arg="${esc(r.task)}"><span class="task">${esc(taskName(r.task))}</span><span class="c">${dot(c.color(keyOf(r)))}<span>${esc(nameOf(keyOf(r), all))}</span></span><span class="r">${esc(reason(r).slice(0, 160))}</span>${icon("chevron", 13, 2)}</button></li>`)
        .join("")}</ul></section>`;
  }

  function tradeoff(rows) {
    const usable = rows.filter((r) => r.runs > 0);
    if (usable.length < 2 || isSelfTest()) return "";
    const mode = tradeoffMode(usable, prefs().tradeoff);
    const off = usable.filter((r) => !mode.has(r));
    return `<section class="hb-sec"><div class="hb-sechead"><h3>Trade-off</h3><span class="gap"></span>
        <select class="hb-field" style="height:28px" data-set="tradeoff" aria-label="Trade-off to plot">${TRADEOFFS.map((m) => `<option value="${m.id}" ${m === mode ? "selected" : ""} ${usable.some(m.has) ? "" : "disabled"}>${esc(m.title)}</option>`).join("")}</select></div>
      <p class="hb-hint" style="margin-bottom:14px">${esc(mode.sub)}</p>
      <div class="hb-chart" data-draw="scatter"></div>
      ${off.length ? `<p class="hb-hint" style="margin-top:8px">Not shown, for lack of ${mode.id === "cost" ? "a known cost" : "token counts"}: ${esc(off.map((r) => nameOf(r.key)).join(", "))}.</p>` : ""}</section>`;
  }

  /** Pass rate per contender and suite: where each is strong or weak. */
  function bySuite() {
    const { suites: ids, rows } = suiteMatrix(results(), state.catalog);
    if (ids.length < 2 || !rows.length || state.suite !== "all" || isSelfTest()) return "";
    const all = keys();
    const c = paint(all);
    rows.sort((a, b) => all.indexOf(a.key) - all.indexOf(b.key));
    const cell = (r, s) => {
      const x = r.cells[s];
      if (!x?.runs) return `<td class="sub">–</td>`;
      return `<td data-tip="${esc(`${nameOf(r.key, all)} · ${suiteLabel(s)}\n${x.passed} of ${x.runs} passed`)}">${pctOf(x.passed / x.runs)}<div class="hb-barline"><div style="--c:${c.color(r.key)};width:${(x.passed / x.runs) * 100}%"></div></div></td>`;
    };
    return `<section class="hb-sec"><div class="hb-sechead"><h3>By suite</h3><span class="hb-hint">Share passed</span></div>
      <div class="hb-scroll"><table class="hb-suites"><thead><tr><th></th>${ids.map((s) => `<th>${esc(suiteLabel(s))}</th>`).join("")}</tr></thead><tbody>
      ${rows.map((r) => `<tr><td>${who(r.key, c)}</td>${ids.map((s) => cell(r, s)).join("")}</tr>`).join("")}</tbody></table></div></section>`;
  }

  // ---- tasks ----

  function taskList() {
    const plan = isLive() ? state.running.plan : null;
    const rs = shown();
    const all = keys();
    const c = paint(all);
    const suiteOfTask = (id) => suiteOf({ task: id, suite: rs.find((r) => r.task === id)?.suite }, state.catalog?.tasks);
    const every = [...new Set([...(plan?.tasks ?? []).filter((t) => state.suite === "all" || suiteOfTask(t) === state.suite), ...rs.map((r) => r.task)])].sort();
    const of = (task, key) => rs.filter((r) => r.task === task && keyOf(r) === key);
    const failed = every.filter((t) => rs.some((r) => r.task === t && !good(r)));
    const split = every.filter((t) => new Set(rs.filter((r) => r.task === t && !r.error).map(good)).size > 1);
    const list = { all: every, failed, split }[state.filter] ?? every;
    const groups = suitesIn(list.map((task) => ({ task, suite: suiteOfTask(task) })), state.catalog).map((s) => [s, list.filter((t) => suiteOfTask(t) === s)]);
    const busy = new Set(isLive() ? runningJobs(state.progress).map((j) => `${j.task}|${keyOf(j)}`) : []);
    const dense = all.length > 5; // too many columns for words
    const cell = (task, key) => {
      const own = of(task, key);
      if (!own.length && busy.has(`${task}|${key}`)) return `<span class="hb-res" ${dense ? `data-tip="Running"` : ""}><i class="hb-beat" style="margin:0 4px"></i>${dense ? "" : "Running"}</span>`;
      if (!own.length) return `<span class="sub">${plan ? (dense ? `<span style="margin:0 6px">·</span>` : "Waiting") : "–"}</span>`;
      const counted = own.filter((r) => !r.error);
      if (!counted.length) return `<span class="hb-res">${mark("err")}<span class="t">Error</span></span>`;
      const ok = counted.filter(good).length;
      const time = secs(median(counted.map((r) => r.seconds)));
      return `<span class="hb-res ${ok < counted.length ? "no" : ""}">${mark(ok === counted.length ? "ok" : "no")}${counted.length > 1 ? `<span class="of">${ok}/${counted.length}</span>` : ""}<span class="t sub">${isSelfTest() ? (key.startsWith("noop") ? "rejected" : "solved") : time}</span></span>`;
    };
    const head = all.map((k) => `<th ${dense ? `data-tip="${esc(partsOf(k).map((x, i) => (i ? x : label(x))).join("\n"))}"` : ""}><span class="hb-tag">${dot(c.color(k))}<span>${esc(label(partsOf(k)[0]))}</span></span>${partsOf(k)[1] ? `<span class="mono">${esc(partsOf(k)[1])}</span>` : ""}</th>`).join("");
    const share = (ts, k) => {
      const own = rs.filter((r) => keyOf(r) === k && ts.includes(r.task) && !r.error);
      return own.length ? `${own.filter(good).length} of ${own.length}` : "";
    };
    const row = (t) => {
      const open = state.open.has(t);
      return `<tr class="task ${open ? "open" : ""}" data-act="toggle-task" data-arg="${esc(t)}" data-task="${esc(t)}"><td><button class="name" data-focus="task-${esc(t)}" aria-expanded="${open}">${icon("chevron", 12, 2.2)}${esc(taskName(t))}</button></td>${all.map((k) => `<td>${cell(t, k)}</td>`).join("")}</tr>${open ? `<tr class="hb-detail"><td colspan="${all.length + 1}">${detail(t, all, c)}</td></tr>` : ""}`;
    };
    const empty = { failed: "Nothing failed.", split: "Everyone got the same tasks right and wrong." }[state.filter] ?? "No results yet.";
    return `<div class="hb-page"><div class="hb-sechead" style="padding-top:20px;margin-bottom:6px">${seg("filter", state.filter, [["all", "All", every.length], ["failed", "Failed", failed.length], ...(all.length > 1 ? [["split", "Split", split.length]] : [])], "Tasks to show")}
        <span class="hb-hint">${state.filter === "split" ? "Tasks some contenders passed and others failed" : "Open a task to see what happened"}</span></div>
      ${list.length ? `${dense ? `<div class="hb-legend">${all.map((k) => `<span class="hb-tag">${dot(c.color(k))}${esc(nameOf(k, all))}</span>`).join("")}</div>` : ""}<table class="hb-grid ${dense ? "dense" : ""}"><thead><tr><th></th>${head}</tr></thead><tbody>${groups.map(([s, ts]) => `<tr class="suite"><td>${esc(suiteLabel(s))}</td>${all.map((k) => `<td>${share(ts, k)}</td>`).join("")}</tr>${ts.map(row).join("")}`).join("")}</tbody></table>` : `<p class="hb-hint" style="padding:40px 0;text-align:center">${empty}</p>`}</div>`;
  }

  /** An opened task: its prompt, then what each contender did with it. */
  function detail(task, all, c) {
    const prompt = state.catalog?.tasks.find((t) => t.id === task)?.prompt;
    const one = (r, n, total) => {
      const price = withEstimatedCost(r, state.catalog?.prices);
      const facts = [
        secs(r.seconds),
        r.input > 0 ? `${tokens(r.input - r.cached)} new of ${tokens(r.input)} input tokens${r.cache_write > 0 ? ` (${tokens(r.cache_write)} cache writes)` : ""}, ${hitOf(r.cached / r.input)} cache hit${coldStart(r) ? ", cold start" : ""}` : "",
        r.output > 0 ? `${tokens(r.output)} output` : "",
        r.tools ? plural(r.tools, "tool call") : "",
        price.cost != null && price.cost > 0 ? `${price.cost_estimated ? "~" : ""}${usd(price.cost)}` : "",
      ].filter(Boolean);
      const said = r.error || r.why;
      return `<div class="hb-one"><div class="l"><span class="hb-tag">${dot(c.color(keyOf(r)))}<b>${esc(nameOf(keyOf(r), all))}</b></span><span class="hb-res ${good(r) ? "" : "no"}">${mark(r.error ? "err" : good(r) ? "ok" : "no")}${r.error ? "Harness error, not counted" : r.timed_out ? "Timed out" : r.pass ? "Passed" : "Failed"}${total > 1 ? ` <span class="sub">run ${n}</span>` : ""}</span><span class="s num">${facts.join(" · ")}</span>${r.dir ? `<button class="hb-link" data-act="reveal-dir" data-arg="${esc(r.dir)}">Show work folder</button>` : ""}</div>
        ${said ? `<pre class="hb-out">${esc(said)}</pre>` : ""}</div>`;
    };
    const blocks = all.flatMap((k) => {
      const own = shown().filter((r) => r.task === task && keyOf(r) === k);
      return own.map((r, i) => one(r, i + 1, own.length));
    });
    return `${prompt ? `<div class="hb-prompt">${esc(prompt).replace(/`([^`\n]+)`/g, "<code>$1</code>")}</div>` : ""}${blocks.join("") || `<p class="hb-hint">No results yet.</p>`}`;
  }

  // ---- timeline ----

  function timelineTab() {
    return `<div class="hb-page"><section class="hb-sec" style="margin-top:26px"><div class="hb-sechead"><h3>Timeline</h3><span class="hb-hint">Hatched runs failed, dashed ones are harness errors</span></div>
        <div class="hb-chart" data-draw="timeline"></div></section>${limits()}</div>`;
  }

  /** Plan usage limits at the start and end of the run, and when one ran out during it. */
  function limits() {
    const rows = usageRows(state.usage, results());
    if (!rows.length) return "";
    const plan = (p) => (p === "codex" ? "ChatGPT" : p === "claude" ? "Claude" : p);
    const pct = (v) => `${Math.round(v * 10) / 10}%`;
    const reading = (used, at) => `${pct(used)} <span class="sub">at ${clock(at)}</span>`;
    const state_ = (r) => {
      if (r.outAtStart) return `<span style="color:var(--color-danger)">Used up before the start</span>`;
      if (r.outAt) return `<span style="color:var(--color-danger)" ${r.okAt ? `title="${esc(`Below the limit at ${clock(r.okAt)}, at 100% at ${clock(r.outAt)}; read every ${USAGE_MS / 60000} min`)}"` : ""}>Ran out at ${clock(r.outAt)}</span>`;
      return r.limitErrorAt ? `<span style="color:var(--color-warning)">A harness hit it at ${clock(r.limitErrorAt)}</span>` : `<span class="sub">Held</span>`;
    };
    return `<section class="hb-sec"><div class="hb-sechead"><h3>Plan limits</h3><span class="hb-hint">Used of your Claude and ChatGPT plans. Anything else on the same account counts too.</span></div>
      <div class="hb-scroll"><table class="hb-plain"><thead><tr><th>Plan</th><th>Limit</th><th>At start</th><th>${isLive() ? "Now" : "At end"}</th><th></th></tr></thead><tbody>
      ${rows.map((r) => (r.kind === null ? `<tr><td>${esc(plan(r.provider))}</td><td class="sub" colspan="3">No usage numbers</td><td>${state_(r)}</td></tr>` : `<tr><td>${esc(plan(r.provider))}</td><td>${esc(r.label)}</td><td>${reading(r.start, r.startAt)}</td><td>${reading(r.end, r.endAt)}${r.reset ? ` <span class="sub">after a reset</span>` : ""}</td><td>${state_(r)}</td></tr>`)).join("")}</tbody></table></div></section>`;
  }

  function runPage() {
    if (!state.viewing) {
      return `<div class="hb-bar bare"><button class="hb-btn sq ghost hb-menu" data-act="rail" aria-label="Show the runs">${icon("runs", 16)}</button></div><div class="hb-blank"><h2>No runs yet</h2><p>Put harnesses and models head to head on the same tasks and see who does it best, fastest and cheapest.</p><button class="hb-btn ink lg" data-act="new" style="margin-top:8px">Set up a run</button></div>`;
    }
    const rows = summarize(shown(), state.catalog.prices);
    if (state.tab === "tasks") return bar() + taskList();
    if (state.tab === "timeline") return bar() + timelineTab();
    const [chart, table] = [tradeoff(rows), bySuite()];
    return `${bar()}<div class="hb-page">${hero(rows)}${standings(rows)}${failures()}<div class="hb-duo ${chart && table ? "two" : ""}">${chart}${table}</div></div>`;
  }

  // ---- new run ----

  function contenderRow(c, i, list) {
    const h = harnessOf(c.harness);
    const r = resolved(c);
    const among = list.map(resolved).map(keyOf);
    const names = harnesses().filter((x) => x.installed || x.id === c.harness);
    const efforts = effortsOf(h, r.model);
    return `<div class="hb-cont">${dot(paint(among).color(keyOf(r)))}
      <select class="hb-field pick" data-set="c-harness" data-arg="${i}" aria-label="Harness of contender ${i + 1}">${names.map((x) => `<option value="${esc(x.id)}" ${x.id === c.harness ? "selected" : ""}>${esc(x.label)}</option>`).join("")}${h ? "" : `<option selected>${esc(c.harness)}</option>`}</select>
      ${h?.models?.length ? `<span class="hb-combo model"><input class="hb-field mono" data-set="c-model" data-arg="${i}" value="${esc(r.model)}" title="${esc(h.labels?.[r.model] ?? r.model)}" spellcheck="false" autocomplete="off" role="combobox" aria-expanded="false" aria-controls="hb-models" aria-label="Model of contender ${i + 1}" />${icon("down", 12, 2.2)}</span>` : `<span class="hb-hint model">Uses its own model</span>`}
      ${efforts.length ? `<select class="hb-field effort" data-set="c-effort" data-arg="${i}" aria-label="Reasoning effort of contender ${i + 1}" title="Reasoning effort">${["", ...efforts].map((e) => `<option value="${esc(e)}" ${e === r.effort ? "selected" : ""}>${e ? esc(e) : "Default effort"}</option>`).join("")}</select>` : `<span class="effort"></span>`}
      <span class="acts"><button class="hb-btn sq ghost" data-act="c-copy" data-arg="${i}" title="Duplicate, to try another model or effort" aria-label="Duplicate contender ${i + 1}">${icon("copy")}</button><button class="hb-btn sq ghost" data-act="c-drop" data-arg="${i}" title="Remove" aria-label="Remove contender ${i + 1}">${icon("x")}</button></span>
      ${((text) => (text ? `<span class="warn">${esc(text)}</span>` : ""))(warning(h, r, among.indexOf(keyOf(r)) < i))}</div>`;
  }

  /** Why a contender won't run as it looks, if so. */
  function warning(h, r, twin) {
    if (!h?.installed) return "Not installed on this computer, so it won't run.";
    if (twin) return "Same as one above, so it runs once. Change its model or effort.";
    if (h.providers && !h.providers[r.model.split("/")[0]]) return `Write the model as provider/model, like ${h.model}.`;
    if (h.labels && Object.keys(h.labels).length && !h.labels[r.model]) return `${h.label} doesn't list this model here. Its provider may not be signed in.`;
    return "";
  }

  // ---- the model picker: opens under a contender's model field, which is also its search ----

  let picker = null; // { input, box, h, query, at }: `at` is the highlighted option

  function openPicker(input, query = "") {
    if (picker?.input !== input) {
      closePicker();
      const h = harnessOf(lineup()[input.dataset.arg]?.harness);
      if (!h) return;
      const box = document.createElement("div");
      box.className = "hb-pick";
      box.id = "hb-models";
      box.setAttribute("role", "listbox");
      box.addEventListener("mousedown", (e) => e.preventDefault()); // keeps the field focused
      root.querySelector(".hb").appendChild(box);
      input.setAttribute("aria-expanded", "true");
      picker = { input, box, h, was: input.value };
    }
    picker.query = query;
    // Something typed picks its best match; otherwise the list opens on the model in use.
    picker.at = query ? 0 : null;
    drawPicker();
  }

  function closePicker() {
    if (!picker) return;
    const { input, box } = picker;
    picker = null;
    box.remove();
    input.setAttribute("aria-expanded", "false");
    input.removeAttribute("aria-activedescendant");
  }

  function drawPicker() {
    const { input, box, h, query } = picker;
    const now = resolved(lineup()[input.dataset.arg]).model;
    const typed = query.trim();
    let n = 0;
    const option = (id, text, note) => `<button type="button" role="option" id="hb-opt-${n}" data-n="${n++}" data-model="${esc(id)}" tabindex="-1" aria-selected="${id === now}"><span>${text}</span>${note ? `<span class="mono">${esc(note)}</span>` : ""}${id === now ? icon("check", 12, 2.4) : ""}</button>`;
    const groups = findModels(h, typed).map((g) => {
      const rows = g.models.map((m) => option(m.id, esc(m.label), m.id.endsWith(m.label) ? "" : partsOf(`|${m.id}`)[1]));
      return `<div role="group" aria-label="${esc(g.label || "Models")}">${g.label ? `<p>${esc(g.label)}</p>` : ""}${rows.join("")}${g.more ? `<p class="more">${g.more} more. Type to find them.</p>` : ""}</div>`;
    });
    const own = typed && !h.models.includes(typed) ? `<div>${option(typed, `Use “${esc(typed)}”`)}</div>` : "";
    box.innerHTML = groups.join("") + own;
    picker.at ??= Number(box.querySelector('[aria-selected="true"]')?.dataset.n ?? 0);
    // Under the field, or above it where there is more room.
    const [field, area] = [input.getBoundingClientRect(), box.parentElement.getBoundingClientRect()];
    const [below, above] = [area.bottom - field.bottom - 12, field.top - area.top - 12];
    const up = below < 220 && above > below;
    const width = Math.min(Math.max(field.width, 300), area.width - 16);
    box.style.cssText = `width:${width}px;max-height:${Math.min(360, up ? above : below)}px;left:${Math.min(field.left - area.left, area.width - width - 8)}px;${up ? `bottom:${area.bottom - field.top + 4}px` : `top:${field.bottom - area.top + 4}px`}`;
    highlight(picker.at);
  }

  function highlight(n) {
    const options = [...picker.box.querySelectorAll("[data-n]")];
    if (!options.length) return;
    picker.at = (n + options.length) % options.length;
    for (const [i, o] of options.entries()) o.classList.toggle("at", i === picker.at);
    options[picker.at].scrollIntoView({ block: "nearest" });
    picker.input.setAttribute("aria-activedescendant", options[picker.at].id);
  }

  function pickModel(model) {
    const { input } = picker;
    input.value = model;
    closePicker();
    SETTERS["c-model"](model, input.dataset.arg);
    render();
  }

  /** Keys while the picker's field is focused; true when it took the key. */
  function pickerKey(e) {
    if (!picker) {
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return false;
      openPicker(e.target);
    } else if (e.key === "ArrowDown") highlight(picker.at + 1);
    else if (e.key === "ArrowUp") highlight(picker.at - 1);
    else if (e.key === "Enter") pickModel(picker.box.querySelector(".at")?.dataset.model ?? e.target.value);
    else if (e.key === "Escape") {
      e.target.value = picker.was;
      closePicker();
      render();
    } else return false;
    e.preventDefault();
    return true;
  }

  function newPage() {
    const c = state.catalog;
    const list = lineup();
    const on = c.tasks.filter(taskOn);
    const quick = quickTasks(c.tasks);
    const scope = on.length === c.tasks.length ? "full" : on.length === quick.length && on.every((t) => quick.includes(t.id)) ? "quick" : "custom";
    const installed = harnesses().filter((h) => h.installed);
    const tile = (s) => {
      const ts = c.tasks.filter((t) => taskSuite(t) === s.id);
      if (!ts.length) return "";
      const n = ts.filter(taskOn).length;
      return `<div class="hb-tile ${n ? "on" : ""}"><button class="all" data-act="suite-all" data-arg="${esc(s.id)}" aria-pressed="${n === ts.length ? "true" : n ? "mixed" : "false"}" title="${esc(s.description)}">
          <span class="h"><span class="hb-box ${n ? "on" : ""}">${icon(n && n < ts.length ? "dash" : "check", 11, 3)}</span><span>${esc(s.label)}</span><span>${n === ts.length ? n : `${n} of ${ts.length}`}</span></span><span class="d">${esc(s.description)}</span></button>
        <button class="hb-link" data-act="pick-tasks" data-arg="${esc(s.id)}" aria-expanded="${state.picking === s.id}">Choose tasks${icon("chevron", 11, 2.2)}</button></div>`;
    };
    const chips = state.picking
      ? `<div class="hb-chips"><p class="hb-hint">${esc(suiteLabel(state.picking))} tasks</p>${c.tasks.filter((t) => taskSuite(t) === state.picking).map((t) => `<button class="hb-chip" data-act="task" data-arg="${esc(t.id)}" aria-pressed="${taskOn(t)}" title="${esc(t.prompt)}">${esc(taskName(t.id))}</button>`).join("")}</div>`
      : "";
    const orders = { harness: ["Side by side", "Every contender runs at the same time, each starting its next task as soon as its last one is done."], none: ["One at a time", "Slowest, but nothing competes for your computer or rate limits."], all: ["All at once", "Every run starts immediately. Expect rate limits."] };
    const opt = (title, desc, control) => `<div class="hb-opt"><div><b>${title}</b><span class="hb-hint">${desc}</span></div>${control}</div>`;
    const runs = runsPref();
    return `${bar()}<div class="hb-new"><h2>New run</h2><p>Put harnesses and models head to head on the same tasks.</p>
      <section class="hb-sec" style="margin-top:28px"><div class="hb-sechead"><h3>Contenders</h3></div>
        <div class="hb-list">${list.map(contenderRow).join("")}
          <div class="hb-addrow"><span>${list.length ? "Add" : "Who should compete?"}</span>${installed.map((h) => `<button class="hb-add" data-act="c-add" data-arg="${esc(h.id)}">${icon("plus", 12, 2.2)}${esc(label(h.id))}</button>`).join("") || `<span>No harness was found on this computer. Install Codex, Claude Code or another one first.</span>`}</div></div></section>
      <section class="hb-sec"><div class="hb-sechead"><h3>Tasks</h3><span class="gap"></span>${seg("scope", scope, [["quick", "Quick", quick.length], ["full", "Everything", c.tasks.length], ...(scope === "custom" ? [["custom", "Custom", on.length]] : [])], "How many tasks")}</div>
        <div class="hb-tiles">${suites().map(tile).join("")}</div>${chips}</section>
      <section class="hb-sec"><div class="hb-sechead"><h3>Settings</h3></div><div class="hb-list">
        ${opt("Repeat each task", "Models vary from run to run. Three or more gives a steadier result.", `<div class="hb-step"><button data-act="runs" data-arg="-1" ${runs <= 1 ? "disabled" : ""} aria-label="Fewer runs">${icon("minus", 13, 2.2)}</button><output aria-label="Runs per task">${runs}</output><button data-act="runs" data-arg="1" ${runs >= 20 ? "disabled" : ""} aria-label="More runs">${icon("plus", 13, 2.2)}</button></div>`)}
        ${opt("Order", orders[orderPref()][1], seg("parallel", orderPref(), Object.entries(orders).map(([id, [t]]) => [id, t]), "Order"))}
        ${opt("Give up after", "Stops a run that takes longer; it counts as failed.", `<select class="hb-field" data-set="timeout" aria-label="Time limit per run">${[...new Set([300, 600, 900, 1800, 3600, timeoutPref()])].sort((a, b) => a - b).map((s) => `<option value="${s}" ${s === timeoutPref() ? "selected" : ""}>${s % 60 ? `${s} seconds` : `${s / 60} minutes`}</option>`).join("")}</select>`)}
        ${opt("Clean setup", "Leaves out your own skills, MCP servers, plugins, hooks and instructions, which add tokens to every run. Works with Claude Code, Codex, pi and WinferCode; the others run as they are.", `<input type="checkbox" class="hb-switch" data-set="clean" aria-label="Clean setup" ${cleanPref() ? "checked" : ""} />`)}
        ${opt("Keep work folders", "To look at the files each contender left behind.", `<input type="checkbox" class="hb-switch" data-set="keep" aria-label="Keep work folders" ${prefs().keep ? "checked" : ""} />`)}
        ${opt("Self-test", "Makes sure the checks can be trusted: reference solutions must pass and doing nothing must fail. No AI, no tokens.", `<button class="hb-btn" data-act="selftest">Run self-test</button>`)}</div></section>
      <div class="hb-launch"></div></div>`;
  }

  /** The bar that starts the run. Apart from the page, as it follows a run going meanwhile, which
   * must not redraw a form someone is typing in. */
  function launchBar() {
    const c = state.catalog;
    const who = picks();
    const on = c.tasks.filter(taskOn);
    const runs = runsPref();
    const total = who.length * on.length * runs;
    const past = Object.entries(state.saved).filter(([f]) => f !== liveFile() && !isSelfTest(f)).flatMap(([, rs]) => rs ?? []).map((r) => withEstimatedCost(r, c.prices));
    const guess = total ? estimateRun(past, who, on.map((t) => t.id), { runs, parallel: orderPref() }) : null;
    const summary = state.running
      ? "Another run is still going"
      : !who.length ? "Add a contender to start" : !on.length ? "Pick at least one task" : `${plural(who.length, "contender")} × ${plural(on.length, "task")}${runs > 1 ? ` × ${runs}` : ""}${guess ? ` · about ${rough(guess.seconds)}${guess.cost ? ` and $${guess.cost < 1 ? guess.cost.toFixed(2) : Math.round(guess.cost * 10) / 10}` : ""}` : ""}`;
    return `<div><div class="n">${plural(total, "run")}</div><div class="hb-hint">${summary}</div></div>
      <button class="hb-btn ink lg" data-act="start" ${!total || state.running || state.starting ? "disabled" : ""}>${state.starting ? "Starting…" : "Start run"}</button>`;
  }

  // ---- charts (hand-built SVG at the real pixel width, so text stays legible at any size) ----

  /** A trade-off scatter (see TRADEOFFS): one dot per contender, both axes from zero. */
  function scatter(W) {
    const all = keys();
    const c = paint(all);
    const usable = summarize(shown(), state.catalog.prices).filter((r) => r.runs > 0);
    const mode = tradeoffMode(usable, prefs().tradeoff);
    const rows = usable.filter(mode.has);
    if (!rows.length) return "";
    const [left, right, top, bottom, H] = [46, 14, 14, 38, 290];
    const vx = (r) => r[mode.x.key];
    const vy = (r) => r[mode.y.key];
    const xs = niceScale(Math.max(...rows.map(vx)));
    const ys = mode.y.max ? { max: mode.y.max, step: mode.y.max / 4 } : niceScale(Math.max(...rows.map(vy)));
    const x = (v) => left + ((W - left - right) * v) / xs.max;
    const y = (v) => H - bottom - ((H - top - bottom) * v) / ys.max;
    let svg = `<svg viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" role="img" aria-label="${esc(mode.title)}">`;
    for (let v = 0; v <= ys.max + 1e-9; v += ys.step) {
      svg += `<line class="${v ? "grid" : "axis"}" x1="${left}" x2="${W - right}" y1="${y(v)}" y2="${y(v)}"/><text x="${left - 10}" y="${y(v) + 4}" text-anchor="end">${esc(mode.y.fmt(v))}</text>`;
    }
    for (let v = 0; v <= xs.max + 1e-9; v += xs.step) svg += `<text x="${x(v)}" y="${H - bottom + 17}" text-anchor="${v >= xs.max - 1e-9 ? "end" : "middle"}">${esc(mode.x.fmt(v))}</text>`;
    svg += `<text x="${W - right}" y="${H - 3}" text-anchor="end">${esc(mode.x.label)}</text><text x="${left + 8}" y="${top + 13}">${esc(mode.y.label)}</text>`;
    // The goal corner: bottom-left, or top-left when higher is better (below the axis title).
    svg += `<text x="${left + 8}" y="${mode.top ? top + 30 : y(0) - 9}">${esc(mode.hint)}</text>`;
    // Direct labels, nudged below any label they would cross.
    const placed = [];
    for (const r of rows) {
      const [cx, cy] = [x(vx(r)), y(vy(r))];
      const name = nameOf(r.key, all);
      const wide = name.length * 6.1;
      const flip = cx + 12 + wide > W - 4;
      const x0 = flip ? cx - 12 - wide : cx + 12;
      let ly = cy + 4;
      while (placed.some((p) => Math.abs(p.y - ly) < 14 && x0 < p.x1 && x0 + wide > p.x0)) ly += 14;
      placed.push({ x0, x1: x0 + wide, y: ly });
      const tipText = `${name}\n${r.passed} of ${r.runs} passed\n${mode.x.fmt(vx(r))} · ${mode.y.fmt(vy(r))}`;
      svg += `<circle cx="${cx}" cy="${cy}" r="6" style="fill:${c.color(r.key)};stroke:var(--color-panel);stroke-width:2"/><text class="ink" x="${flip ? cx - 12 : cx + 12}" y="${ly}" text-anchor="${flip ? "end" : "start"}">${esc(name)}</text><circle class="hit" cx="${cx}" cy="${cy}" r="15" data-tip="${esc(tipText)}"/>`;
    }
    return `${svg}</svg>`;
  }

  /** Lanes over wall-clock time: each run is a bar from its start to its end. */
  function timeline(W) {
    const now = Date.now() / 1000;
    const all = keys();
    const c = paint(all);
    const runs = [
      ...shown().filter((r) => r.started).map((r) => ({ ...r, end: r.started + r.seconds, live: false })),
      ...(isLive() ? runningJobs(state.progress) : []).map((j) => ({ ...j, started: j.since, end: now, live: true })),
    ];
    if (!runs.length) return `<p class="hb-hint">Nothing has run yet.</p>`;
    const names = all.map((k) => nameOf(k, all));
    const t0 = Math.min(...runs.map((r) => r.started));
    const span = Math.max(10, Math.max(...runs.map((r) => r.end)) - t0);
    const step = timeStep(span, Math.max(2, Math.min(7, Math.floor(W / 130))));
    const [right, band, tall, top] = [12, 38, 20, 4];
    // Names beside the lanes, or above them where there's no room.
    const beside = W > 560;
    const left = beside ? Math.min(W * 0.3, 20 + 6.4 * Math.max(...names.map((n) => n.length))) : 0;
    const lane = beside ? band : band + 18;
    const x = (t) => left + ((W - left - right) * (t - t0)) / span;
    const h = top + all.length * lane + 24;
    let svg = `<svg viewBox="0 0 ${W} ${h}" width="${W}" height="${h}" role="img" aria-label="When each run started and ended"><defs><pattern id="hb-hatch" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect width="6" height="6" style="fill:var(--color-panel)"/><line x1="0" y1="0" x2="0" y2="6" style="stroke:var(--color-danger);stroke-width:2.5"/></pattern></defs>`;
    for (let v = 0; v <= span; v += step) {
      const at = x(t0 + v);
      svg += `<line class="grid" x1="${at}" x2="${at}" y1="${top}" y2="${h - 22}"/><text x="${at}" y="${h - 5}" text-anchor="${v === 0 && !beside ? "start" : at > W - 24 ? "end" : "middle"}">${esc(tickTime(v))}</text>`;
    }
    all.forEach((key, i) => {
      const y = top + i * lane + (beside ? (band - tall) / 2 : 22);
      svg += beside ? `<text class="ink" x="${left - 14}" y="${y + tall / 2 + 4}" text-anchor="end">${esc(names[i])}</text>` : `<text class="ink" x="0" y="${y - 6}">${esc(names[i])}</text>`;
      for (const r of runs.filter((r) => keyOf(r) === key)) {
        const x0 = x(r.started) + 1;
        const w = Math.max(3, x(r.end) - x(r.started) - 2); // 2px gap between back-to-back runs
        const solid = r.live || good(r);
        const text = r.live
          ? `${names[i]} · ${taskName(r.task)}\nRunning for ${secs(now - r.started)}`
          : `${names[i]} · ${taskName(r.task)}\n${r.error ? `Harness error after ${secs(r.seconds)}, not counted` : `${r.pass ? "Passed" : r.timed_out ? "Timed out" : "Failed"} in ${secs(r.seconds)}`}${r.input > 0 ? `\n${tokens(r.input - r.cached)} new input tokens, ${tokens(r.output)} output` : ""}`;
        const look = solid ? `fill:${c.color(key)}` : r.error ? "fill:transparent;stroke:var(--color-warning);stroke-dasharray:3 2" : "fill:url(#hb-hatch);stroke:var(--color-danger)";
        svg += `<rect x="${x0}" y="${y}" width="${w}" height="${tall}" rx="4" style="${look}" ${r.live ? `class="hb-pulse"` : ""}/>`;
        if (solid && w > taskName(r.task).length * 5.7 + 14) svg += `<text x="${x0 + 7}" y="${y + tall / 2 + 4}" style="font-size:10.5px;fill:${c.ink(key)}">${esc(taskName(r.task))}</text>`;
        svg += `<rect class="hit" x="${x0}" y="${y - 6}" width="${w}" height="${tall + 12}" data-tip="${esc(text)}" ${r.live ? "" : `data-act="show-task" data-arg="${esc(r.task)}" style="cursor:pointer"`}/>`;
      }
    });
    return `${svg}</svg>`;
  }

  const CHARTS = { scatter, timeline };
  function drawCharts() {
    for (const el of root?.querySelectorAll("[data-draw]") ?? []) if (el.clientWidth) patch(el, CHARTS[el.dataset.draw](el.clientWidth));
  }

  // ---- rendering ----

  const drawn = new WeakMap(); // element → the HTML it shows
  /** Replaces an element's content only when it changed, so scrolling, typing and open menus survive polling. */
  function patch(el, html) {
    if (!el || drawn.get(el) === html) return false;
    el.innerHTML = html;
    drawn.set(el, html);
    return true;
  }

  /** A selector for the focused control, to find it again after its part of the page was redrawn. */
  function focusOf() {
    const d = root.contains(document.activeElement) ? document.activeElement.dataset : null;
    const at = (names) => names.filter((n) => d[n] != null).map((n) => `[data-${n}=${JSON.stringify(d[n])}]`).join("");
    return d ? at(d.focus != null ? ["focus"] : d.act != null ? ["act", "arg"] : d.set != null ? ["set", "arg"] : []) : "";
  }

  let pressed = false; // a button is held down
  let missed = false; // a render waited for it

  function render() {
    if (!root) return;
    const app = root.querySelector(".hb-app");
    const [side, main] = [app.querySelector(".hb-rail"), app.querySelector(".hb-main")];
    app.classList.toggle("rail", state.rail);
    if (state.error) return void patch(main, `<div class="hb-blank"><h2>The bench can't start</h2><p>${esc(state.error)}</p><button class="hb-btn" data-act="reload">Try again</button></div>`);
    if (!state.catalog || !state.loaded) return void patch(main, `<div class="hb-blank"><p>Loading…</p></div>`);
    const focus = focusOf();
    const caret = document.activeElement?.selectionStart;
    const lists = () => [side.querySelector(".hb-runlist"), main];
    const at = lists().map((e) => e?.scrollTop ?? 0);
    // Not while a button is held (its click would be lost) or a model is being picked.
    if (pressed) return void (missed = true);
    const changed = [patch(side, rail()), !picker && patch(main, state.page === "new" ? newPage() : runPage())].some(Boolean);
    if (state.page === "new") patch(main.querySelector(".hb-launch"), launchBar());
    drawCharts();
    if (!changed) return;
    lists().forEach((e, i) => e && (e.scrollTop = at[i]));
    if (!focus || root.contains(document.activeElement)) return;
    const back = root.querySelector(focus);
    back?.focus({ preventScroll: true });
    if (caret != null) back?.setSelectionRange?.(caret, caret);
  }

  /** Opens another view, from its top. */
  function go(page, tab = state.tab) {
    state.page = page;
    state.tab = tab;
    state.rail = false;
    render();
    const main = root?.querySelector(".hb-main");
    if (main) main.scrollTop = 0;
  }

  // ---- events: controls name what they do in data-act (clicks) or data-set (changes) ----

  const editLineup = (i, change) => setLineup(lineup().map((c, k) => (k === Number(i) ? { ...c, ...change } : c)));

  const ACTIONS = {
    reload: () => {
      state.error = null;
      loadCatalog();
      loadHistory();
    },
    rail: () => (state.rail = !state.rail),
    new: () => go("new"),
    start: () => void start(),
    selftest: () => void start(true),
    stop: () => void stop(),
    again: () => again(),
    reveal: () => void api.revealFile(state.viewing),
    "reveal-dir": (path) => void api.revealFile(path),
    tab: (id) => go("run", id),
    "open-run": (file) => void view(file).then(() => go("run")),
    "delete-run": (file) => void deleteRuns([file]),
    "select-on": () => (state.selecting = true),
    "select-off": () => {
      state.selecting = false;
      state.selected.clear();
    },
    "pick-run": (file) => state.selected.delete(file) || state.selected.add(file),
    "pick-all": () => (state.selected = new Set(state.history.filter((f) => f !== liveFile()))),
    "delete-picked": () => void deleteRuns([...state.selected]),
    sort: (id) => {
      const high = !!COLUMNS.find((c) => c.id === id)?.high;
      // The best first; again for the other way round.
      state.sort = state.sort.id === id ? { id, up: !state.sort.up } : { id, up: !high };
    },
    preset: (id) => {
      setPrefs({ weights: { ...PRESETS[id].weights } });
      state.sort = { id: "score", up: false };
    },
    tune: () => setPrefs({ weightsOpen: !prefs().weightsOpen }),
    filter: (id) => (state.filter = id),
    failed: () => {
      state.filter = "failed";
      go("run", "tasks");
    },
    "toggle-task": (id) => state.open.delete(id) || state.open.add(id),
    "show-task": (id) => {
      state.filter = "all";
      state.open.add(id);
      go("run", "tasks");
      root.querySelector(`[data-task=${JSON.stringify(id)}]`)?.scrollIntoView({ block: "center" });
    },
    "c-add": (harness) => {
      // On a model it isn't in the lineup with yet, when there is one.
      const h = harnessOf(harness);
      const used = lineup().filter((c) => c.harness === harness).map((c) => resolved(c).model);
      const free = [h?.model, ...(h?.models ?? [])].find((m) => m && !used.includes(m)) ?? "";
      setLineup([...lineup(), { harness, model: free === h?.model ? "" : free, effort: "" }]);
    },
    "c-copy": (i) => setLineup(lineup().flatMap((c, k) => (k === Number(i) ? [c, { ...c }] : [c]))),
    "c-drop": (i) => setLineup(lineup().filter((_, k) => k !== Number(i))),
    scope: (id) => {
      const quick = quickTasks(state.catalog.tasks);
      if (id !== "custom") setTasks((t) => id === "full" || quick.includes(t.id));
    },
    "suite-all": (id) => {
      const ts = state.catalog.tasks.filter((t) => taskSuite(t) === id);
      const on = !ts.every(taskOn);
      setTasks((t) => (taskSuite(t) === id ? on : taskOn(t)));
    },
    "pick-tasks": (id) => (state.picking = state.picking === id ? null : id),
    task: (id) => setTasks((t) => (t.id === id ? !taskOn(t) : taskOn(t))),
    runs: (by) => setPrefs({ runs: Math.max(1, Math.min(20, runsPref() + Number(by))) }),
    parallel: (id) => setPrefs({ parallel: id }),
  };

  const SETTERS = {
    suite: (v) => (state.suite = v),
    tradeoff: (v) => setPrefs({ tradeoff: v }),
    weight: (v, id) => setPrefs({ weights: { ...weights(), [id]: Number(v) } }),
    timeout: (v) => setPrefs({ timeout: Number(v) }),
    keep: (_, __, el) => setPrefs({ keep: el.checked }),
    clean: (_, __, el) => setPrefs({ clean: el.checked }),
    "c-harness": (id, i) => editLineup(i, { harness: id, model: "", effort: "" }),
    // The default is kept as "none picked", so it follows what the harness offers.
    "c-model": (v, i) => editLineup(i, { model: v.trim() === harnessOf(lineup()[i]?.harness)?.model ? "" : v.trim() }),
    "c-effort": (v, i) => editLineup(i, { effort: v }),
  };

  function onPress(e) {
    pressed = !!e.target.closest?.("[data-act]");
  }

  /** After the click that follows a release. */
  function onRelease() {
    setTimeout(() => {
      pressed = false;
      if (missed) render();
      missed = false;
    });
  }

  function onBlur(e) {
    if (e.target !== picker?.input) return;
    closePicker();
    render();
  }

  function onClick(e) {
    pressed = false;
    const option = e.target.closest?.("[data-model]");
    if (option) return pickModel(option.dataset.model);
    if (e.target.dataset?.set === "c-model") {
      if (!picker) {
        openPicker(e.target);
        e.target.select();
      }
      return;
    }
    if (e.target === root?.querySelector(".hb-shade")) state.rail = false;
    else {
      const el = e.target.closest?.("[data-act]");
      if (!el || el.disabled) return;
      ACTIONS[el.dataset.act]?.(el.dataset.arg);
    }
    render();
  }

  function onChange(e) {
    const el = e.target.closest?.("[data-set]");
    if (!el) return;
    SETTERS[el.dataset.set]?.(el.value, el.dataset.arg, el);
    render();
  }

  /** While a weight is dragged only its own number follows; the standings follow on release. */
  function onInput(e) {
    if (e.target.dataset?.set === "c-model") return openPicker(e.target, e.target.value);
    if (e.target.dataset?.set !== "weight") return;
    e.target.style.setProperty("--v", e.target.value);
    e.target.closest("label").querySelector("b").textContent = e.target.value;
  }

  function onKey(e) {
    if (e.target.dataset?.set === "c-model" && pickerKey(e)) return;
    if (e.key !== "Escape" || !(state.rail || state.selecting)) return;
    if (state.rail) state.rail = false;
    else ACTIONS["select-off"]();
    render();
  }

  function onHover(e) {
    if (!tip) return;
    const target = e.type === "mouseleave" ? null : e.target?.closest?.("[data-tip]");
    tip.classList.toggle("on", !!target);
    if (!target) return;
    if (tip.textContent !== target.dataset.tip) tip.textContent = target.dataset.tip;
    tip.style.left = `${Math.min(e.clientX + 14, window.innerWidth - tip.offsetWidth - 8)}px`;
    tip.style.top = `${Math.min(e.clientY + 14, window.innerHeight - tip.offsetHeight - 8)}px`;
  }

  /** Takes up a run still going from before (the page was closed or winfer reloaded). */
  async function reattach() {
    const s = await api.readFile(status).then(JSON.parse).catch(() => null);
    const jobs = runningJobs(s);
    if (!jobs.length || s.finished || Date.now() / 1000 - Math.min(...jobs.map((j) => j.since)) >= 3600) return;
    // Status files hold the runner's pid; older ones are found by their log name.
    const pid = Number(s.pid ? ((await runPy(["--alive", String(s.pid)])).includes("yes") ? s.pid : 0) : (await runPy(["--find", fileOf(s.log)])).trim());
    if (!pid || state.running) return;
    const usage = await api.readFile(usageFile(s.log)).then(JSON.parse).catch(() => null);
    const saved = await readResults(s.log).catch(() => []);
    state.saved[fileOf(s.log)] = saved;
    state.running = { pid, log: s.log, usage, started: Math.min(...jobs.map((j) => j.since), ...saved.map((r) => r.started).filter(Boolean)) };
    state.progress = s;
    await view(fileOf(s.log));
    state.page = "run";
    poll();
  }

  const unregister = api.registerPage({
    id: "bench",
    title: "winfer bench",
    icon: "gauge",
    mount(el) {
      root = el;
      el.innerHTML = `<style>${STYLE}</style><div class="hb"><div class="hb-app"><aside class="hb-rail"></aside><div class="hb-shade"></div><main class="hb-main"></main></div></div>`;
      tip = document.createElement("div");
      tip.className = "hb-tip";
      tip.setAttribute("role", "tooltip");
      document.body.appendChild(tip);
      const events = { click: onClick, change: onChange, input: onInput, keydown: onKey, focusout: onBlur, pointerdown: onPress, mousemove: onHover, mouseleave: onHover };
      for (const [name, fn] of Object.entries(events)) el.addEventListener(name, fn);
      window.addEventListener("pointerup", onRelease);
      window.addEventListener("pointercancel", onRelease);
      el.querySelector(".hb-main").addEventListener("scroll", closePicker);
      const resize = new ResizeObserver(() => {
        closePicker();
        drawCharts();
      });
      resize.observe(el.querySelector(".hb-main"));
      render();
      loadCatalog();
      loadHistory();
      reattach().catch(() => {});
      // A run is followed with the page closed too (usage readings, the finish toast).
      return () => {
        resize.disconnect();
        closePicker();
        window.removeEventListener("pointerup", onRelease);
        window.removeEventListener("pointercancel", onRelease);
        for (const [name, fn] of Object.entries(events)) el.removeEventListener(name, fn);
        tip?.remove();
        tip = root = null;
      };
    },
  });
  return () => {
    clearTimeout(timer);
    state.running = null; // ends a poll under way; the next start takes the run up again
    unregister();
  };
}
