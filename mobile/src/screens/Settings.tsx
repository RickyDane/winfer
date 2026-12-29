// Settings: one list (this phone, threads, machines, plan, about) with a few sub-pages
// (notifications, machines, a machine).
import { useEffect, useState, useSyncExternalStore } from "react";
import { b64uDecode } from "../b64";
import type { DesktopClient } from "../client";
import { go, haptic, isIOS, isStandalone, useClient } from "../hooks";
import { forMachine } from "../multi";
import { activeIsServer, activePairing, loadPairings, removePairing, setActive, type Pairing } from "../pairing";
import type { Route } from "../routes";
import { appearance, setAppearance, subscribeAppearance, type Appearance } from "../theme";
import { I, type IconId } from "../ui/icons";
import { has, welcomeFor } from "../features";
import { Empty, Hdr, LT, Row, Sec, Seg, Toggle } from "../ui/kit";
import { setPref, usePref } from "../ui/prefs";
import { UsageSheet } from "../ui/UsageSheet";
import { setShowBgNotesOverride, useShowBgNotes } from "./bgNotes";
import { linkState } from "./common";
import { ConnectedPage, ConnectedSection } from "./Connected";
import { Integrations, IntegrationsRow } from "./Integrations";
import { setCompactToolsOverride, useCompactTools } from "./compactTools";

type PushState = "unsupported" | "ios-browser" | "denied" | "off" | "on" | "busy";

async function currentPush(): Promise<PushState> {
  if (isIOS() && !isStandalone()) return "ios-browser";
  if (!("serviceWorker" in navigator) || !("PushManager" in window) || !("Notification" in window)) return "unsupported";
  if (Notification.permission === "denied") return "denied";
  const reg = await navigator.serviceWorker.getRegistration();
  const sub = await reg?.pushManager.getSubscription();
  return sub && Notification.permission === "granted" ? "on" : "off";
}

/** Web push for the machine that sends this phone notifications (the active pairing). */
function usePush(client: DesktopClient) {
  const state = useClient(client);
  const [push, setPush] = useState<PushState>("busy");
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    currentPush().then(setPush, () => setPush("unsupported"));
  }, []);

  async function enable() {
    setErr(null);
    setPush("busy");
    try {
      const vapid = state.welcome?.vapidPublicKey;
      if (!vapid) throw new Error(`Connect to your ${activeIsServer() ? "server" : "computer"} first.`);
      if ((await Notification.requestPermission()) !== "granted") {
        setPush(Notification.permission === "denied" ? "denied" : "off");
        return;
      }
      const reg = await navigator.serviceWorker.ready;
      let sub = await reg.pushManager.getSubscription();
      if (!sub) sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: b64uDecode(vapid) });
      await client.request({ t: "push.subscribe", subscription: sub.toJSON() });
      setPush("on");
    } catch (e) {
      setErr((e as Error).message);
      setPush(await currentPush().catch(() => "off" as const));
    }
  }

  async function disable() {
    setErr(null);
    setPush("busy");
    try {
      await client.request({ t: "push.unsubscribe" });
      // Keep the browser subscription when other machines still use it.
      if (loadPairings().length <= 1) {
        const reg = await navigator.serviceWorker.getRegistration();
        await (await reg?.pushManager.getSubscription())?.unsubscribe();
      }
      setPush("off");
    } catch (e) {
      setErr((e as Error).message);
      setPush(await currentPush().catch(() => "off" as const));
    }
  }
  return { push, err, enable, disable };
}

const pushLabel = (p: PushState) => (p === "on" ? "On" : p === "busy" ? "…" : p === "ios-browser" ? "Needs Home Screen" : p === "denied" ? "Blocked" : p === "unsupported" ? "Not available" : "Off");

/** A paired machine's name, link and kind as the phone knows them. */
function machineInfo(state: ReturnType<typeof useClient>, p: Pairing, isActive: boolean) {
  const m = state.machines.find((x) => x.id === p.deviceId);
  const s = m ? forMachine(state, m.id) : isActive ? state : null;
  const link = s ? linkState(s) : null;
  const server = m?.welcome?.server ?? (isActive ? state.welcome?.server : undefined) ?? p.server ?? false;
  const name = m?.name ?? (isActive && state.welcome ? state.welcome.desktop : p.name);
  const threads = state.panes.filter((x) => (state.machines.length > 1 ? x.machine === p.deviceId : true) && !x.archived).length;
  const status = link === "online" ? "Connected" : link === "away" ? "Offline" : link === "offline" ? "Not connected" : link ? "Connecting…" : "Not connected";
  return { m, link, server, name, threads, status, version: (m?.welcome ?? (isActive ? state.welcome : null))?.version };
}

