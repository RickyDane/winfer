// Settings → WinferConnect: the machines the paired computers are connected to, and one of them.
import { useEffect, useRef, useState } from "react";
import type { ClientState, DesktopClient } from "../client";
import { has } from "../features";
import { ago, go, useClient } from "../hooks";
import { about, merge, size, type Answer, type Connected } from "../ui/connected";
import { Empty, Hdr, Row, Sec } from "../ui/kit";

const EVERY = 10_000;

/** The paired machines that can be asked now: with several, by id. */
function hosts(state: ClientState): { id?: string; name: string }[] {
  if (state.machines.length) return state.machines.filter((m) => m.socket === "open" && m.desktopOnline && has(state, "machines", null, m.id)).map((m) => ({ id: m.id, name: m.name }));
  return state.socket === "open" && state.desktopOnline && has(state, "machines") ? [{ name: state.welcome?.desktop ?? "Your computer" }] : [];
}

/** null until the first answer. Asked again every 10 s while the page is in front. */
function useConnected(client: DesktopClient): { list: Connected[] | null; on: boolean; asks: boolean } {
  const state = useClient(client);
  const from = hosts(state);
  const latest = useRef(from);
  latest.current = from;
  const key = from.map((h) => h.id ?? "").join("|") + from.length;
  const [answers, setAnswers] = useState<Answer[] | null>(null);
  useEffect(() => {
    let gone = false;
    const ask = async () => {
      if (document.hidden || !latest.current.length) return;
      const got = await Promise.all(
        latest.current.map(async ({ id, name }): Promise<Answer | null> => {
          const r = await client.request({ t: "machines.get" }, id).catch(() => null);
          return r?.t === "machines" ? { host: name, on: r.on, items: r.items } : null;
        }),
      );
      // One that didn't answer this time doesn't empty the list.
      const said = got.filter((a) => a !== null);
      if (!gone && said.length) setAnswers(said);
    };
    void ask();
    const t = setInterval(() => void ask(), EVERY);
    document.addEventListener("visibilitychange", ask);
    return () => {
      gone = true;
      clearInterval(t);
      document.removeEventListener("visibilitychange", ask);
    };
  }, [client, key]);
  return { list: answers && merge(answers), on: answers?.some((a) => a.on) ?? true, asks: from.length > 0 };
}

/** The section in Settings; nothing while no paired machine can tell. */
export function ConnectedSection({ client }: { client: DesktopClient }) {
  const { list, on, asks } = useConnected(client);
  if (!asks && !list) return null;
  return (
    <>
      <Sec t="WinferConnect" />
      <div className="rows">
        {list?.map((m) => (
          <Row
            key={m.id}
            i={m.server ? "server" : "laptop"}
            l={m.name}
            d={about(m, ago)}
            v={m.online ? <span className="dot ok" role="img" aria-label="Connected" /> : "Offline"}
            onClick={() => go(`/settings/connected/${encodeURIComponent(m.id)}`)}
          />
        ))}
        {!list && <Row i="link" l="Looking for machines…" />}
        {list?.length === 0 && <Row i="link" l={on ? "No machines connected" : "WinferConnect is off"} d={on ? "Pair them on your computer: Settings → WinferConnect" : "Turn it on at your computer: Settings → WinferConnect"} />}
      </div>
    </>
  );
}

export function ConnectedPage({ client, id }: { client: DesktopClient; id: string }) {
  const { list, asks } = useConnected(client);
  const m = list?.find((x) => x.id === id);
  if (!m)
    return (
      <>
        <Hdr back="/settings" t="Machine" />
        {list ? <Empty i="link" t="Not connected" p="None of your computers is paired with that machine anymore." /> : asks ? <Empty i="link" t="Looking for it…" /> : <Empty i="wifioff" t="Not reachable" p="Connect to your computer to see its machines." />}
      </>
    );
  return (
    <>
      <Hdr back="/settings" t={m.name} s={`${m.server ? "Server" : "Desktop"}${m.version ? ` · winfer ${m.version}` : ""}`} />
      <div className="scroll">
        <div className="rows">
          <Row
            i="activity"
            l="Status"
            v={
              <>
                <span className={`dot${m.online ? " ok" : ""}`} /> {m.online ? "Connected" : "Offline"}
              </>
            }
          />
          {m.online ? (
            <Row i="link" l="Connection" v={`${m.via === "lan" ? "Local network" : m.via === "direct" ? "Direct" : "Relay"}${m.rttMs != null ? ` · ${m.rttMs} ms` : ""}`} />
          ) : (
            !!m.lastSeen && <Row i="clock" l="Last seen" v={new Date(m.lastSeen).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })} />
          )}
          {m.threads != null && <Row i="msg" l="Threads" d={[m.working && `${m.working} working`, m.waiting && `${m.waiting} waiting for you`].filter(Boolean).join(" · ") || undefined} v={String(m.threads)} />}
          <Row i={m.server ? "server" : "laptop"} l="Connected to" v={m.hosts.join(", ")} />
        </div>
        {(m.system || m.cpu != null || m.memory || m.disk) && (
          <>
            <Sec t="System" />
            <div className="rows">
              {m.system && <Row i="info" l="System" v={m.system} />}
              {m.cpu != null && <Row i="chart" l="CPU" v={`${m.cpu} %`} />}
              {m.memory && <Row i="layers" l="Memory" v={size(m.memory)} />}
              {m.disk && <Row i="folder" l="Disk" v={size(m.disk)} />}
            </div>
          </>
        )}
        {m.update && <div className="note">winfer {m.update} is available for it. Update it from your computer: Settings → WinferConnect.</div>}
      </div>
    </>
  );
}
