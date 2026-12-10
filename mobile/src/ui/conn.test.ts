import { describe, expect, it } from "vitest";
import { initialState, type ClientState } from "../client";
import type { Pane } from "../protocol";
import { connStrips } from "./conn";

const pane = (id: string, status: Pane["status"], machine?: string): Pane => ({ id, title: id, workspace: "w", provider: null, status, message: null, updatedAt: 0, request: null, reply: null, machine });
const st = (p: Partial<ClientState>): ClientState => ({ ...initialState(), ...p });

describe("connStrips", () => {
  it("says nothing while connected or on the first connect", () => {
    expect(connStrips(st({ socket: "open", desktopOnline: true }), true)).toEqual([]);
    expect(connStrips(st({}), true)).toEqual([]);
  });
  it("puts no network first, with the countdown", () => {
    const [s] = connStrips(st({ socket: "closed", retryAt: 4000 }), false, 0);
    expect(s).toMatchObject({ tone: "bad", b: "You're offline.", text: "Reconnecting in 4 s", retry: true });
  });
  it("flags an unreachable relay", () => {
    expect(connStrips(st({ socket: "closed", error: "Can't reach the relay. Retrying…" }), true)[0]).toMatchObject({ key: "relay", tone: "warn" });
  });
  it("leaves a revoked pairing to its own screen", () => {
    expect(connStrips(st({ socket: "closed", error: "This pairing was revoked on the desktop." }), true)).toEqual([]);
  });
  it("names an away desktop and its paused threads", () => {
    const s = connStrips(st({ socket: "open", desktopOnline: false, welcome: { desktop: "MacBook Pro", version: "1", vapidPublicKey: "" }, panes: [pane("a", "working"), pane("b", "done")] }), true);
    expect(s).toEqual([expect.objectContaining({ b: "MacBook Pro", text: " is offline · 1 thread paused" })]);
  });
  it("gives each away machine its own strip", () => {
    const m = (id: string, online: boolean) => ({ id, name: id, primary: id === "a", socket: "open" as const, desktopOnline: online, welcome: null, providers: [], defaultProvider: null, error: null });
    const s = connStrips(st({ socket: "open", desktopOnline: true, machines: [m("a", true), m("mini", false)], panes: [pane("x", "needs-input", "mini")] }), true);
    expect(s).toEqual([expect.objectContaining({ machine: "mini", text: " is offline · 1 thread paused" })]);
    const gone = connStrips(st({ socket: "open", machines: [m("a", true), { ...m("mini", true), socket: "closed" as const, error: "Pairing revoked" }] }), true);
    expect(gone).toEqual([expect.objectContaining({ machine: "mini", icon: "lock", text: " removed this phone" })]);
  });
});
