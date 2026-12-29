import { describe, expect, it } from "vitest";
import { depthOf, parseRoute, stepTrail, tabOf } from "./routes";

describe("parseRoute", () => {
  it("maps the five tabs", () => {
    expect(parseRoute("#/")).toEqual({ name: "threads" });
    expect(parseRoute("")).toEqual({ name: "threads" });
    expect(parseRoute("#/start")).toEqual({ name: "start", workspaceId: null });
    expect(parseRoute("#/home")).toEqual({ name: "home", id: undefined });
    expect(parseRoute("#/home/m~home-orch")).toEqual({ name: "home", id: "m~home-orch" });
    expect(parseRoute("#/overview")).toEqual({ name: "overview" });
    expect(parseRoute("#/settings")).toEqual({ name: "settings", page: "main" });
  });
  it("keeps old links working", () => {
    expect(parseRoute("#/new")).toEqual({ name: "start", workspaceId: null });
    expect(parseRoute("#/new/ws%201")).toEqual({ name: "start", workspaceId: "ws 1" });
    expect(parseRoute("#/panel")).toEqual({ name: "overview" });
  });
  it("parses transcripts: the list, a computer's, one of them", () => {
    expect(parseRoute("#/transcripts")).toEqual({ name: "transcripts", machine: null, id: undefined });
    expect(parseRoute("#/transcripts/m%201/t12")).toEqual({ name: "transcripts", machine: "m 1", id: "t12" });
    expect(depthOf(parseRoute("#/transcripts/m/t1"))).toBeGreaterThan(depthOf(parseRoute("#/transcripts/m")));
  });
  it("parses threads, tasks, projects and tools", () => {
    expect(parseRoute("#/pane/m~p%2F1")).toEqual({ name: "pane", id: "m~p/1" });
    expect(parseRoute("#/task/t1/p2")).toEqual({ name: "task", id: "t1", paneId: "p2" });
    expect(parseRoute("#/project/w1")).toEqual({ name: "project", workspaceId: "w1" });
    expect(parseRoute("#/panel/browser/w1")).toEqual({ name: "browser", workspaceId: "w1" });
    expect(parseRoute("#/panel/files/w1/src%2Fa.ts")).toEqual({ name: "files", workspaceId: "w1", path: "src/a.ts" });
    expect(parseRoute("#/panel/terminal/w1/side-terminal-w1")).toEqual({ name: "terminal", workspaceId: "w1", paneId: "side-terminal-w1" });
    expect(parseRoute("#/panel/android")).toEqual({ name: "android", workspaceId: null });
  });
  it("parses settings sub-pages and pairing", () => {
    expect(parseRoute("#/settings/notifications")).toEqual({ name: "settings", page: "notifications" });
    expect(parseRoute("#/settings/machines")).toEqual({ name: "settings", page: "machines" });
    expect(parseRoute("#/settings/machine/abc")).toEqual({ name: "machine", id: "abc" });
    expect(parseRoute("#/settings/connected/a%2Fb")).toEqual({ name: "connected", id: "a/b" });
    expect(parseRoute("#/settings/integrations")).toEqual({ name: "cloud", machine: null });
    expect(parseRoute("#/settings/integrations/m%201/vultr/new")).toEqual({ name: "cloud", machine: "m 1", provider: "vultr", page: "new" });
    expect(parseRoute("#/settings/integrations/m/vultr/server/box%20(4%2F1)")).toEqual({ name: "cloud", machine: "m", provider: "vultr", server: "box (4/1)" });
    expect(["", "/m/vultr", "/m/vultr/new"].map((p) => depthOf(parseRoute(`#/settings/integrations${p}`)))).toEqual([1, 2, 3]);
    expect(parseRoute("#/pair")).toEqual({ name: "pair", step: "welcome" });
    expect(parseRoute("#/pair/paste")).toEqual({ name: "pair", step: "paste" });
  });
});

describe("tabOf", () => {
  it("shows the tab bar only on tab roots", () => {
    expect(tabOf(parseRoute("#/"))).toBe("threads");
    expect(tabOf(parseRoute("#/start"))).toBe("start");
    expect(tabOf(parseRoute("#/home"))).toBe("home");
    expect(tabOf(parseRoute("#/settings"))).toBe("settings");
    expect(tabOf(parseRoute("#/settings/notifications"))).toBeNull();
    expect(tabOf(parseRoute("#/pane/x"))).toBeNull();
    expect(tabOf(parseRoute("#/project/w"))).toBeNull();
  });
});

describe("stepTrail", () => {
  it("pushes forward and pops a step back", () => {
    let t = ["#/"];
    t = stepTrail(t, "#/pane/a");
    t = stepTrail(t, "#/panel/files/w");
    expect(t).toEqual(["#/", "#/pane/a", "#/panel/files/w"]);
    t = stepTrail(t, "#/pane/a");
    expect(t).toEqual(["#/", "#/pane/a"]);
    expect(stepTrail(t, "#/pane/a")).toBe(t);
  });
});

describe("changes routes", () => {
  it("opens a thread's changes and one file's diff", () => {
    expect(parseRoute("#/changes/p1")).toEqual({ name: "changes", paneId: "p1", path: undefined });
    expect(parseRoute(`#/changes/p1/${encodeURIComponent("src/a b.rs")}`)).toEqual({ name: "changes", paneId: "p1", path: "src/a b.rs" });
    expect(depthOf(parseRoute("#/changes/p1/x"))).toBe(depthOf(parseRoute("#/changes/p1")) + 1);
  });
});
