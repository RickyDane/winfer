import { describe, expect, it } from "vitest";
import type { Workspace } from "../protocol";
import { modelBackends, modelsOn } from "./models";
import { byLastUse, defaultWorkspace, projectGroups, projectUse, startEffort, startProvider } from "./start";

const ws = (id: string, o: Partial<Workspace> = {}): Workspace => ({ id, name: id, active: false, ...o });

describe("Start", () => {
  it("starts in the asked-for project, else an open one on an answering machine", () => {
    const list = [ws("a"), ws("b", { active: true, machine: "m2" }), ws("c", { active: true, machine: "m1" })];
    const up = (w: Workspace) => w.machine !== "m1";
    const primary = (w: Workspace) => w.machine === "m1";
    expect(defaultWorkspace(list, "a", up, primary)?.id).toBe("a");
    expect(defaultWorkspace(list, null, up, primary)?.id).toBe("b");
    expect(defaultWorkspace(list, null, () => false, primary)?.id).toBe("c");
    expect(defaultWorkspace([], null, up, primary)).toBeNull();
  });
  it("groups projects by machine and filters them", () => {
    const list = [ws("winfer"), ws("api"), ws("infra", { machine: "s", machineName: "build-server" })];
    expect(projectGroups(list, "", "MacBook Pro").map((g) => [g.machine, g.items.length])).toEqual([["MacBook Pro", 2], ["build-server", 1]]);
    expect(projectGroups(list, "build", "MacBook Pro").map((g) => g.machine)).toEqual(["build-server"]);
  });
  it("keeps two machines of the same name apart", () => {
    const list = [ws("a", { machine: "m1", machineName: "Mac" }), ws("b", { machine: "m2", machineName: "Mac" })];
    expect(projectGroups(list, "", "").map((g) => g.id)).toEqual(["m1", "m2"]);
  });
  it("puts the projects used last first, leaving archived threads out", () => {
    const pane = (workspaceId: string | undefined, updatedAt: number, archived = false) => ({ workspaceId, updatedAt, archived });
    const use = projectUse([pane("b", 5), pane("c", 9), pane("b", 7), pane("a", 20, true), pane(undefined, 30)]);
    expect(use.get("b")).toEqual({ n: 2, at: 7 });
    expect(use.has("a")).toBe(false);
    expect(byLastUse([ws("a"), ws("b"), ws("c"), ws("d")], use).map((w) => w.id)).toEqual(["c", "b", "a", "d"]);
  });
  it("starts WinferCode wherever it's installed, whatever the default agent is", () => {
    const claude = { id: "claude", name: "Claude Code" };
    const codex = { id: "codex", name: "Codex" };
    const winfer = { id: "winfer", name: "WinferCode" };
    expect(startProvider([claude, winfer], null, "claude")).toBe(winfer);
    expect(startProvider([claude, winfer], "claude", "claude")).toBe(winfer);
    expect(startProvider([claude, codex], null, "codex")).toBe(codex);
    expect(startProvider([claude, codex], "claude", "codex")).toBe(claude);
    expect(startProvider([claude], null, "shell")).toBe(claude);
    expect(startProvider([], null, "winfer")).toBeNull();
  });
  it("lists WinferCode's models by backend", () => {
    const models = ["claude/opus", "codex/gpt", "claude/haiku"].map((id) => ({ id, name: id, efforts: [] }));
    expect(modelBackends(models).map((b) => [b.id, b.label])).toEqual([["claude", "Claude Code"], ["codex", "Codex"]]);
    expect(modelsOn(models, "claude").map((m) => m.id)).toEqual(["claude/opus", "claude/haiku"]);
    expect(modelsOn(models.slice(0, 1), "codex")).toHaveLength(1);
  });
  it("keeps an effort only when the model takes it", () => {
    expect(startEffort("high", ["default", "high"], null)).toBe("high");
    expect(startEffort("max", ["default", "high"], "high")).toBe("high");
    expect(startEffort(null, [], null)).toBe("default");
  });
});
