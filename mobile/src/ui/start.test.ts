import { describe, expect, it } from "vitest";
import type { Workspace } from "../protocol";
import { defaultWorkspace, projectGroups, startEffort } from "./start";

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
  it("keeps an effort only when the model takes it", () => {
    expect(startEffort("high", ["default", "high"], null)).toBe("high");
    expect(startEffort("max", ["default", "high"], "high")).toBe("high");
    expect(startEffort(null, [], null)).toBe("default");
  });
});
