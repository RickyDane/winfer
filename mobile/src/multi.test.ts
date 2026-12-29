import { describe, expect, it, vi } from "vitest";
import { BaseClient } from "./client";
import { forMachine, MultiClient } from "./multi";
import type { DesktopMsg, Pane, PhoneMsg } from "./protocol";

class Fake extends BaseClient {
  request = vi.fn<(msg: PhoneMsg) => Promise<DesktopMsg>>(async (msg) => (msg.t === "pane.new" ? { t: "ack", id: "1", ok: true, paneId: "new" } : { t: "ack", id: "1", ok: true }));
  reconnect = vi.fn();
  fire = vi.fn();
  emit(msg: DesktopMsg) {
    this.apply(msg);
  }
  close() {}
  constructor(readonly name: string) {
    super();
  }
  feed(online: boolean, panes: Pane[]) {
    this.set({ socket: "open", desktopOnline: online });
    this.apply({ t: "welcome", desktop: this.name, version: "1", vapidPublicKey: "" });
    this.apply({ t: "panes", panes, workspaces: [{ id: "w", name: "repo", active: true }], providers: [{ id: this.name, name: this.name }] });
  }
}
const pane = (id: string): Pane => ({ id, title: id, workspace: "repo", workspaceId: "w", provider: null, status: "idle", message: null, updatedAt: 0, request: null, reply: null });

function setup() {
  const a = new Fake("mac");
  const b = new Fake("box");
  const multi = new MultiClient([{ id: "A", name: "a", client: a }, { id: "B", name: "b", client: b }], "A");
  a.feed(true, [pane("p1")]);
  b.feed(false, [pane("p1"), pane("p2")]);
  return { a, b, multi };
}

