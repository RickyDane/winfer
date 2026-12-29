import { Suspense, lazy, useEffect, useMemo, useRef, useState } from "react";
import type { DesktopClient } from "./client";
import { RelayClient } from "./connection";
import { go, tabOf, useClient, useRoute } from "./hooks";
import { MockClient } from "./mock";
import { MultiClient } from "./multi";
import { activePairing, addPairing, loadPairings, parsePairPayload, removePairing } from "./pairing";
import { Threads } from "./screens/Threads";
import { Start } from "./screens/Start";
import { Island } from "./screens/Island";
import { Nav } from "./ui/kit";
import { usePickedHome } from "./ui/sections";
import { Home } from "./screens/Home";
import { Pair, Revoked } from "./screens/Pair";
import { REVOKED } from "./ui/conn";
import { Settings } from "./screens/Settings";
import { TaskView } from "./screens/TaskView";
import { Thread } from "./screens/Thread";
import { findTask, resolveTaskThread } from "./screens/tasks";
import { Usage } from "./screens/Usage";
import { Android } from "./screens/Android";
import { Browser } from "./screens/Browser";
import { Files } from "./screens/Files";
import { Changes } from "./screens/Changes";
import { Overview, Project } from "./screens/Overview";
import { RecordingStrip, Transcripts, onlyMachine } from "./screens/Transcripts";
import { recorder, setOnlyMachine, useRecorder } from "./recorder";
// xterm is big: only loaded when a terminal opens.
const Term = lazy(() => import("./screens/Term").then((m) => ({ default: m.Term })));

setOnlyMachine(onlyMachine);

const MOCK = new URLSearchParams(location.search).has("mock");
/** `?mock=2`: a fake desktop and server, to try the combined view; `?mock=3` adds a second desktop (with its own Home). */
const MOCK_MACHINES = Number(new URLSearchParams(location.search).get("mock")) || 1;

/** Every paired machine at once: one relay connection each, merged into one view. */
function makeClient(): DesktopClient | null {
  if (MOCK) {
    if (MOCK_MACHINES < 2) return new MockClient();
    const members = Array.from({ length: MOCK_MACHINES }, (_, i) => {
      const server = i > 0 && i !== 2;
      const name = server ? `Mock server ${i}` : i ? "Mock laptop" : "Mock desktop";
      return { id: `mock${i}`, name, client: new MockClient(name, server) };
    });
    members.forEach((m, i) => (m.client.themed = i === 0));
    return new MultiClient(members, "mock0");
  }
  const primary = activePairing();
  if (!primary) return null;
  const all = loadPairings();
  if (all.length < 2) return new RelayClient(primary);
  return new MultiClient(
    all.map((p) => {
      const client = new RelayClient(p);
      client.themed = p.deviceId === primary.deviceId;
      return { id: p.deviceId, name: p.name, client };
    }),
    primary.deviceId,
  );
}