export function Settings({ client, mock, onChanged, route }: { client: DesktopClient; mock: boolean; onChanged: () => void; route: Route }) {
  if (route.name === "cloud") return <Integrations client={client} route={route} onChanged={onChanged} />;
  if (route.name === "connected") return <ConnectedPage client={client} id={route.id} />;
  if (route.name === "machine") return <MachinePage client={client} id={route.id} onChanged={onChanged} />;
  if (route.name === "settings" && route.page === "notifications") return <Notifications client={client} mock={mock} />;
  if (route.name === "settings" && route.page === "machines") return <Machines client={client} />;
  return <SettingsMain client={client} mock={mock} onChanged={onChanged} />;
}

function SettingsMain({ client, mock, onChanged }: { client: DesktopClient; mock: boolean; onChanged: () => void }) {
  const state = useClient(client);
  const { push } = usePush(client);
  const look = useSyncExternalStore(subscribeAppearance, appearance);
  const haptics = usePref("haptics");
  const compactTools = useCompactTools(state.compactTools);
  const showBgNotes = useShowBgNotes(state.showBgNotes);
  const [usage, setUsage] = useState(false);
  const pairings = loadPairings();
  const active = activePairing();

  async function unpair() {
    if (!active) return;
    if (!confirm(`Unpair this phone from ${state.welcome?.desktop ?? active.name}? You'll need a new pair link to reconnect.`)) return;
    await client.request({ t: "push.unsubscribe" }).catch(() => {});
    removePairing(active.deviceId);
    onChanged();
    if (!loadPairings().length) go("/pair");
  }

  return (
    <>
      <LT t="Settings" />
      <div className="scroll">
        <Sec t="This phone" />
        <div className="rows">
          <Row i="bell" l="Notifications" v={pushLabel(push)} onClick={() => go("/settings/notifications")} />
          <Row
            i="moon"
            l="Appearance"
            c={<Seg<Appearance> small value={look} options={[{ v: "auto", l: "Auto" }, { v: "dark", l: "Dark" }, { v: "light", l: "Light" }]} onChange={(a) => (haptic(5), setAppearance(a))} />}
          />
          <Row i="hand" l="Haptics" c={<Toggle label="Haptics" on={haptics} onChange={(v) => (setPref("haptics", v), v && haptic(8))} />} />
        </div>
        <Sec t="Threads" />
        <div className="rows">
          <Row i="layers" l="Compact tool calls" d="Group tool calls into one expandable line" c={<Toggle label="Compact tool calls" on={compactTools} onChange={(v) => (haptic(8), setCompactToolsOverride(v))} />} />
          <Row i="term" l="Background results" d="One line per finished background task" c={<Toggle label="Background results" on={showBgNotes} onChange={(v) => (haptic(8), setShowBgNotesOverride(v))} />} />
        </div>
        <Sec t="Machines" />
        <div className="rows">
          {pairings.map((p) => {
            const info = machineInfo(state, p, p.deviceId === active?.deviceId);
            return (
              <Row
                key={p.deviceId}
                i={info.server ? "server" : "laptop"}
                l={info.name}
                v={info.link === "online" ? <span className="dot ok" /> : info.status}
                onClick={() => go(`/settings/machine/${encodeURIComponent(p.deviceId)}`)}
              />
            );
          })}
          <Row i="plus" l="Pair another machine" cls="pri" onClick={() => go("/pair")} />
        </div>
        <ConnectedSection client={client} />
        <IntegrationsRow client={client} />
        <Sec t="Plan" />
        <div className="rows">
          <Row i="chart" l="Usage & limits" d="Accounts and what is left of each limit" onClick={() => setUsage(true)} />
        </div>
        <Sec t="About" />
        <div className="rows">
          <Row i="info" l="Version" v={state.welcome ? `${state.welcome.version}` : "—"} />
          <Row i="lock" l="End-to-end encrypted" d="The relay only sees ciphertext" />
        </div>
        {mock && <div className="note">Demo mode: a made-up computer with made-up threads.</div>}
        {active && (
          <div className="rows" style={{ marginTop: 14 }}>
            <Row i="power" l="Unpair this phone" cls="dang" chev={false} onClick={() => void unpair()} />
          </div>
        )}
        <div style={{ height: 16 }} />
      </div>
      {usage && <UsageSheet client={client} onClose={() => setUsage(false)} />}
    </>
  );
}

