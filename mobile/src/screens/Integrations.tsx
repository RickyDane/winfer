// Settings → Integrations: the cloud servers of the paired computers, managed as on their own pages: connect an
// account, order, watch a setup, open, update, wake and delete. The computer does it; it asks for nothing more,
// so what costs, deletes or sends something is shown here first, and goes along with the yes.
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import hetzner from "../../../native/crates/winfer-app/assets/integrations/hetzner.svg";
import instabox from "../../../native/crates/winfer-app/assets/integrations/instabox.svg";
import vultr from "../../../native/crates/winfer-app/assets/integrations/vultr.svg";
import type { ClientState, DesktopClient } from "../client";
import { has } from "../features";
import { go, haptic, replaceRoute, useClient, useTick, type Route } from "../hooks";
import { qualify } from "../multi";
import { activeId, addPairing, loadPairings, parsePairPayload, setActive } from "../pairing";
import type { CloudData, CloudOffers, CloudOp, CloudProvider, CloudServer, CloudStep } from "../protocol";
import { busy, clock, few, isGitUrl, joinPath, linkedGroups, mergedProvider, mergedServers, money, monthly, moving, sizeAt, sizesAt, specOf, summary } from "../ui/cloud";
import { I, Spin } from "../ui/icons";
import { Empty, Hdr, Row, Sec, Seg, Sheet, Toggle } from "../ui/kit";
import { usePoll } from "./panelKit";
import { onlyMachine } from "./Transcripts";

const LOGOS: Record<string, string> = { hetzner, vultr, instabox };
const Logo = ({ id, px = 20 }: { id: string; px?: number }) => <img src={LOGOS[id]} width={px} height={px} alt="" style={{ borderRadius: 4, flex: "none" }} />;

interface Host {
  id: string;
  name: string;
  up: boolean;
}
/** The computers that have integrations, by the id `request` takes. */
function hosts(state: ClientState): Host[] {
  if (state.machines.length) return state.machines.filter((m) => has(state, "cloud", null, m.id)).map((m) => ({ id: m.id, name: m.name, up: m.socket === "open" && !!m.desktopOnline }));
  return has(state, "cloud") ? [{ id: onlyMachine(), name: state.welcome?.desktop ?? "Your computer", up: state.socket === "open" && !!state.desktopOnline }] : [];
}

async function call<T = null>(client: DesktopClient, host: string, op: CloudOp, more: Record<string, unknown> = {}): Promise<T> {
  const r = await client.request({ t: "cloud.call", op, ...more }, host);
  if (r.t !== "ack") throw new Error("The computer didn't understand");
  if (!r.ok) throw new Error(r.error || "The computer refused");
  return r.value as T;
}
const why = (e: unknown) => (e as Error).message;

/** What a computer said last, so that going from page to page doesn't start empty. */
const known = new Map<string, { data: CloudData; at: number }>();

/** Each computer's servers, asked every 10 s, and every 2 s while something is under way. `look`: the server whose page is open. */
function useClouds(client: DesktopClient, hosts: Host[], look?: { host: string; provider: string; name: string }) {
  const [, redraw] = useState(0);
  const [errs, setErrs] = useState<Record<string, string | null>>({});
  const up = JSON.stringify(hosts.filter((h) => h.up).map((h) => h.id));
  const [at, provider, name] = [look?.host, look?.provider, look?.name];
  const load = useCallback(
    async (id: string, refresh?: string) => {
      if (!(JSON.parse(up) as string[]).includes(id)) return;
      let err: string | null = null;
      try {
        known.set(id, { data: await call<CloudData>(client, id, "get", { ...(refresh && { refresh }), ...(id === at && { provider, name }) }), at: Date.now() });
      } catch (e) {
        err = why(e);
      }
      setErrs((all) => ({ ...all, [id]: err }));
      redraw((n) => n + 1);
    },
    [client, up, at, provider, name],
  );
  const fast = hosts.some((h) => known.get(h.id)?.data.providers.some(moving));
  usePoll(() => hosts.forEach((h) => void load(h.id)), fast ? 2_000 : 10_000, [load, fast]);
  return (id: string) => ({ data: known.get(id)?.data ?? null, at: known.get(id)?.at ?? 0, err: errs[id] ?? null, load: (refresh?: string) => load(id, refresh) });
}
type Cloud = ReturnType<ReturnType<typeof useClouds>>;

/** A provider as one computer has it. */
interface Member {
  host: Host;
  p: CloudProvider;
  cloud: Cloud;
}
const membersOf = (hosts: Host[], clouds: (id: string) => Cloud, provider: string): Member[] =>
  hosts.flatMap((host) => {
    const cloud = clouds(host.id);
    const p = cloud.data?.providers.find((x) => x.id === provider);
    return p ? [{ host, p, cloud }] : [];
  });
/** The one a provider's row leads to, and a new server is ordered from. */
const leadOf = (all: Member[]) => all.find((m) => m.p.connected && m.host.up) ?? all.find((m) => m.p.connected) ?? all.find((m) => m.host.up) ?? all[0];
const namesOf = (hosts: Host[]) => hosts.map((h) => h.name).join(" & ");

