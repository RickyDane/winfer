import { describe, expect, it } from "vitest";
import catalog from "./bench/harnesses.json";
import {
  variantOf, clock, TRADEOFFS, tradeoffMode, scoreRows, PRESETS, isLimitError, planOf, quoteArg, trackUsage, usageRows, suiteMatrix,
  suiteOf, suitesIn, summarize, taskName, withEstimatedCost, secs, timeStep, tickTime, withOneWinfer, laneOf, partsOf, findModels,
  coldStart, steadyInputs, keyOf, sortKeys, colorSlots, contenderName, runTitle, verdict, estimateRun, quickTasks, runDate, dayGroup, runStamp,
} from "./index.js";

const run = (patch = {}) => ({
  harness: "codex", model: "gpt-6.1-sol", task: "01-bugfix", pass: true,
  seconds: 10, input: 1_000_000, cached: 500_000, output: 100_000, tools: 3,
  cost: null, ...patch,
});

describe("API cost estimates", () => {
  it("prices cached tokens separately, including provider-prefixed models", () => {
    const saved = run({ model: "openai/gpt-6.1-sol" });
    expect(withEstimatedCost(saved, catalog._prices)).toMatchObject({ cost: 2.05, cost_estimated: true });
    expect(saved.cost).toBeNull();
  });

  it("preserves reported costs, including zero and stored estimates", () => {
    for (const cost of [0, 0.123]) {
      const reported = run({ cost });
      expect(withEstimatedCost(reported, catalog._prices)).toBe(reported);
    }
    const estimated = run({ cost: 7, cost_estimated: true });
    expect(withEstimatedCost(estimated, catalog._prices)).toBe(estimated);
  });

  it("leaves unknown models, floating aliases and absent usage unpriced", () => {
    for (const saved of [run({ model: "unknown" }), run({ model: "sonnet" }), run({ input: 0, cached: 0, output: 0 })]) {
      expect(withEstimatedCost(saved, catalog._prices)).toBe(saved);
    }
    expect(withEstimatedCost(run()).cost).toBeNull();
  });

  it("marks mixed totals as estimated and excludes harness errors", () => {
    const results = [run(), run({ cost: 1 }), run({ error: "rate limited", cost: 100 })];
    expect(summarize(results, catalog._prices)[0]).toMatchObject({
      cost: 3.05, costEstimated: true, costPartial: false, runs: 2, errors: 1,
    });
  });

  it("flags partial coverage without treating unknown usage as free", () => {
    const results = [run({ cost: 1 }), run({ input: 0, cached: 0, output: 0 })];
    expect(summarize(results, catalog._prices)[0]).toMatchObject({ cost: 1, costEstimated: false, costPartial: true });
    expect(summarize([run({ model: "unknown" })], catalog._prices)[0].cost).toBeNull();
  });
});

describe("suites", () => {
  const catalog = {
    suites: [{ id: "coding" }, { id: "understanding" }, { id: "research" }, { id: "discipline" }],
    tasks: [{ id: "01-bugfix", suite: "coding" }, { id: "04-question", suite: "understanding" }, { id: "r01-docs", suite: "research" }],
  };

  it("strips number prefixes from task ids", () => {
    expect(taskName("01-bugfix")).toBe("bugfix");
    expect(taskName("u03-data-flow")).toBe("data-flow");
    expect(taskName("plain")).toBe("plain");
  });

  it("takes a result's suite from the result, then the catalog, else coding", () => {
    expect(suiteOf({ task: "01-bugfix", suite: "discipline" }, catalog.tasks)).toBe("discipline");
    // Runs saved before suites have no suite field; a moved task follows the catalog.
    expect(suiteOf({ task: "04-question" }, catalog.tasks)).toBe("understanding");
    expect(suiteOf({ task: "99-gone" }, catalog.tasks)).toBe("coding");
  });

  it("orders suites like the catalog", () => {
    const rs = [run({ task: "r01-docs" }), run({ task: "04-question" }), run({ suite: "zeta" }), run()];
    expect(suitesIn(rs, catalog)).toEqual(["coding", "understanding", "research", "zeta"]);
  });

  it("counts passes per harness and suite without harness errors", () => {
    const rs = [
      run(), run({ pass: false }), run({ task: "04-question" }),
      run({ task: "04-question", error: "rate limited" }),
      run({ harness: "pi", task: "r01-docs", pass: false }),
    ];
    const m = suiteMatrix(rs, catalog);
    expect(m.suites).toEqual(["coding", "understanding", "research"]);
    const codex = m.rows.find((r) => r.harness === "codex");
    expect(codex.cells).toEqual({ coding: { passed: 1, runs: 2 }, understanding: { passed: 1, runs: 1 } });
    expect(m.rows.find((r) => r.harness === "pi").cells).toEqual({ research: { passed: 0, runs: 1 } });
  });
});

