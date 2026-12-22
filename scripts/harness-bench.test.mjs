import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { gunzipSync } from "node:zlib";
import { describe, expect, it, vi } from "vitest";
import { PRESETS, activate, parseJsonl, runningJobs, scoreRows, summarize, unevenSetup } from "../plugins/harness-bench/index.js";

const run = (harness, model, pass, seconds, input, cached, cost = null) => ({ task: "01", harness, model, pass, seconds, input, cached, output: 100, tools: 4, cost });

describe("harness bench", () => {
  it("parses runner output, skipping junk lines", () => {
    const rows = parseJsonl('{"task":"01"}\nnot json\n\n{"task":"02"}\n{broken');
    expect(rows.map((r) => r.task)).toEqual(["01", "02"]);
  });

  it("reads running jobs from new (list) and old (object) status files", () => {
    expect(runningJobs({ running: [{ task: "01" }, { task: "02" }] })).toHaveLength(2);
    expect(runningJobs({ running: { task: "01" } })).toEqual([{ task: "01" }]);
    expect(runningJobs({ running: null })).toEqual([]);
    expect(runningJobs(null)).toEqual([]);
  });

  it("leaves harness errors out of medians and pass counts", () => {
    const [row] = summarize([run("codex", "m", true, 20, 9000, 0), { ...run("codex", "m", false, 2, 0, 0), error: "429 rate limited" }]);
    expect(row).toMatchObject({ runs: 1, passed: 1, errors: 1, seconds: 20, input: 9000 });
  });

  it("scores harnesses on all metrics and ranks them", () => {
    const rows = summarize([
      run("a", "m", true, 10, 10_000, 0), // fast, cheap, passes
      run("b", "m", true, 40, 80_000, 20_000), // slow and expensive, passes
      run("c", "m", false, 5, 5_000, 0), // fastest and cheapest, but fails
    ]);
    const ranked = scoreRows(rows, PRESETS.balanced.weights);
    expect(ranked.map((r) => r.harness)).toEqual(["a", "b", "c"]);
    expect(ranked[0].score).toBeGreaterThan(ranked[1].score);
    expect(ranked[0].score).toBeLessThanOrEqual(100);
    // Quality only: both passers tie at 100, the failure scores 0.
    const q = scoreRows(rows, PRESETS.quality.weights);
    expect(q.filter((r) => Math.round(r.score) === 100)).toHaveLength(2);
    expect(q.at(-1).score).toBe(0);
    // Cheapest weighs tokens: the failing but cheapest harness climbs.
    const c = scoreRows(rows, PRESETS.cheap.weights);
    expect(c.find((r) => r.harness === "c").score).toBeGreaterThan(ranked.find((r) => r.harness === "c").score);
  });

  it("gives no token points to a harness without token counts", () => {
    const rows = summarize([run("a", "m", true, 10, 10_000, 0), run("x", "m", true, 10, 0, 0)]);
    const [a, x] = scoreRows(rows, PRESETS.balanced.weights);
    expect(a.harness).toBe("a");
    expect(x.parts.uncached).toBe(0);
  });

  it("splits cache writes from new input where the harness reports them", () => {
    const [claude, old] = summarize([
      { ...run("winfer", "claude/sonnet", true, 10, 100_000, 73_000), cache_write: 26_000 },
      { ...run("winfer", "claude/sonnet", true, 10, 100_000, 73_000), cache_write: null }, // an older winfer
      run("codex", "m", true, 10, 100_000, 98_000),
    ]);
    expect(claude).toMatchObject({ uncached: 27_000, cacheWrite: 26_000 });
    expect(old).toMatchObject({ uncached: 2_000, cacheWrite: null });
  });

  it("names who ran on the user's own setup only when others ran clean", () => {
    const clean = { ...run("codex", "m", true, 10, 100, 0), clean: true };
    const own = { ...run("opencode", "m", true, 10, 100, 0), clean: false };
    expect(unevenSetup(summarize([clean, own]))).toEqual(["opencode|m"]);
    expect(unevenSetup(summarize([clean, { ...clean, clean: false }, { ...clean, harness: "pi" }]))).toEqual(["codex|m"]);
    expect(unevenSetup(summarize([own, { ...own, harness: "pi" }]))).toEqual([]);
  });

  it("summarizes medians per harness and model", () => {
    const rows = summarize([
      run("codex", "gpt-6.1-sol", true, 10, 80_000, 70_000),
      run("codex", "gpt-6.1-sol", false, 30, 60_000, 50_000),
      run("codex", "gpt-6-luna", true, 5, 40_000, 0),
      run("winfer", "chatgpt/gpt-6.1-sol", true, 20, 20_000, 0, 0.5),
    ]);
    const sol = rows.find((r) => r.harness === "codex" && r.model === "gpt-6.1-sol");
    expect(sol).toMatchObject({ runs: 2, passed: 1, seconds: 20, input: 70_000, uncached: 10_000, cost: null });
    expect(rows.find((r) => r.model === "gpt-6-luna").runs).toBe(1);
    expect(rows.find((r) => r.harness === "winfer").cost).toBe(0.5);
  });
});

