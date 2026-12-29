import { useEffect } from "react";
import type { DesktopClient } from "../client";
import { haptic, replaceRoute, useClient } from "../hooks";
import { ConnStrip, Empty, LT } from "../ui/kit";
import { UsageButton } from "../ui/UsageSheet";
import { pickHome, usePickedHome } from "../ui/sections";
import { homesOf, threadItems } from "../ui/threadList";
import { Thread } from "./Thread";
import { StatusMark } from "./Threads";

/**
 * The Home tab: the chat with a computer's Home orchestrator. With several computers, a tab for each
 * above it (its mark says when one asks or works). `id`: a link to one of them, which picks it.
 */
export function Home({ client, id }: { client: DesktopClient; id?: string }) {
  const state = useClient(client);
  const picked = usePickedHome();
  useEffect(() => {
    if (!id) return;
    pickHome(`pane:${id}`);
    replaceRoute("/home");
  }, [id]);
  const homes = homesOf(threadItems(state.panes));
  const shown = homes.find((h) => h.key === (id ? `pane:${id}` : picked)) ?? homes[0];

  if (!shown?.pane)
    return (
      <>
        <LT t="Home" r={<UsageButton client={client} />} />
        <ConnStrip client={client} />
        {state.socket === "open" && state.desktopOnline !== null ? (
          <Empty i="home" t="No Home yet" p="Home is the chat above all your projects. It shows up here once a desktop with WinferCode is connected; servers have none." />
        ) : (
          <div className="load"><span className="spin" /> Connecting…</div>
        )}
      </>
    );
  const several = homes.length > 1;
  return (
    <Thread
      key={shown.key}
      client={client}
      paneId={shown.pane.id}
      sub={several ? "" : (shown.machine ?? state.welcome?.desktop ?? "")}
      tab={{
        right: <UsageButton client={client} />,
        below: several && (
          <div className="homes" role="tablist" aria-label="Home on">
            {homes.map((h) => (
              <button key={h.key} role="tab" aria-selected={h === shown} className={`chip${h === shown ? " on" : ""}`} onClick={() => (haptic(5), pickHome(h.key))}>
                <StatusMark it={h} />
                {h.machine ?? "This computer"}
              </button>
            ))}
          </div>
        ),
      }}
    />
  );
}