describe("MultiClient", () => {
  it("lists every machine's panes and workspaces under machine-qualified ids", () => {
    const { multi } = setup();
    const s = multi.getState();
    expect(s.panes.map((p) => [p.id, p.workspaceId, p.machineName])).toEqual([
      ["A~p1", "A~w", "mac"],
      ["B~p1", "B~w", "box"],
      ["B~p2", "B~w", "box"],
    ]);
    expect(s.workspaces.map((w) => w.id)).toEqual(["A~w", "B~w"]);
    expect(s.desktopOnline).toBe(true);
    expect(forMachine(s, "B").desktopOnline).toBe(false);
    expect(forMachine(s, "B").providers.map((p) => p.id)).toEqual(["box"]);
  });

  it("shows a Home question and sends the answer to that desktop", async () => {
    const { a, b, multi } = setup();
    const home: Pane = { ...pane("home-orch"), workspaceId: "", home: true };
    b.feed(true, [home]);
    const request = { kind: "question" as const, text: "Task 2 · repo\nWhich?", options: [{ n: 1, label: "A" }, { n: 2, label: "Type something" }] };
    const shown = () => multi.getState().panes.find((p) => p.id === "B~home-orch");
    b.emit({ t: "status", pane: { ...home, status: "needs-input", request } });
    expect(shown()).toMatchObject({ home: true, status: "needs-input", request });
    await multi.request({ t: "choose", paneId: "B~home-orch", option: 2, text: "mine" });
    expect(b.request).toHaveBeenCalledWith({ t: "choose", paneId: "home-orch", option: 2, text: "mine" });
    expect(a.request).not.toHaveBeenCalled();
    b.emit({ t: "status", pane: home, silent: true });
    expect(shown()?.request).toBeNull();
  });

  it("sends a thread's key to its machine as that machine knows it", async () => {
    const { b, multi } = setup();
    await multi.request({ t: "thread.settle", key: "pane:B~p2", settled: true });
    expect(b.request).toHaveBeenLastCalledWith({ t: "thread.settle", key: "pane:p2", settled: true });
    await multi.request({ t: "thread.settle", key: "task:B~task-1", settled: false });
    expect(b.request).toHaveBeenLastCalledWith({ t: "thread.settle", key: "task:task-1", settled: false });
  });
  it("keeps each desktop's Home tasks apart and qualifies fork orchestrator ids", async () => {
    const { a, b, multi } = setup();
    const home = (goal: string, orch: string): Pane => ({
      ...pane("winfer-conductor"),
      workspaceId: "",
      home: true,
      tasks: [{ id: "task-1", number: 1, goal, stage: "running", workspace: "repo", workspaceId: "w", summary: "", mode: "fork", panes: ["p1"], orchestrator: orch, machine: null, remotePane: "p9", updatedAt: 0 }],
    });
    a.feed(true, [home("on the mac", "home-task-a"), pane("p1")]);
    b.feed(true, [home("on the box", "home-task-b"), pane("p1")]);
    const homes = () => multi.getState().panes.filter((p) => p.home);
    expect(homes().map((p) => p.tasks?.map((t) => [t.id, t.goal, t.workspaceId, t.panes, t.orchestrator, t.remotePane]))).toEqual([
      [["A~task-1", "on the mac", "A~w", ["A~p1"], "A~home-task-a", "p9"]],
      [["B~task-1", "on the box", "B~w", ["B~p1"], "B~home-task-b", "p9"]],
    ]);
    // Requests to a task orchestrator route to its machine with bare pane id, and bare ids resolve.
    expect(multi.canonicalId("home-task-b")).toBe("B~home-task-b");
    await multi.request({ t: "thread.get", paneId: "B~home-task-b", limit: 200 });
    expect(b.request).toHaveBeenLastCalledWith({ t: "thread.get", paneId: "home-task-b", limit: 200 });
    await multi.request({ t: "send", paneId: "home-task-b", text: "status?" });
    expect(b.request).toHaveBeenLastCalledWith({ t: "send", paneId: "home-task-b", text: "status?" });
    // A pushed change replaces that desktop's list; an older desktop's Home has none.
    a.emit({ t: "status", pane: { ...home("renamed", "home-task-a"), tasks: [] }, silent: true });
    b.emit({ t: "status", pane: { ...pane("winfer-conductor"), home: true }, silent: true });
    expect(homes().map((p) => p.tasks)).toEqual([[], undefined]);
  });

  it("sends each request to its machine with the machine's own id, and names replies back", async () => {
    const { a, b, multi } = setup();
    await multi.request({ t: "approve", paneId: "B~p1" });
    expect(b.request).toHaveBeenCalledWith({ t: "approve", paneId: "p1" });
    expect(a.request).not.toHaveBeenCalled();
    // Files for a thread that isn't there yet go to its project's machine.
    await multi.request({ t: "upload", workspaceId: "B~w", key: "k", name: "a.png", offset: 0, size: 1, data: "QQ==", last: true });
    expect(b.request).toHaveBeenLastCalledWith(expect.objectContaining({ t: "upload", workspaceId: "w" }));
    expect(a.request).not.toHaveBeenCalled();
    const ack = await multi.request({ t: "pane.new", workspaceId: "B~w" });
    expect(ack).toMatchObject({ paneId: "B~new" });
    await multi.request({ t: "models.get", provider: "box" }, "B");
    expect(b.request).toHaveBeenLastCalledWith({ t: "models.get", provider: "box" });
    await multi.request({ t: "usage.get" });
    expect(a.request).toHaveBeenLastCalledWith({ t: "usage.get" });
  });

  it("resolves a bare pane id from a notification to the machine that lists it", async () => {
    const { b, multi } = setup();
    expect(multi.canonicalId("p2")).toBe("B~p2");
    expect(multi.canonicalId("A~p1")).toBe("A~p1");
    await multi.request({ t: "interrupt", paneId: "p2" });
    expect(b.request).toHaveBeenCalledWith({ t: "interrupt", paneId: "p2" });
  });

  it("gives a bare id both machines list to the primary, whose notifications carry them", async () => {
    const a = new Fake("mac");
    const b = new Fake("box");
    const multi = new MultiClient([{ id: "B", name: "b", client: b }, { id: "A", name: "a", client: a }], "A");
    a.feed(true, [pane("p1")]);
    b.feed(true, [pane("p1")]);
    expect(multi.canonicalId("p1")).toBe("A~p1");
    await multi.request({ t: "approve", paneId: "p1" });
    expect(a.request).toHaveBeenCalledWith({ t: "approve", paneId: "p1" });
    expect(b.request).not.toHaveBeenCalled();
  });

  it("routes side panel traffic to its machine and names its streams and replies back", async () => {
    const { a, b, multi } = setup();
    multi.fire({ t: "term.in", paneId: "side-terminal-B~w", data: "eA==" });
    expect(b.fire).toHaveBeenCalledWith({ t: "term.in", paneId: "side-terminal-w", data: "eA==" });
    b.request.mockResolvedValueOnce({ t: "ack", id: "1", ok: true, value: { workspaceId: "w", terminals: [{ id: "side-terminal-w" }, { id: "t1" }] } });
    const info = await multi.request({ t: "panel.get", workspaceId: "B~w" });
    expect(info).toMatchObject({ value: { workspaceId: "B~w", terminals: [{ id: "side-terminal-B~w" }, { id: "B~t1" }] } });
    const seen: DesktopMsg[] = [];
    multi.onMessage((m) => seen.push(m));
    b.emit({ t: "term.out", paneId: "t1", data: "" });
    b.emit({ t: "panel.frame", feed: "browser", seq: 4, data: "", width: 1, height: 1, workspaceId: "w" });
    expect(seen).toMatchObject([{ paneId: "B~t1" }, { workspaceId: "B~w" }]);
    multi.fire({ t: "panel.frameDone", seq: 4 });
    expect(b.fire).toHaveBeenLastCalledWith({ t: "panel.frameDone", seq: 4 });
    expect(a.fire).not.toHaveBeenCalled();
  });

  it("sends the Android panel to the opened workspace's machine and acknowledges each feed's frames to its sender", async () => {
    const { a, b, multi } = setup();
    await multi.request({ t: "android.call", op: "state", workspaceId: "B~w" });
    expect(b.request).toHaveBeenCalledWith({ t: "android.call", op: "state", workspaceId: "w" });
    expect(a.request).not.toHaveBeenCalled();
    await multi.request({ t: "android.call", op: "state" });
    expect(a.request).toHaveBeenCalledWith({ t: "android.call", op: "state" });
    b.emit({ t: "panel.frame", feed: "android", seq: 1, data: "", width: 1, height: 1 });
    a.emit({ t: "panel.frame", feed: "browser", seq: 7, data: "", width: 1, height: 1, workspaceId: "w" });
    multi.fire({ t: "panel.frameDone", seq: 1, feed: "android" });
    expect(b.fire).toHaveBeenLastCalledWith({ t: "panel.frameDone", seq: 1, feed: "android" });
    b.request.mockResolvedValueOnce({ t: "ack", id: "1", ok: true, value: { workspaceId: "w", tabs: [], others: [{ workspaceId: "v", name: "v", tabs: [] }] } });
    expect(await multi.request({ t: "browser.call", op: "state", workspaceId: "B~w" })).toMatchObject({ value: { workspaceId: "B~w", others: [{ workspaceId: "B~v" }] } });
    b.request.mockResolvedValueOnce({ t: "ack", id: "1", ok: true, value: { all: [{ workspaceId: "w", name: "w", tabs: [] }] } });
    expect(await multi.request({ t: "browser.call", op: "tabs", workspaceId: "B~w" })).toMatchObject({ value: { all: [{ workspaceId: "B~w" }] } });
    multi.fire({ t: "panel.frameDone", seq: 7, feed: "browser" });
    expect(a.fire).toHaveBeenLastCalledWith({ t: "panel.frameDone", seq: 7, feed: "browser" });
  });

  it("keeps an unchanged machine's pane objects across another machine's update", () => {
    const { a, multi } = setup();
    const before = multi.getState().panes.find((p) => p.id === "B~p2");
    a.feed(true, [pane("p1"), pane("p9")]);
    expect(multi.getState().panes.find((p) => p.id === "B~p2")).toBe(before);
    expect(multi.getState().panes).toHaveLength(4);
  });
});