const path = (host: string, provider?: string, below?: string) => `/settings/integrations${provider ? `/${encodeURIComponent(host)}/${provider}${below ? `/${below}` : ""}` : ""}`;
const serverPath = (host: string, provider: string, name: string) => path(host, provider, `server/${encodeURIComponent(name)}`);

/** The way in, in Settings; nothing while no paired computer has it. */
export function IntegrationsRow({ client }: { client: DesktopClient }) {
  const state = useClient(client);
  if (!hosts(state).length) return null;
  return (
    <>
      <Sec t="Integrations" />
      <div className="rows">
        <Row i="cloud" l="Cloud servers" d="Hetzner, Vultr and instabox" onClick={() => go(path(""))} />
      </div>
    </>
  );
}

export function Integrations({ client, route, onChanged }: { client: DesktopClient; route: Route & { name: "cloud" }; onChanged: () => void }) {
  const state = useClient(client);
  const all = hosts(state);
  if (!route.machine || !route.provider)
    return (
      <>
        <Hdr back="/settings" t="Cloud servers" />
        {all.length ? <Providers client={client} hosts={all} /> : <Empty i="wifioff" t="Not reachable" p="Your computer has to be online, with an up-to-date winfer." />}
      </>
    );
  return <ProviderScreen key={`${route.machine}/${route.provider}`} client={client} hosts={all} route={route} onChanged={onChanged} />;
}

/** Every provider once for computers that are linked with each other. */
function Providers({ client, hosts }: { client: DesktopClient; hosts: Host[] }) {
  const clouds = useClouds(client, hosts);
  const groups = linkedGroups(hosts, (h) => clouds(h.id).data);
  return (
    <div className="scroll">
      {groups.map((group) => {
        const ids = [...new Set(group.flatMap((h) => clouds(h.id).data?.providers.map((p) => p.id) ?? []))];
        const [first] = group;
        const err = clouds(first.id).err;
        return (
          <div key={first.id}>
            {groups.length > 1 && <Sec t={namesOf(group)} />}
            <div className="rows">
              {ids.map((id) => {
                const members = membersOf(group, clouds, id);
                const p = mergedProvider(members);
                return <Row key={id} icon={<Logo id={id} />} l={p.name} d={summary(p)} onClick={() => go(path(leadOf(members).host.id, id))} />;
              })}
              {!ids.length && <Row i="cloud" l={!first.up ? "Offline" : err ? "Couldn't ask your computer" : "Asking your computer…"} d={first.up ? err : null} />}
            </div>
          </div>
        );
      })}
      <div className="note">Your computer orders servers and sets them up with WinferOS, paired and signed in. It has to be on for that.</div>
    </div>
  );
}

function ProviderScreen({ client, hosts, route, onChanged }: { client: DesktopClient; hosts: Host[]; route: Route & { name: "cloud" }; onChanged: () => void }) {
  const clouds = useClouds(client, hosts, route.server ? { host: route.machine!, provider: route.provider!, name: route.server } : undefined);
  const host = hosts.find((h) => h.id === route.machine);
  const group = (host && linkedGroups(hosts, (h) => clouds(h.id).data).find((g) => g.includes(host))) || [];
  const members = membersOf(group, clouds, route.provider!);
  const own = members.find((m) => m.host === host);
  if (!own)
    return (
      <>
        <Hdr back={path("")} t="Cloud servers" />
        <Empty i="cloud" t={host?.up ? (clouds(host.id).err ? "That didn't work" : "Asking your computer…") : "Not reachable"} p={host?.up ? clouds(host.id).err : "Your computer has to be online for this."} />
      </>
    );
  const props = { client, ...own };
  const connected = members.some((m) => m.p.connected);
  // (A linked computer may have the account that this one lacks.)
  if (!own.p.connected && (route.page || route.server || !connected)) return <Connect key="key" {...props} back={connected ? path(own.host.id, own.p.id) : path("")} />;
  if (route.page === "new") return <NewServer {...props} from={members.filter((m) => m.p.connected && m.host.up).map((m) => m.host)} />;
  if (route.server) return <ServerPage key={route.server} {...props} name={route.server} onChanged={onChanged} />;
  return <Shop client={client} members={members} />;
}
interface Props {
  client: DesktopClient;
  host: Host;
  p: CloudProvider;
  cloud: Cloud;
}

const Err = ({ text }: { text: string | null | undefined }) => (text ? <div className="err-line" role="alert">{text}</div> : null);
const Away = ({ host }: { host: Host }) => (host.up ? null : <div className="note">{host.name} is offline. This is what it said last.</div>);

/** Runs one thing at a time, with its error. */
function useDo() {
  const [doing, setDoing] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const now = useRef(false);
  const run = async (what: string, f: () => Promise<unknown>) => {
    if (now.current) return false;
    now.current = true;
    setDoing(what);
    setErr(null);
    try {
      await f();
      return true;
    } catch (e) {
      setErr(why(e));
      return false;
    } finally {
      now.current = false;
      setDoing(null);
    }
  };
  return { doing, err, setErr, run };
}

// ---- the account ----