describe("plan usage over a run", () => {
  const snap = (at, used, resetsAt = 10_000) => [{ provider: "codex", at, windows: [{ kind: "session", label: "5-hour", usedPercent: used, resetsAt }] }];

  it("maps harnesses to the plans whose limits they use", () => {
    const plan = (harness, model = "") => planOf({ harness, model });
    expect([plan("codex"), plan("winfer", "codex/gpt-6.1-sol"), plan("winfer", "chatgpt/gpt-6.1-sol")]).toEqual(["codex", "codex", "codex"]);
    expect([plan("claude"), plan("winfer", "claude/sonnet")]).toEqual(["claude", "claude"]);
    expect([plan("pi"), plan("winfer", "local/qwen"), plan("winfer")]).toEqual([null, null, null]);
  });

  it("keeps the first and latest reading and when the limit ran out", () => {
    let rec = trackUsage(null, snap(1000, 40));
    rec = trackUsage(rec, snap(2000, 90));
    rec = trackUsage(rec, snap(3000, 100));
    rec = trackUsage(rec, snap(4000, 100));
    rec = trackUsage(rec, snap(3500, 10)); // stale cached reading: ignored
    expect(rec.plans.codex.session).toMatchObject({ start: 40, startAt: 1000, end: 100, endAt: 4000, outAt: 3000, okAt: 2000, outAtStart: false, reset: false });
  });

  it("flags limits already out at the start and windows that reset", () => {
    expect(trackUsage(null, snap(1000, 100)).plans.codex.session).toMatchObject({ outAt: 1000, outAtStart: true });
    const rec = trackUsage(trackUsage(null, snap(1000, 70, 5000)), snap(6000, 5, 9000));
    expect(rec.plans.codex.session).toMatchObject({ start: 70, end: 5, reset: true, outAt: null });
  });

  it("adds the first limit error of a harness, ignoring guessed ones", () => {
    const rec = trackUsage(null, snap(1000, 50));
    const results = [
      run({ harness: "codex", started: 20, seconds: 5, error: "You've hit your usage limit." }),
      run({ harness: "winfer", model: "chatgpt/gpt-6.1-sol", started: 10, seconds: 2, error: "429 Too Many Requests" }),
      run({ harness: "claude", started: 5, seconds: 1, error: "The harness exited within seconds without doing anything (likely a rate limit or crash)." }),
    ];
    expect(isLimitError(results[2].error)).toBe(false);
    expect(usageRows(rec, results)).toEqual([expect.objectContaining({ provider: "codex", kind: "session", limitErrorAt: 12_000 })]);
    expect(usageRows(null, results.slice(0, 1))).toEqual([{ provider: "codex", kind: null, label: null, limitErrorAt: 25_000 }]);
  });

  it("formats times with the date only when not today", () => {
    const now = new Date(2026, 9, 17, 18, 0).getTime();
    expect(clock(new Date(2026, 9, 17, 9, 5).getTime(), now)).toBe("09:05");
    expect(clock(new Date(2026, 9, 16, 23, 59).getTime(), now)).toBe("16 Oct, 23:59");
  });
});

