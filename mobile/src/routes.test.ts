import { describe, expect, it } from "vitest";
import { parseRoute, stepTrail, tabOf } from "./routes";

describe("parseRoute", () => {
  it("maps the four tabs", () => {
    expect(parseRoute("#/")).toEqual({ name: "threads" });
    expect(parseRoute("")).toEqual({ name: "threads" });
    expect(parseRoute("#/start")).toEqual({ name: "start", workspaceId: null });
    expect(parseRoute("#/overview")).toEqual({ name: "overview" });
    expect(parseRoute("#/settings")).toEqual({ name: "settings", page: "main" });
  });
  it("keeps old links working", () => {
    expect(parseRoute("#/home")).toEqual({ name: "threads" });
    expect(parseRoute("#/new")).toEqual({ name: "start", workspaceId: null });
    expect(parseRoute("#/new/ws%201")).toEqual({ name: "start", workspaceId: "ws 1" });
    expect(parseRoute("#/panel")).toEqual({ name: "overview" });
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
    expect(parseRoute("#/pair")).toEqual({ name: "pair", step: "welcome" });
    expect(parseRoute("#/pair/paste")).toEqual({ name: "pair", step: "paste" });
  });
});

describe("tabOf", () => {
  it("shows the tab bar only on tab roots", () => {
    expect(tabOf(parseRoute("#/"))).toBe("threads");
    expect(tabOf(parseRoute("#/start"))).toBe("start");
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