const files = (dir) =>
  readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
    e.name === "__pycache__" || e.name === ".DS_Store" ? [] : e.isDirectory() ? files(join(dir, e.name)) : [join(dir, e.name)],
  );

/** name → contents of a ustar archive's regular files. */
function untar(buf) {
  const out = {};
  const text = (o, n) => buf.toString("latin1", o, o + n).replace(/\0.*$/s, "");
  for (let o = 0; o + 512 <= buf.length && buf[o]; ) {
    const name = [text(o + 345, 155), text(o, 100)].filter(Boolean).join("/");
    const size = parseInt(text(o + 124, 12).trim() || "0", 8);
    if ("0\0".includes(String.fromCharCode(buf[o + 156]))) out[name] = buf.subarray(o + 512, o + 512 + size).toString("latin1");
    o += 512 + Math.ceil(size / 512) * 512;
  }
  return out;
}

describe("harness bench packaging", () => {
  it("ships suites.tar.gz in sync with plugins-src (run `python3 run.py --pack`)", () => {
    const src = "plugins-src/harness-bench/suites";
    const shipped = untar(gunzipSync(readFileSync("plugins/harness-bench/bench/suites.tar.gz")));
    const sources = Object.fromEntries(files(src).map((f) => [relative(src, f).split("\\").join("/"), readFileSync(f).toString("latin1")]));
    expect(Object.keys(shipped).sort()).toEqual(Object.keys(sources).sort());
    for (const [name, body] of Object.entries(sources)) expect(shipped[name] === body, name).toBe(true);
  });

  it("keeps every store plugin within the installer's 500-file limit", () => {
    for (const id of readdirSync("plugins").filter((d) => statSync(join("plugins", d)).isDirectory())) {
      const shipped = files(join("plugins", id)).filter((f) => !/\/bench\/(results|suites)\//.test(f.split("\\").join("/")));
      expect(shipped.length, id).toBeLessThanOrEqual(500);
    }
  });
});

describe("harness bench page", () => {
  it("keeps following a run after the page was left and opened again", async () => {
    const node = () => ({ classList: { toggle() {} }, style: {}, querySelector: node, querySelectorAll: () => [], contains: () => false, addEventListener() {}, removeEventListener() {}, setAttribute() {}, appendChild() {}, remove() {} });
    vi.useFakeTimers();
    vi.stubGlobal("document", { createElement: node, body: node() });
    vi.stubGlobal("window", { addEventListener() {}, removeEventListener() {} });
    vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
    let page;
    let polls = 0;
    const api = {
      id: "harness-bench",
      dir: "/plugins/harness-bench",
      toast() {},
      registerPage: (spec) => ((page = spec), () => {}),
      vault: { exec: async ({ command }) => ({ code: 0, output: command.includes("--alive") ? "yes" : "3" }) },
      writeFile: async () => {},
      readFile: async (path) => {
        if (!path.endsWith("status.json")) return "";
        polls++;
        return JSON.stringify({ total: 2, done: 0, pid: 7, log: "/data/run.jsonl", running: [{ task: "01", since: Date.now() / 1000 }] });
      },
    };
    const dispose = await activate(api);
    const close = page.mount(node());
    await vi.advanceTimersByTimeAsync(5000);
    close();
    const again = page.mount(node());
    const before = polls;
    await vi.advanceTimersByTimeAsync(5000);
    expect(polls).toBeGreaterThan(before + 1);
    again();
    dispose();
    const after = polls;
    await vi.advanceTimersByTimeAsync(5000);
    expect(polls).toBe(after);
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });
});