describe("shell quoting for run.py arguments", () => {
  it("single-quotes for sh, escaping quotes", () => {
    expect(quoteArg("/a b/it's.jsonl", false)).toBe(`'/a b/it'\\''s.jsonl'`);
  });

  it("double-quotes for cmd.exe, dropping quotes and keeping a trailing backslash literal", () => {
    expect(quoteArg("C:\\Users\\me\\harness bench", true)).toBe(`"C:\\Users\\me\\harness bench"`);
    expect(quoteArg('C:\\dir\\', true)).toBe(`"C:\\dir\\\\"`);
    expect(quoteArg('codex="x"', true)).toBe(`"codex=x"`);
  });
});

describe("output tokens", () => {
  it("summarizes the median output and scores it like input", () => {
    const lean = summarize([run({ output: 1000 }), run({ output: 3000 })])[0];
    expect(lean.output).toBe(2000);
    const chatty = { ...lean, key: "x", harness: "claude", output: 20_000 };
    const ranked = scoreRows([chatty, lean], { output: 1 });
    expect(ranked[0].harness).toBe("codex");
    expect(ranked[1].parts.output).toBeCloseTo((2001 / 20_001) * 100);
    expect(PRESETS.balanced.weights.output).toBeGreaterThan(0);
  });

  it("gives no output points to a harness without token counts", () => {
    const none = summarize([run({ input: 0, cached: 0, output: 0 })])[0];
    expect(none.hasTokens).toBe(false);
    expect(scoreRows([none], { output: 1 })[0].parts.output).toBe(0);
  });
});

describe("cold starts", () => {
  const start = (model, first_cached, patch = {}) =>
    run({ harness: "winfer", model, input: 60_000, cached: 47_000 + first_cached, first_input: 13_000, first_cached, ...patch });

  it("tells them by the first request, and says nothing without one", () => {
    expect(coldStart(start("codex/a", 0))).toBe(true);
    expect(coldStart(start("codex/a", 10_000))).toBe(false);
    expect(coldStart(run())).toBeNull();
    expect(coldStart(run({ first_input: null, first_cached: null }))).toBeNull();
  });

  it("gives a cold run what warm ones found cached", () => {
    const steady = (rs) => [...steadyInputs(rs).values()];
    expect(steady([start("codex/a", 0), start("codex/a", 10_000)])).toEqual([3_000, 3_000]);
    // All cold: the provider's other models tell; another provider's don't.
    expect(steady([start("codex/a", 0), start("codex/b", 10_000)])).toEqual([3_000, 3_000]);
    expect(steady([start("codex/a", 0), start("claude/b", 10_000)])).toEqual([13_000, 3_000]);
    // A failed harness tells nothing, and never more than the first request is taken off.
    expect(steady([start("codex/a", 0), start("codex/a", 10_000, { error: "429" })])[0]).toBe(13_000);
    expect(steady([start("codex/a", 0), start("codex/a", 40_000, { first_input: 50_000, input: 90_000 })])[0]).toBe(0);
  });

  it("shows the real new input and hit rate but scores without cold starts", () => {
    const rows = summarize([start("codex/a", 0), start("codex/a", 0), start("codex/a", 10_000), ...[1, 2, 3].map(() => start("codex/b", 10_000))]);
    expect(rows[0]).toMatchObject({ uncached: 13_000, steadyInput: 3_000, cold: 2, starts: 3 });
    expect(rows[0].cacheHit).toBeCloseTo(151 / 180);
    const [a, b] = scoreRows(rows, PRESETS.balanced.weights);
    expect(a.score).toBeCloseTo(b.score);
    expect(summarize([run()])[0]).toMatchObject({ cacheHit: 0.5, cold: 0, starts: 0, uncached: 500_000, steadyInput: 500_000 });
    expect(summarize([run({ input: 0, cached: 0 })])[0].cacheHit).toBeNull();
  });
});