/** The push kinds a machine offers (`welcome.pushCategories`), as the mockup words them. */
const PUSH_KINDS: Record<string, { i: IconId; l: string; d?: string }> = {
  needs: { i: "hand", l: "A thread needs me", d: "Approvals and questions" },
  ready: { i: "check", l: "A thread is ready", d: "Finished its work" },
  error: { i: "alert", l: "A thread stops with an error" },
};

function Notifications({ client, mock }: { client: DesktopClient; mock: boolean }) {
  const state = useClient(client);
  const { push, err, enable, disable } = usePush(client);
  const banner = usePref("banner");
  const on = push === "on";
  const canToggle = (push === "on" || push === "off") && !mock;
  const target = state.welcome?.desktop ?? activePairing()?.name ?? "your computer";
  const primaryId = state.machines.find((m) => m.primary)?.id;
  // Feature `push.prefs`: which kinds of push this phone wants, kept by the machine that sends them.
  const kinds = has(state, "push.prefs", null, primaryId) ? (welcomeFor(state, null, primaryId)?.pushCategories ?? []) : [];
  const [prefs, setPrefs] = useState<Record<string, boolean>>(() => welcomeFor(state, null, primaryId)?.pushPrefs ?? {});
  const [prefBusy, setPrefBusy] = useState(false);
  const [prefErr, setPrefErr] = useState<string | null>(null);
  const setKind = async (k: string, v: boolean) => {
    const was = prefs;
    setPrefs({ ...prefs, [k]: v });
    setPrefBusy(true);
    setPrefErr(null);
    try {
      const r = await client.request({ t: "push.prefs", prefs: { [k]: v } }, primaryId);
      if (r.t === "ack" && !r.ok) throw new Error(r.error || "The machine didn't save it");
      if (r.t === "ack" && r.value && typeof r.value === "object") setPrefs(r.value as Record<string, boolean>);
    } catch (e) {
      setPrefs(was);
      setPrefErr((e as Error).message);
    } finally {
      setPrefBusy(false);
    }
  };

  return (
    <>
      <Hdr back="/settings" t="Notifications" />
      <div className="scroll">
        <div className="rows">
          <Row
            i="bell"
            l="Push notifications"
            d={
              push === "ios-browser" ? (
                <span className="warnc">Not available in Safari</span>
              ) : push === "denied" ? (
                <span className="warnc">Blocked in your browser's settings</span>
              ) : push === "unsupported" ? (
                "This browser can't receive push"
              ) : on ? (
                `On for this phone · from ${target}`
              ) : (
                "Off"
              )
            }
            cls={push === "ios-browser" || push === "unsupported" ? "dis" : undefined}
            c={push === "busy" ? <span className="spin" /> : <Toggle label="Push notifications" on={on} disabled={!canToggle} onChange={() => (haptic(8), void (on ? disable() : enable()))} />}
          />
        </div>
        {err && <div className="err-line">{err}</div>}
        {push === "ios-browser" ? (
          <>
            <div style={{ padding: "18px 18px 6px" }}>
              <div style={{ fontSize: 17, fontWeight: 600 }}>Add winfer to your Home Screen</div>
              <div style={{ fontSize: 14, color: "var(--muted)", marginTop: 4 }}>iPhone delivers push only to apps opened from the Home Screen.</div>
              <div className="steps">
                <div>
                  <span className="n">1</span>
                  <span>
                    Tap <b>Share</b> <I n="ext" s="xs" /> in Safari's toolbar
                  </span>
                </div>
                <div>
                  <span className="n">2</span>
                  <span>
                    Choose <b>Add to Home Screen</b>
                  </span>
                </div>
                <div>
                  <span className="n">3</span>
                  <span>Open winfer from the Home Screen and turn notifications on here</span>
                </div>
              </div>
            </div>
            <div className="note">Your pairing carries over. Denied before? Allow winfer in iOS Settings → Notifications.</div>
          </>
        ) : (
          <div className="note">
            {mock
              ? "Demo mode: notifications are off."
              : "When a thread needs you, is ready or stops with an error, even with this app closed. Sent only while you're away from your computer."}
            {state.machines.length > 1 && ` Push comes from ${target}; pick another machine under Settings → Machines.`}
          </div>
        )}
        {kinds.length > 0 && (
          <>
            <Sec t="Notify me when" />
            <div className="rows">
              {kinds.map((k) => {
                const look = PUSH_KINDS[k] ?? { i: "bell" as const, l: k };
                return (
                  <Row
                    key={k}
                    i={look.i}
                    l={look.l}
                    d={look.d}
                    cls={on ? undefined : "dis"}
                    c={<Toggle label={look.l} on={prefs[k] !== false} disabled={mock || prefBusy} onChange={(v) => (haptic(8), void setKind(k, v))} />}
                  />
                );
              })}
            </div>
            {prefErr && <div className="err-line">{prefErr}</div>}
          </>
        )}
        <Sec t="While the app is open" />
        <div className="rows">
          <Row i="msg" l="Show a banner" d="For other threads; swipe up to dismiss" c={<Toggle label="Show a banner" on={banner} onChange={(v) => (haptic(8), setPref("banner", v))} />} />
        </div>
        <div style={{ height: 16 }} />
      </div>
    </>
  );
}