/** Consume a `#p=…` pair link: store it, then strip the secret from the URL. */
function consumePairLink(): string | null {
  if (!/^#p=/.test(location.hash)) return null;
  try {
    addPairing(parsePairPayload(location.hash, location.origin));
    history.replaceState(null, "", location.pathname + location.search + "#/");
    return null;
  } catch (e) {
    history.replaceState(null, "", location.pathname + location.search + "#/pair");
    return (e as Error).message;
  }
}

export function App() {
  const [pairError, setPairError] = useState(consumePairLink);
  const [version, setVersion] = useState(0);
  const route = useRoute();

  useEffect(() => {
    // Only a pair link changes the pairing; ordinary navigation must keep the connection.
    const on = () => {
      if (!/^#p=/.test(location.hash)) return;
      const err = consumePairLink();
      setPairError(err);
      if (!err) setVersion((v) => v + 1);
    };
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);

  // Rebuilt when pairings change (pair, unpair, another primary): `version` bumps then.
  const client = useMemo<DesktopClient | null>(makeClient, [version]);
  // Close a client only once it's been replaced: StrictMode's rehearsal cleanup must not close the live one.
  const live = useRef(client);
  useEffect(() => void (client && recorder.attach(client)), [client]);
  useEffect(() => {
    live.current = client;
    return () => void setTimeout(() => live.current !== client && client?.close());
  }, [client]);

  const changed = () => setVersion((v) => v + 1);

  if (!client || route.name === "pair")
    return (
      <div className="app">
        <Pair
          error={pairError}
          canCancel={!!client}
          onPaired={() => {
            setPairError(null);
            changed();
            go("/");
          }}
        />
      </div>
    );
  return <Screens client={client} mock={MOCK} onChanged={changed} />;
}

function Screens({ client, mock, onChanged }: { client: DesktopClient; mock: boolean; onChanged: () => void }) {
  const route = useRoute();
  const state = useClient(client); // a notification's bare pane id resolves once its machine lists it
  const paneId = route.name === "pane" ? (client.canonicalId?.(route.id) ?? route.id) : null;
  // A notification, banner or copied link to a Home chat opens it on its tab.
  const homeId = route.name === "home" ? route.id : state.panes.find((p) => p.id === paneId)?.home ? paneId! : undefined;
  const onHome = route.name === "home" || !!homeId;
  const pickedHome = usePickedHome();
  const homes = state.panes.filter((p) => p.home);
  const openPaneId =
    (onHome ? (homes.find((p) => p.id === homeId || (!homeId && `pane:${p.id}` === pickedHome)) ?? homes[0])?.id : null) ??
    paneId ??
    (route.name === "task"
      ? (() => {
          const found = findTask(state.panes, route.id);
          return found ? (resolveTaskThread(found.task, found.home, state.panes, route.paneId)?.id ?? null) : null;
        })()
      : null);
  const tab = tabOf(route);
  const rec = useRecorder();
  const revoked = state.machines.length <= 1 && !!state.error && REVOKED.test(state.error);
  const others = loadPairings().filter((p) => p.deviceId !== activePairing()?.deviceId);
  const screen = revoked ? (
    <Revoked
      name={state.welcome?.desktop ?? activePairing()?.name ?? "Your computer"}
      others={others.length ? others[0].name : null}
      onUnpair={() => {
        const a = activePairing();
        if (a) removePairing(a.deviceId);
        onChanged();
      }}
    />
  ) :
    route.name === "settings" || route.name === "machine" || route.name === "connected" || route.name === "cloud" ? (
      <Settings client={client} mock={mock} onChanged={onChanged} route={route} />
    ) : route.name === "usage" ? (
      <Usage client={client} />
    ) : route.name === "transcripts" ? (
      <Transcripts client={client} machine={route.machine} id={route.id} />
    ) : onHome ? (
      <Home client={client} id={homeId} />
    ) : route.name === "overview" ? (
      <Overview client={client} />
    ) : route.name === "project" ? (
      <Project key={route.workspaceId} client={client} workspaceId={route.workspaceId} />
    ) : route.name === "browser" ? (
      <Browser key={route.workspaceId} client={client} workspaceId={route.workspaceId} />
    ) : route.name === "android" ? (
      <Android key={route.workspaceId ?? ""} client={client} workspaceId={route.workspaceId} />
    ) : route.name === "terminal" ? (
      <Suspense fallback={<div className="view" />}>
        <Term key={route.paneId} client={client} workspaceId={route.workspaceId} paneId={route.paneId} />
      </Suspense>
    ) : route.name === "files" ? (
      <Files key={route.workspaceId + (route.path ?? "")} client={client} workspaceId={route.workspaceId} path={route.path} />
    ) : route.name === "changes" ? (
      <Changes key={route.paneId + (route.path ?? "")} client={client} paneId={route.paneId} path={route.path} />
    ) : route.name === "start" ? (
      <Start client={client} workspaceId={route.workspaceId} />
    ) : route.name === "task" ? (
      <TaskView key={route.id} client={client} taskId={route.id} pickedPaneId={route.paneId} />
    ) : paneId ? (
      <Thread key={paneId} client={client} paneId={paneId} />
    ) : (
      <Threads client={client} />
    );
  return (
    <div className="app">
      {rec.active && route.name !== "transcripts" && <RecordingStrip rec={rec} />}
      <div className={`view${tab && !revoked ? " over-nav" : ""}`}>{screen}</div>
      {tab && !revoked && <Nav client={client} active={tab} />}
      <Island client={client} openPaneId={openPaneId} />
    </div>
  );
}