describe("reasoning effort", () => {
  it("labels runs with their effort and keeps efforts apart", () => {
    expect(variantOf(run())).toBe("gpt-6.1-sol");
    expect(variantOf(run({ effort: "high" }))).toBe("gpt-6.1-sol · high");
    expect(variantOf({ effort: "high" })).toBe("high");
    const rows = summarize([run({ effort: "high", output: 9000 }), run({ effort: "low", output: 1000 }), run()]);
    expect(rows.map((r) => r.model)).toEqual(["gpt-6.1-sol · high", "gpt-6.1-sol · low", "gpt-6.1-sol"]);
    expect(rows[0].output).toBe(9000);
  });

  it("still prices runs by their model", () => {
    expect(summarize([run({ effort: "xhigh" })], catalog._prices)[0].cost).toBeCloseTo(2.05);
  });

  it("splits the suite matrix by effort", () => {
    const results = [run({ effort: "high" }), run({ effort: "low" })];
    expect(suiteMatrix(results).rows.map((r) => r.model)).toEqual(["gpt-6.1-sol · high", "gpt-6.1-sol · low"]);
  });
});

describe("trade-off charts", () => {
  it("summarizes the median cost of one run and the pass rate", () => {
    const [row] = summarize([run({ cost: 1 }), run({ cost: 3, pass: false }), run({ cost: 0.5 }), run({ error: "rate limit" })]);
    expect(row.runCost).toBe(1);
    expect(row.passRate).toBeCloseTo(2 / 3);
    expect(summarize([run()])[0].runCost).toBeNull();
    expect(summarize([run({ error: "x" })])[0].passRate).toBe(0);
  });

  it("keeps the picked mode when it has data, else falls back to one that does", () => {
    const rows = summarize([run()]);
    expect(TRADEOFFS.map((m) => m.id)).toEqual(["input", "output", "tools", "cost", "pass"]);
    expect(tradeoffMode(rows, "output").id).toBe("output");
    expect(tradeoffMode(rows, "cost").id).toBe("input"); // no costs
    expect(tradeoffMode(rows, "nope").id).toBe("input");
    const noTokens = summarize([run({ input: 0, cached: 0, output: 0 })]);
    expect(tradeoffMode(noTokens, "input").id).toBe("tools");
    expect(tradeoffMode(summarize([run({ cost: 0.2 })]), "cost").id).toBe("cost");
  });
});

describe("WinferCode as one harness", () => {
  it("reads the old harness per provider as WinferCode on that provider's model", () => {
    expect(withOneWinfer(run({ harness: "winfer-claude", model: "opus", effort: "high" }))).toMatchObject({ harness: "winfer", model: "claude/opus", effort: "high" });
    expect(withOneWinfer({ harness: "winfer-chatgpt", model: "" }).model).toBe("chatgpt/gpt-6.1-sol");
    for (const r of [run(), { harness: "winfer", model: "claude/opus" }, { harness: "winfer-other", model: "x" }, { task: "01" }]) expect(withOneWinfer(r)).toBe(r);
  });

  it("keeps each provider in its own lane", () => {
    expect(laneOf({ harness: "winfer", model: "claude/opus" })).toBe("winfer/claude");
    expect(laneOf({ harness: "pi", model: "openai/gpt-6.1-sol" })).toBe("pi");
  });

  const winfer = { models: ["claude/sonnet", "agy/claude-opus", "claude/opus", "local/@local/openai/gpt-x", "new/thing"], labels: { "claude/opus": "Claude Opus" }, providers: { claude: { label: "Claude Code" }, agy: { label: "Antigravity" }, local: { label: "Custom API" } } };

  it("groups the models by provider, unknown providers last", () => {
    expect(findModels(winfer).map((g) => [g.label, g.models.map((m) => m.label)])).toEqual([
      ["Claude Code", ["sonnet", "Claude Opus"]],
      ["Antigravity", ["claude-opus"]],
      ["Custom API", ["@local/openai/gpt-x"]],
      ["new", ["thing"]],
    ]);
  });

  it("finds models by every word in the id, name or provider", () => {
    const ids = (query) => findModels(winfer, query).flatMap((g) => g.models.map((m) => m.id));
    expect(ids("opus")).toEqual(["claude/opus", "agy/claude-opus"]);
    expect(ids("opus antigravity")).toEqual(["agy/claude-opus"]);
    expect(ids("GPT custom")).toEqual(["local/@local/openai/gpt-x"]);
    expect(ids("nothing")).toEqual([]);
  });

  it("counts what it leaves out of a long list", () => {
    const models = Array.from({ length: 50 }, (_, i) => `m${i}`);
    expect(findModels({ models }, "", 40)).toEqual([{ label: "", models: expect.any(Array), more: 10 }]);
  });

  it("shows a custom API's models without its address", () => {
    expect(partsOf("winfer|local/@local/openai/gpt-x · high")).toEqual(["winfer", "openai/gpt-x · high"]);
    expect(partsOf("winfer|claude/sonnet")).toEqual(["winfer", "claude/sonnet"]);
    expect(partsOf("codex")).toEqual(["codex", ""]);
  });
});