function Connect({ client, host, p, cloud, back }: Props & { back: string }) {
  const [key, setKey] = useState("");
  const { doing, err, run } = useDo();
  const connecting = !!doing || p.connecting;
  const connect = (more: Record<string, unknown>) =>
    void run("connect", async () => {
      await call(client, host.id, "connect", { provider: p.id, ...more });
      haptic([8, 40, 8]);
      setKey("");
      await cloud.load();
      if (location.hash.endsWith("/connect")) replaceRoute(path(host.id, p.id));
    });
  const ready = host.up && !connecting && !!key.trim();
  return (
    <>
      <Hdr back={back} t={p.name} s={`Not connected on ${host.name}`} />
      <div className="scroll">
        <Away host={host} />
        <Sec t="API key" />
        <form
          style={{ padding: "6px 18px" }}
          onSubmit={(e) => {
            e.preventDefault();
            if (ready) connect({ key: key.trim() });
          }}
        >
          <label className="field">
            <I n="key" s="s" />
            <input type="password" aria-label="API key" placeholder="Paste it here" autoComplete="off" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={key} onChange={(e) => setKey(e.target.value)} />
          </label>
          <button className="btn pri wide" style={{ marginTop: 10 }} disabled={!ready}>
            {connecting ? <Spin /> : null}
            {connecting ? "Connecting…" : "Connect"}
          </button>
        </form>
        <Err text={err ?? p.problem} />
        <div className="note">{p.keyHint}</div>
        <div className="rows">
          <Row i="open" l={`Open ${p.name}`} onClick={() => window.open(p.console, "_blank", "noopener")} />
          {p.secrets.map((s) => (
            <Row key={s} i="key" l={`Use ${s}`} d="From the secrets on your computer" disabled={!host.up || connecting} chev={false} onClick={() => connect({ secret: s })} />
          ))}
        </div>
        <div className="note">The key goes end-to-end encrypted to {host.name} and stays in its keychain; agents never see it. Nothing is ordered before you've seen the price and agreed, and nothing is deleted without asking you.</div>
      </div>
    </>
  );
}

function StateIcon({ s }: { s: CloudServer }) {
  if (busy(s)) return <span style={{ width: 18, display: "grid", placeItems: "center", color: "var(--accent)" }}><Spin /></span>;
  const [n, color] = ({ ready: ["check", "var(--ok)"], failed: ["alert", "var(--bad)"], paused: ["moon", "var(--muted)"], off: ["power", "var(--muted)"] } as const)[s.is as "ready"];
  return <I n={n} style={{ color }} />;
}

/** A provider's servers and accounts, of one computer or of several linked ones. */
function Shop({ client, members }: { client: DesktopClient; members: Member[] }) {
  const lead = leadOf(members);
  const several = members.length > 1;
  const on = members.filter((m) => m.p.connected);
  const servers = mergedServers(on);
  const making = servers.some((x) => x.s.is === "making");
  useTick(making ? 1000 : 0);
  const loading = on.some((m) => m.p.loading);
  const asking = !servers.length && on.some((m) => !m.p.asked);
  const { p } = lead;
  return (
    <>
      <Hdr
        back={path("")}
        t={p.name}
        s={namesOf(members.map((m) => m.host))}
        r={
          <button className="ib fg" aria-label="Refresh" disabled={!on.some((m) => m.host.up) || loading} onClick={() => (haptic(5), on.forEach((m) => void m.cloud.load(p.id)))}>
            {loading ? <Spin /> : <I n="refresh" />}
          </button>
        }
      />
      <div className="scroll">
        {members.map((m) => (
          <Away key={m.host.id} host={m.host} />
        ))}
        <Sec t="Servers" />
        {members.map((m) => {
          const text = m.p.error ?? m.p.problem ?? m.cloud.err;
          return <Err key={m.host.id} text={text && several ? `${m.host.name}: ${text}` : text} />;
        })}
        <div className="rows">
          {servers.map(({ host, s }) => (
            <Row
              key={`${host.id}/${s.name}`}
              icon={<StateIcon s={s} />}
              l={s.name}
              d={[s.words, s.place, s.size].filter(Boolean).join(" · ")}
              v={s.is === "making" && s.setup ? clock(s.setup.took + Math.max(0, Date.now() - members.find((m) => m.host === host)!.cloud.at)) : monthly(s.price, s.free) || undefined}
              onClick={() => go(serverPath(host.id, p.id, s.name))}
            />
          ))}
          {asking && <Row icon={<Spin />} l="Asking for your servers…" />}
          <Row i="plus" l="New server" cls="pri" disabled={!lead.host.up} onClick={() => go(path(lead.host.id, p.id, "new"))} />
        </div>
        <div className="note">{p.hint}</div>
        {members.map((m) => (
          <Account key={m.host.id} client={client} {...m} several={several} />
        ))}
        <div style={{ height: 16 }} />
      </div>
    </>
  );
}