function Machines({ client }: { client: DesktopClient }) {
  const state = useClient(client);
  const pairings = loadPairings();
  const active = activePairing();
  return (
    <>
      <Hdr back="/settings" t="Machines" />
      <div className="scroll">
        <div className="rows">
          {pairings.map((p) => {
            const info = machineInfo(state, p, p.deviceId === active?.deviceId);
            return (
              <Row
                key={p.deviceId}
                i={info.server ? "server" : "laptop"}
                l={info.name}
                d={
                  <>
                    <span className={info.link === "online" ? "okc" : undefined}>{info.status}</span> · {info.server ? "server" : "desktop"}
                    {info.link === "online" ? ` · ${info.threads === 1 ? "1 thread" : `${info.threads} threads`}` : ""}
                  </>
                }
                onClick={() => go(`/settings/machine/${encodeURIComponent(p.deviceId)}`)}
              />
            );
          })}
        </div>
        <div className="rows" style={{ marginTop: 12 }}>
          <Row i="qr" l="Pair another machine" d="Scan its QR code or paste its link" cls="pri" onClick={() => go("/pair")} />
        </div>
        <div className="note">Each machine has its own end-to-end key. Threads from every machine show together.</div>
      </div>
    </>
  );
}

function MachinePage({ client, id, onChanged }: { client: DesktopClient; id: string; onChanged: () => void }) {
  const state = useClient(client);
  const p = loadPairings().find((x) => x.deviceId === id);
  const active = activePairing();
  if (!p)
    return (
      <>
        <Hdr back="/settings/machines" t="Machine" />
        <Empty i="laptop" t="Not paired" p="This phone isn't paired with that machine anymore." />
      </>
    );
  const isActive = p.deviceId === active?.deviceId;
  const info = machineInfo(state, p, isActive);
  const projects = state.workspaces.filter((w) => (state.machines.length > 1 ? w.machine === p.deviceId : true)).length;
  const several = loadPairings().length > 1;

  async function unpair() {
    if (!confirm(`Unpair ${info.name}? You'll need a new pair link to reconnect.`)) return;
    if (isActive) await client.request({ t: "push.unsubscribe" }).catch(() => {});
    removePairing(p!.deviceId);
    onChanged();
    if (!loadPairings().length) go("/pair");
    else go("/settings/machines");
  }

  return (
    <>
      <Hdr back="/settings/machines" t={info.name} s={`${info.server ? "Server" : "Desktop"}${info.version ? ` · winfer ${info.version}` : ""}`} />
      <div className="scroll">
        <div className="rows">
          <Row
            i="activity"
            l="Status"
            v={
              <>
                <span className={`dot${info.link === "online" ? " ok" : ""}`} />
                {info.status}
              </>
            }
          />
          <Row i="msg" l="Threads" v={String(info.threads)} onClick={() => go("/")} />
          <Row i="folder" l="Projects" v={String(projects)} onClick={() => go("/overview")} />
          <Row i="clock" l="Paired" v={new Date(p.createdAt).toLocaleDateString([], { day: "numeric", month: "short" })} />
        </div>
        {several && (
          <>
            <Sec t="On this phone" />
            <div className="rows">
              <Row
                i="bell"
                l="Notifications and usage from here"
                d="One machine sends this phone push and its usage"
                c={
                  <Toggle
                    label="Notifications and usage from this machine"
                    on={isActive}
                    disabled={isActive}
                    onChange={() => {
                      haptic(6);
                      setActive(p.deviceId);
                      onChanged();
                    }}
                  />
                }
              />
            </div>
          </>
        )}
        <div className="rows" style={{ marginTop: 14 }}>
          <Row i="refresh" l="Re-pair" d="New key, same machine" onClick={() => go("/pair")} />
          <Row i="trash" l={`Unpair ${info.name}`} cls="dang" chev={false} onClick={() => void unpair()} />
        </div>
      </div>
    </>
  );
}