describe("contenders", () => {
  const order = ["winfer", "codex", "claude"];
  const label = (id) => ({ winfer: "WinferCode", codex: "Codex" })[id] ?? id;

  it("keeps a harness's color across runs and gives its further models their own", () => {
    const alone = colorSlots(["codex|a"], order);
    const many = colorSlots(["codex|a", "codex|b", "winfer|x"], order);
    expect(many["codex|a"]).toBe(alone["codex|a"]);
    expect(new Set(Object.values(many)).size).toBe(3);
    expect(colorSlots(["gone|a"], order)["gone|a"]).toBe(-1);
  });

  it("turns gray past the last color instead of repeating one", () => {
    const slots = Object.values(colorSlots(Array.from({ length: 10 }, (_, i) => `codex|m${i}`), order));
    expect(new Set(slots.filter((s) => s >= 0)).size).toBe(8);
    expect(slots.filter((s) => s === -1)).toHaveLength(2);
  });

  it("names a contender by what tells it apart", () => {
    const keys = ["winfer|claude/sonnet", "codex|a", "codex|b"];
    expect(keys.map((k) => contenderName(k, keys, label))).toEqual(["WinferCode", "Codex a", "Codex b"]);
    expect(contenderName("codex|a", ["codex|a", "codex|b"], label)).toBe("a");
  });

  it("titles a run by who took part", () => {
    expect(runTitle(["codex|a"], label)).toBe("Codex · a");
    expect(runTitle(["winfer|x", "codex|a"], label)).toBe("WinferCode vs Codex");
    expect(runTitle(["codex|a", "codex|b", "codex|c"], label)).toBe("Codex on 3 models");
    expect(runTitle(["winfer|x", "codex|a", "codex|b", "claude|c"], label)).toBe("WinferCode, Codex + 2 more");
    expect(runTitle([])).toBe("Empty run");
  });

  it("orders them by harness, then model", () => {
    expect(sortKeys(["other|z", "codex|b", "codex|a", "winfer|x", "codex|a"], order)).toEqual(["winfer|x", "codex|a", "codex|b", "other|z"]);
  });
});

describe("verdict", () => {
  const judge = (rows) => verdict(scoreRows(summarize(rows, {}), PRESETS.balanced.weights));

  it("says who leads and why", () => {
    const v = judge([run({ seconds: 10 }), run({ harness: "pi", seconds: 20, pass: false })]);
    expect(v).toMatchObject({ leaders: ["codex|gpt-6.1-sol"], tie: false, alone: false });
    expect(v.why).toBe("codex passed 1 of 1 task, pi 0 of 1. codex took 50% less time.");
  });

  it("names both when they are level", () => {
    const v = judge([run(), run({ harness: "pi" })]);
    expect(v.tie).toBe(true);
    expect(v.leaders).toHaveLength(2);
    expect(v.why).toBe("codex and pi both passed 1 of 1 task.");
  });

  it("describes a lone contender, and nothing when nothing ran", () => {
    expect(judge([run()])).toMatchObject({ alone: true, why: "It took a median of 10s and 500.0k new input tokens per run." });
    expect(judge([])).toBeNull();
  });
});