/** A computer's account at the provider. */
function Account({ client, host, p, cloud, several }: Props & { several: boolean }) {
  const { doing, err, run } = useDo();
  const [ask, setAsk] = useState(false);
  const setLimit = (n: number) => void run("limit", async () => (await call(client, host.id, "limit", { provider: p.id, n }), cloud.load()));
  const step = (n: number, l: string, i: "minus" | "plus") => (
    <button className="ib" aria-label={l} disabled={!host.up || !!doing || n < 1 || n > p.most} onClick={() => (haptic(5), setLimit(n))}>
      <I n={i} />
    </button>
  );
  return (
    <>
      <Sec t={several ? `Account on ${host.name}` : "Account"} />
      <div className="rows">
        {p.connected ? (
          <>
            <Row
              i="server"
              l="Servers allowed"
              d="For you and your agents"
              c={
                <span style={{ display: "flex", alignItems: "center" }}>
                  {step(p.limit - 1, "Fewer", "minus")}
                  <b style={{ minWidth: 20, textAlign: "center", fontWeight: 500 }}>{p.limit}</b>
                  {step(p.limit + 1, "More", "plus")}
                </span>
              }
            />
            <Row i="power" l={`Disconnect ${p.name}`} d={p.canLeave ? undefined : "Once the servers winfer made are gone"} cls="dang" chev={false} disabled={!host.up || !p.canLeave || !!doing} onClick={() => setAsk(true)} />
          </>
        ) : (
          <Row i="key" l={`Connect ${p.name}`} d="Not connected" onClick={() => go(path(host.id, p.id, "connect"))} />
        )}
      </div>
      {p.image && <div className="note">WinferOS image: {p.image} New servers start from it. It's a snapshot in your account, for about a cent a month.</div>}
      <Err text={err} />
      {ask && (
        <Confirm
          title={`Disconnect ${p.name}?`}
          text={`This removes the API key from ${host.name}'s keychain. Paired servers from this account leave the list, but stay paired.`}
          yes="Disconnect"
          danger
          onYes={async () => {
            await call(client, host.id, "disconnect", { provider: p.id });
            await cloud.load();
          }}
          onClose={() => setAsk(false)}
        />
      )}
    </>
  );
}

/** A question with what comes of it; stays open, with the reason, if that fails. */
function Confirm({ title, text, yes, danger, disabled, children, onYes, onClose }: { title: string; text?: string; yes: string; danger?: boolean; disabled?: boolean; children?: ReactNode; onYes: () => Promise<unknown>; onClose: () => void }) {
  const { doing, err, run } = useDo();
  return (
    <Sheet title={title} label={title} onClose={onClose}>
      <div className="scroll">
        {text && <div style={{ padding: "2px 18px 10px", fontSize: 14.5, lineHeight: 1.5, color: "var(--muted)", whiteSpace: "pre-wrap" }}>{text}</div>}
        {children}
        <Err text={err} />
      </div>
      <div className="foot two">
        <button className="btn line" disabled={!!doing} onClick={onClose}>
          Cancel
        </button>
        <button
          className={`btn ${danger ? "line dang" : "pri"}`}
          disabled={disabled || !!doing}
          onClick={() => {
            haptic([8, 30, 8]);
            void run("yes", onYes).then((ok) => ok && onClose());
          }}
        >
          {doing && <Spin />}
          {yes}
        </button>
      </div>
    </Sheet>
  );
}

function SignIns({ names, sub }: { names: string[]; sub?: string }) {
  return <Row i="key" l="Your sign-ins" d={<>{names.length ? names.map((n) => <div key={n}>{n}</div>) : "None: there are no Claude, Codex, Antigravity or git logins on your computer"}{names.length > 0 && sub && <div>{sub}</div>}</>} />;
}
const KEPT = "Kept in step with your computer until it's deleted or unpaired";

// ---- a new one ----

function NewServer({ client, host, p, cloud, from }: Props & { from: Host[] }) {
  const [offers, setOffers] = useState<CloudOffers | null>(null);
  const [name, setName] = useState("");
  const [size, setSize] = useState("");
  const [place, setPlace] = useState("");
  const [channel, setChannel] = useState<"stable" | "nebula" | null>(null);
  const [pause, setPause] = useState(false);
  const [all, setAll] = useState(false);
  const [sheet, setSheet] = useState<"place" | "order" | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const { doing, err, run } = useDo();
  const typed = useRef(false);

  const load = () =>
    run("offers", async () => {
      const o = await call<CloudOffers>(client, host.id, "offers", { provider: p.id, ...(size && { size, place }) });
      setOffers(o);
      setSize(o.size);
      setPlace(o.place);
      setProblem(o.problem);
      setChannel((c) => (c && o.systems.some((s) => s.channel === c && !s.noImage) ? c : o.channel));
      if (!typed.current) setName(o.name);
    });
  useEffect(() => {
    if (host.up && !offers) void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [host.up]);

  const back = path(host.id, p.id);
  if (!offers)
    return (
      <>
        <Hdr back={back} t="New server" s={p.name} />
        <Empty i="cloud" t={err ? "That didn't work" : !host.up ? "Not reachable" : `Asking ${p.name} for sizes and prices…`} p={err ?? (!host.up ? "Your computer has to be online for this." : undefined)}>
          {err && (
            <button className="btn line" onClick={() => void load()}>
              Try again
            </button>
          )}
        </Empty>
      </>
    );
  const o = offers;
  const there = sizesAt(o, place);
  const listed = all ? there : few(there, size);
  const picked = there.find((s) => s.id === size);
  const [month, hour] = picked?.prices[place] ?? [0, 0];
  const free = month === 0;
  const price = money(o.currency, month);
  const here = o.places.find((l) => l.id === place)?.label ?? place;
  const system = o.systems.find((s) => s.channel === channel);
  const without = o.systems.find((s) => s.noImage);
  const pauses = o.pauses === "always" || (o.pauses === "choice" && pause);
  const ready = host.up && !!name.trim() && !!picked;
  const pick = (f: () => void) => (setProblem(null), f());

  async function order() {
    const wanted = name.trim();
    try {
      const made = await call<{ name: string }>(client, host.id, "order", { provider: p.id, name: wanted, size, place, pause: o.pauses === "choice" && pause, channel, monthly: month, logins: o.logins });
      await cloud.load();
      replaceRoute(serverPath(host.id, p.id, made.name));
    } catch (e) {
      // The answer may have got lost: if it's being made, it was ordered.
      await cloud.load();
      const at = known.get(host.id)?.data.providers.find((x) => x.id === p.id)?.servers.find((s) => s.name === wanted.toLowerCase() && s.is === "making");
      if (at) return replaceRoute(serverPath(host.id, p.id, at.name));
      throw e;
    }
  }

  return (
    <>
      <Hdr back={back} t="New server" s={p.name} />
      <div className="scroll">
        <Away host={host} />
        {from.length > 1 && (
          <>
            <Sec t="Ordered from" />
            <div style={{ padding: "4px 18px" }}>
              <Seg value={host.id} options={from.map((h) => ({ v: h.id, l: h.name }))} onChange={(id) => replaceRoute(path(id, p.id, "new"))} />
            </div>
          </>
        )}
        <Sec t="Name" />
        <div style={{ padding: "6px 18px" }}>
          <label className="field">
            <input aria-label="Name" autoComplete="off" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={name} onChange={(e) => pick(() => ((typed.current = true), setName(e.target.value)))} />
          </label>
        </div>
        {o.places.length > 1 && (
          <>
            <Sec t="Location" />
            <div className="rows">
              <Row i="globe" l={here} onClick={() => setSheet("place")} />
            </div>
          </>
        )}
        <Sec t="Size" />
        <div className="rows" role="radiogroup" aria-label="Size">
          {listed.map((s) => (
            <Row
              key={s.id}
              icon={<span className={`radio${s.id === size ? " on" : ""}`} />}
              l={`${s.cores} cores · ${s.memory} GB`}
              d={`${s.disk} GB disk${s.arm ? " · ARM" : ""}`}
              v={monthly(money(o.currency, s.prices[place][0]), s.prices[place][0] === 0)}
              label={`${specOf(s)}${s.id === size ? ", chosen" : ""}`}
              chev={false}
              onClick={() => pick(() => setSize(s.id))}
            />
          ))}
          {listed.length < there.length && <Row i="chev" l={`Show all ${there.length} sizes`} cls="pri" chev={false} onClick={() => setAll(true)} />}
        </div>
        <Sec t="WinferOS" />
        <Seg
          value={channel ?? "stable"}
          options={o.systems.map((s) => ({ v: s.channel, l: `${s.channel === "stable" ? "Stable" : "Nebula"}${s.version ? ` ${s.version}` : ""}` }))}
          onChange={(c) => !o.systems.find((s) => s.channel === c)?.noImage && pick(() => setChannel(c))}
        />
        <div className="note">
          {without
            ? `${without.channel === "stable" ? "Stable" : "Nebula"} ${without.version ?? ""} has no disk image, which servers at ${p.name} start from.`
            : `${channel === "nebula" ? "The newest pre-release." : "The last release."} The server stays on this channel when it's updated.`}
        </div>
        {o.pauses === "choice" && (
          <div className="rows">
            <Row i="moon" l="Pause when idle" d={pause ? o.pausing[0] : "It's always on"} c={<Toggle label="Pause when idle" on={pause} onChange={setPause} />} />
          </div>
        )}
        {o.pauses === "always" && (
          <div className="rows">
            <Row i="moon" l="Pauses by itself" d={o.pausing[free ? 1 : 0]} />
          </div>
        )}
        {p.id === "instabox" && <div className="note">{free ? "Your free plan allows one server. instabox picks the location." : "instabox picks the location."}</div>}
        <Sec t="What it gets" />
        <div className="rows">
          <Row i="server" l={`WinferOS ${system?.version ?? ""}`} d={o.made} />
          <SignIns names={o.logins} sub={KEPT} />
        </div>
        {!cloud.data?.on && <div className="note">Setting it up turns on WinferConnect on your computer.</div>}
        <div style={{ height: 12 }} />
      </div>
      <div className="foot" style={{ borderTop: "1px solid var(--line)" }}>
        <Err text={problem} />
        <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
          <div style={{ flex: 1, minWidth: 0 }}>
            <b style={{ fontSize: 18 }}>{monthly(price, free)}</b>
            {!free && <div style={{ fontSize: 12, color: "var(--subtle)" }}>{`${money(o.currency, hour, 4)} an hour${o.pauses === "never" ? "" : " while it runs"}, ${o.taxed ? "with tax" : "plus tax"}`}</div>}
          </div>
          <button className="btn pri" disabled={!ready || !!doing} onClick={() => setSheet("order")}>
            <I n="cart" s="s" />
            {free ? "Create server" : "Order server"}
          </button>
        </div>
      </div>
      {sheet === "place" && (
        <Sheet title="Location" label="Location" onClose={() => setSheet(null)}>
          <div className="scroll">
            <div className="rows">
              {o.places.map((l) => (
                <Row key={l.id} icon={<span className={`radio${l.id === place ? " on" : ""}`} />} l={l.label} chev={false} onClick={() => (pick(() => (setPlace(l.id), setSize(sizeAt(o, l.id, size)))), setSheet(null))} />
              ))}
            </div>
          </div>
        </Sheet>
      )}
      {sheet === "order" && picked && (
        <Confirm title={free ? `Create ${name.trim()}?` : `Order ${name.trim()}?`} yes={free ? "Create server" : `Order for ${monthly(price, false)}`} disabled={!ready} onYes={order} onClose={() => setSheet(null)}>
          <div className="rows">
            <Row i="tag" l={monthly(price, free)} d={o.billed[free ? 1 : 0]} />
            <Row i="server" l={specOf(picked)} d={[o.places.length > 1 && here, `WinferOS ${system?.version ?? ""}`, pauses && "pauses when idle"].filter(Boolean).join(" · ")} />
            <SignIns names={o.logins} sub={KEPT} />
          </div>
          <div className="note">Agents there can do anything on it.</div>
        </Confirm>
      )}
    </>
  );
}

// ---- one server ----

/** ms since the computer's last answer, moving on while `on`. */
function useSince(cloud: Cloud, on: boolean) {
  useTick(on ? 1000 : 0);
  return on ? Math.max(0, Date.now() - cloud.at) : 0;
}

function Steps({ steps, why, since }: { steps: CloudStep[]; why: string | null; since: number }) {
  return (
    <div className="rows">
      {steps.map((s, i) => (
        <Row
          key={i}
          icon={
            <span style={{ width: 18, display: "grid", placeItems: "center", color: s.is === "failed" ? "var(--bad)" : s.is === "next" ? "var(--faint)" : "var(--accent)" }}>
              {s.is === "now" ? <Spin /> : s.is === "next" ? <span className="dot" style={{ background: "currentColor" }} /> : <I n={s.is === "done" ? "check" : "x"} />}
            </span>
          }
          l={<span style={{ color: s.is === "next" ? "var(--subtle)" : undefined }}>{s.text}</span>}
          d={s.is === "failed" ? why : s.more}
          v={s.took != null ? clock(s.took + (s.is === "now" ? since : 0)) : undefined}
        />
      ))}
    </div>
  );
}

function ServerPage({ client, host, p, cloud, name, onChanged }: Props & { name: string; onChanged: () => void }) {
  // (One whose order failed isn't at the provider.)
  const looked = cloud.data?.looked;
  const s = p.servers.find((x) => x.name === name) ?? (looked?.name === name ? looked : undefined);
  const unknown = looked === undefined && !s;
  const { doing, err, run } = useDo();
  const [sheet, setSheet] = useState<"delete" | "setup" | "open" | "pair" | null>(null);
  const [copied, setCopied] = useState(false);
  const since = useSince(cloud, s?.is === "making");
  const back = path(host.id, p.id);
  if (!s)
    return (
      <>
        <Hdr back={back} t={name} s={p.name} />
        <Empty i="cloud" t={p.loading || !p.asked || unknown ? "Asking for your servers…" : "It's gone"} p={p.loading || !p.asked || unknown ? undefined : `There's no server named ${name} at ${p.name} anymore.`} />
      </>
    );
  const at = { provider: p.id, name, ...(s.server && { server: s.server }) };
  const idle = host.up && !busy(s) && !doing;
  const act = (op: CloudOp, more: Record<string, unknown> = {}) => run(op, async () => (await call(client, host.id, op, { ...at, ...more }), cloud.load()));
  const settled = s.is !== "making" && s.is !== "failed";
  const mine = loadPairings().find((x) => s.phones.includes(x.deviceId));

  return (
    <>
      <Hdr
        back={back}
        t={name}
        s={
          <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
            <Logo id={p.id} px={12} /> {p.name} · {s.words}
          </span>
        }
      />
      <div className="scroll">
        <Away host={host} />
        <Err text={err ?? s.failed} />
        {(s.is === "making" || s.is === "failed") && (
          <>
            <Sec t={s.setup?.update ? "Update" : "Setup"} n={s.setup ? clock(s.setup.took + since) : undefined} />
            {s.setup ? <Steps steps={s.setup.steps} why={s.why} since={since} /> : <Err text={s.why} />}
            <div className="note">{s.is === "making" ? `Usually ready after ${p.usually}. You can leave this page, ${host.name} carries on.` : s.left}</div>
          </>
        )}
        {s.trouble && (
          <>
            <Err text={s.trouble.text} />
            {s.trouble.again && (
              <div style={{ padding: "4px 18px 8px" }}>
                <button className="btn sm line" disabled={!idle} onClick={() => (haptic(6), void act("logins"))}>
                  <I n="reload" s="s" />
                  Send again
                </button>
              </div>
            )}
          </>
        )}
        <div className="rows">
          {s.is === "paused" && <Row i="bolt" l="Wake up" d="It's offline until then" cls="pri" chev={false} disabled={!idle} onClick={() => (haptic(6), void act("wake"))} />}
          {s.is === "ready" && <Row i="folder" l="Open workspace" d={s.up ? "A folder there, or a repository to clone" : "It isn't connected right now"} cls="pri" disabled={!idle || !s.up} onClick={() => setSheet("open")} />}
          {s.is === "failed" && s.there && <Row i="reload" l="Set up again" d="Goes on where it stopped" cls="pri" chev={false} disabled={!idle} onClick={() => setSheet("setup")} />}
          {s.is === "failed" && !s.there && <Row i="reload" l="Try again" cls="pri" disabled={!idle} onClick={() => go(path(host.id, p.id, "new"))} />}
        </div>
        <Sec t="Server" />
        <div className="rows">
          {(s.size || s.place) && <Row i="server" l={s.size || "Server"} d={s.place} />}
          {s.price && <Row i="tag" l={monthly(s.price, s.free)} d={s.billed} />}
          {s.channel && <Row i="info" l={`WinferOS${!settled && s.setup?.os ? ` ${s.setup.os}` : ""}`} d={`${s.channel === "stable" ? "Stable" : "Nebula"} channel`} />}
          {s.pauses && <Row i="moon" l="Pauses by itself" d={s.pauses} />}
          {s.setup && !s.linked && <SignIns names={s.setup.logins} sub={KEPT} />}
          {s.linked && <Row i="link" l="Linked" d={s.linked} />}
        </div>
        {settled && s.is !== "deleting" && (
          <>
            <Sec t="Use it" />
            <div className="rows">
              {mine ? (
                <Row i="smartphone" l="Paired with this phone" d="Its threads show here, also with your computer off" onClick={() => go(`/settings/machine/${encodeURIComponent(mine.deviceId)}`)} />
              ) : (
                <Row i="smartphone" l="Use it on this phone" d="Pairs them, to start and follow threads there directly" disabled={!idle || !s.up} onClick={() => setSheet("pair")} />
              )}
              {s.ssh && (
                <Row
                  i="term"
                  l="Copy SSH command"
                  d={<span style={{ fontFamily: "var(--mono)", wordBreak: "break-all" }}>{s.ssh}</span>}
                  v={copied ? "Copied" : undefined}
                  chev={false}
                  onClick={() => void navigator.clipboard?.writeText(s.ssh!).then(() => (setCopied(true), setTimeout(() => setCopied(false), 1500)))}
                />
              )}
            </div>
          </>
        )}
        <div className="rows" style={{ marginTop: 14 }}>
          {settled && <Row i="refresh" l="Update" d={s.updates} chev={false} disabled={!idle} onClick={() => setSheet("setup")} />}
          {s.there && s.is !== "making" && <Row i="trash" l="Delete server" d="With everything on it. Work that wasn't pushed is lost." cls="dang" chev={false} disabled={!idle} onClick={() => setSheet("delete")} />}
        </div>
        <div style={{ height: 16 }} />
      </div>
      {sheet === "delete" && (
        <Confirm title={`Delete ${name}?`} text={s.deletes} yes="Delete server" danger onYes={async () => (await call(client, host.id, "delete", at), cloud.load())} onClose={() => setSheet(null)} />
      )}
      {sheet === "setup" && <SetUp client={client} host={host} cloud={cloud} s={s} at={at} onClose={() => setSheet(null)} />}
      {sheet === "open" && <Folders client={client} host={host} at={at} name={name} phone={mine?.deviceId ?? null} onClose={() => setSheet(null)} />}
      {sheet === "pair" && (
        <Confirm
          title={`Use ${name} on this phone?`}
          text={`This phone gets a key of its own to ${name}. Its projects and threads then show next to those of your computer, and work with that one off.`}
          yes="Pair"
          onYes={async () => {
            const { link } = await call<{ link: string }>(client, host.id, "pair", at);
            // The one that notifies stays the one that notifies.
            const before = activeId() ?? loadPairings()[0]?.deviceId;
            addPairing({ ...parsePairPayload(link, location.origin), server: true });
            if (before) setActive(before);
            onChanged();
          }}
          onClose={() => setSheet(null)}
        />
      )}
    </>
  );
}

interface Quote {
  about: string;
  update: boolean;
  logins: string[];
}
/** The question before an update or another setup, as the computer words it. */
function SetUp({ client, host, cloud, s, at, onClose }: { client: DesktopClient; host: Host; cloud: Cloud; s: CloudServer; at: Record<string, unknown>; onClose: () => void }) {
  const [quote, setQuote] = useState<Quote | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    let gone = false;
    call<Quote>(client, host.id, "quote", at).then(
      (q) => !gone && setQuote(q),
      (e) => !gone && setErr(why(e)),
    );
    return () => void (gone = true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const update = quote?.update ?? s.is !== "failed";
  return (
    <Confirm
      title={update ? `Update ${s.name}?` : `Set ${s.name} up again?`}
      text={quote?.about}
      yes={update ? "Update" : "Set up"}
      disabled={!quote}
      onYes={async () => (await call(client, host.id, "setup", { ...at, logins: quote!.logins }), cloud.load())}
      onClose={onClose}
    >
      {!quote && !err && <Row icon={<Spin />} l="Looking it up…" />}
      <Err text={err} />
      {quote && (
        <div className="rows">
          <SignIns names={quote.logins} sub={KEPT} />
        </div>
      )}
    </Confirm>
  );
}

interface Listing {
  path: string;
  parent?: string;
  dirs?: { name: string; git: boolean }[];
}
/** A folder there as a workspace, or a repository cloned into it. */
function Folders({ client, host, at, name, phone, onClose }: { client: DesktopClient; host: Host; at: Record<string, unknown>; name: string; phone: string | null; onClose: () => void }) {
  const [here, setHere] = useState<Listing | null>(null);
  const [text, setText] = useState("");
  const [opened, setOpened] = useState<{ workspace?: string; name?: string } | null>(null);
  const [key, setKey] = useState<string | null>(null);
  const [cloned, setCloned] = useState(false);
  const { doing, err, run } = useDo();
  const list = (to: string) => run("list", async () => (setHere(await call<Listing>(client, host.id, "folders", { ...at, path: to })), setText("")));
  useEffect(() => {
    void list("~");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const url = isGitUrl(text);
  const isPath = /^[~/]/.test(text.trim());
  const shown = (here?.dirs ?? []).filter((d) => url || isPath || d.name.toLowerCase().includes(text.trim().toLowerCase()));
  const open = () => run("open", async () => setOpened(await call(client, host.id, "open", { ...at, path: here!.path })));
  const clone = () => (setCloned(true), run("clone", async () => setOpened(await call(client, host.id, "clone", { ...at, path: here!.path, url: text.trim() }))));

  if (opened)
    return (
      <Sheet title="Workspace opened" label="Workspace opened" onClose={onClose}>
        <div style={{ padding: "2px 18px 10px", fontSize: 14.5, lineHeight: 1.5, color: "var(--muted)" }}>
          {opened.name ? `“${opened.name}”` : "It"} is a workspace on {name} now.{!phone && " To start threads there from this phone, pair them first: “Use it on this phone”."}
        </div>
        <div className="foot">
          {phone && opened.workspace && (
            <button className="btn pri wide" onClick={() => go(`/start/${encodeURIComponent(qualify(phone, opened.workspace!))}`)}>
              Start a thread there
            </button>
          )}
          <button className="btn line wide" onClick={onClose}>
            Done
          </button>
        </div>
      </Sheet>
    );
  return (
    <Sheet title="Open workspace" sub={name} label="Open workspace" onClose={onClose}>
      <form
        style={{ padding: "0 18px 6px" }}
        onSubmit={(e) => {
          e.preventDefault();
          if (doing) return;
          if (url && here) void clone();
          else if (isPath) void list(text.trim());
        }}
      >
        <label className="field">
          <I n="search" s="s" />
          <input aria-label="Filter, folder path or git URL" placeholder="Filter, a path, or a git URL" autoComplete="off" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={text} onChange={(e) => setText(e.target.value)} />
        </label>
      </form>
      <Err text={err} />
      {err && cloned && (
        <div style={{ padding: "2px 18px 6px" }}>
          <button className="btn sm line" disabled={!!doing} onClick={() => void run("key", async () => setKey((await call<{ key: string }>(client, host.id, "key", at)).key))}>
            <I n="key" s="s" />
            Show its deploy key
          </button>
        </div>
      )}
      {key && <Row i="copy" l="Copy the deploy key" d="Add it to the repository with read access, then clone again" chev={false} onClick={() => void navigator.clipboard?.writeText(key)} />}
      <div className="scroll" style={{ minHeight: 220 }}>
        <div className="rows">
          {here?.parent && !text && <Row i="up" l=".." d={here.parent} disabled={!!doing} chev={false} onClick={() => void list(here.parent!)} />}
          {!url && shown.map((d) => <Row key={d.name} i={d.git ? "branch" : "folder"} l={d.name} disabled={!!doing} onClick={() => void list(joinPath(here!.path, d.name))} />)}
          {!here && doing === "list" && <Row icon={<Spin />} l={`Asking ${name}…`} />}
        </div>
        {here && !shown.length && !url && !isPath && <div className="note">{text ? "No folder matches." : "No folders in here."}</div>}
      </div>
      <div className="foot">
        <div style={{ fontSize: 12.5, color: "var(--subtle)", fontFamily: "var(--mono)", wordBreak: "break-all" }}>{here?.path ?? "~"}</div>
        <button className="btn pri wide" disabled={!here || !!doing} onClick={() => void (url ? clone() : isPath ? list(text.trim()) : open())}>
          {(doing === "open" || doing === "clone") && <Spin />}
          {url ? (doing === "clone" ? "Cloning…" : "Clone it in here") : isPath ? "Go there" : "Open this folder"}
        </button>
      </div>
    </Sheet>
  );
}