describe("run estimate", () => {
  const past = [
    run({ task: "a", seconds: 10, cost: 1 }), run({ task: "b", seconds: 30, cost: 3 }),
    run({ harness: "winfer", model: "claude/x", task: "a", seconds: 50, cost: 5 }), run({ harness: "winfer", model: "chatgpt/y", task: "a", seconds: 5, cost: 1 }),
    run({ task: "a", seconds: 900, error: "crash" }),
  ];
  const codex = run();
  const winfer = (model) => ({ harness: "winfer", model });

  it("adds up a harness's tasks and takes the longest lane", () => {
    expect(estimateRun(past, [codex], ["a", "b"])).toEqual({ seconds: 40, cost: 4 });
    expect(estimateRun(past, [codex], ["a", "b"], { runs: 2 })).toEqual({ seconds: 80, cost: 8 });
    expect(estimateRun(past, [codex, winfer("claude/x")], ["a"])).toEqual({ seconds: 50, cost: 6 });
    expect(estimateRun(past, [codex, winfer("claude/x")], ["a"], { parallel: "none" }).seconds).toBe(60);
  });

  it("counts contenders on one provider side by side", () => {
    const other = run({ harness: "winfer", model: "claude/y", task: "a", seconds: 30 });
    expect(estimateRun([...past, other], [winfer("claude/x"), winfer("claude/y")], ["a"]).seconds).toBe(50);
  });

  it("falls back to a contender's usual time, and gives up without past results", () => {
    expect(estimateRun(past, [codex], ["new"]).seconds).toBe(20);
    expect(estimateRun(past, [codex, { harness: "pi", model: "m" }], ["a"])).toBeNull();
    expect(estimateRun(past, [], ["a"])).toBeNull();
  });
});

describe("times and dates", () => {
  it("writes durations", () => {
    expect([9.6, 59.7, 119.8, 3600, 8040].map(secs)).toEqual(["10s", "1m 00s", "2m 00s", "1h 00m", "2h 14m"]);
  });

  it("puts time ticks on whole minutes and hours", () => {
    expect([12, 150, 2448, 20_000].map((s) => timeStep(s))).toEqual([2, 30, 600, 3600]);
    expect([0, 45, 600, 5400].map(tickTime)).toEqual(["0", "45s", "10m", "1h 30m"]);
    for (const span of [1, 77, 4000, 500_000]) expect(span / timeStep(span, 5)).toBeLessThanOrEqual(5);
  });

  it("names and reads run files in local time", () => {
    const at = new Date(2026, 9, 17, 9, 5, 3);
    expect(runStamp(at)).toBe("20261017-090503");
    expect(runDate("20261017-090503-selftest.jsonl").getTime()).toBe(at.getTime());
    expect(runDate("20261017-090503.jsonl", [run({ started: 50 }), run({ started: 40 })]).getTime()).toBe(40_000);
    expect(runDate("odd.jsonl")).toBeNull();
  });

  it("groups runs by day", () => {
    const now = new Date(2026, 9, 17, 12);
    const on = (m, d, h = 12, y = 2026) => dayGroup(new Date(y, m, d, h), now);
    expect([on(9, 17, 1), on(9, 16, 23), on(9, 12), on(8, 3), on(8, 3, 12, 2025)]).toEqual(["Today", "Yesterday", "This week", "September", "September 2025"]);
  });

  it("picks a few tasks of every suite", () => {
    const tasks = ["a", "b", "c"].map((id) => ({ id, suite: "coding" })).concat({ id: "r", suite: "research" });
    expect(quickTasks(tasks)).toEqual(["a", "b", "r"]);
  });
});
