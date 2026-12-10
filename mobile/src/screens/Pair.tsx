// Pairing: the first-run welcome, scanning the QR code winfer shows, pasting its link, an
// expired or bad link, and the paired screen that offers notifications.
import { useEffect, useRef, useState } from "react";
import { go, haptic, useRoute } from "../hooks";
import { addPairing, loadPairings, parsePairPayload } from "../pairing";
import { I, PMark } from "../ui/icons";
import { Hdr } from "../ui/kit";

/** The camera can read QR codes here (Chrome on Android; not Safari). */
const canScan = () => typeof window !== "undefined" && "BarcodeDetector" in window && !!navigator.mediaDevices?.getUserMedia;

interface Detector {
  detect(src: HTMLVideoElement): Promise<{ rawValue: string }[]>;
}

/** Full-screen camera that reports the first QR code it reads. */
function Scanner({ onCode, onClose, onPaste }: { onCode: (text: string) => void; onClose: () => void; onPaste: () => void }) {
  const video = useRef<HTMLVideoElement>(null);
  const [err, setErr] = useState<string | null>(null);
  const [torch, setTorch] = useState(false);
  const stream = useRef<MediaStream | null>(null);
  useEffect(() => {
    let stop = false;
    let timer = 0;
    const Ctor = (window as unknown as { BarcodeDetector: new (o: { formats: string[] }) => Detector }).BarcodeDetector;
    const detector = new Ctor({ formats: ["qr_code"] });
    navigator.mediaDevices
      .getUserMedia({ video: { facingMode: "environment" } })
      .then((s) => {
        if (stop) return s.getTracks().forEach((t) => t.stop());
        stream.current = s;
        const v = video.current!;
        v.srcObject = s;
        void v.play();
        const tick = async () => {
          if (stop) return;
          try {
            const [hit] = await detector.detect(v);
            if (hit?.rawValue) return onCode(hit.rawValue);
          } catch {
            /* not ready yet */
          }
          timer = window.setTimeout(tick, 250);
        };
        void tick();
      })
      .catch(() => setErr("Allow the camera to scan, or paste the link instead."));
    return () => {
      stop = true;
      clearTimeout(timer);
      stream.current?.getTracks().forEach((t) => t.stop());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const toggleTorch = () => {
    const track = stream.current?.getVideoTracks()[0];
    const next = !torch;
    track?.applyConstraints({ advanced: [{ torch: next } as MediaTrackConstraintSet] }).then(() => setTorch(next), () => {});
  };
  return (
    <div className="scan">
      <video ref={video} playsInline muted />
      <div className="hdr" style={{ color: "#fff", position: "relative" }}>
        <button className="ib" style={{ color: "#fff" }} aria-label="Close" onClick={onClose}>
          <I n="x" />
        </button>
        <span className="sp" />
        <button className="ib" style={{ color: "#fff" }} aria-label="Torch" aria-pressed={torch} onClick={toggleTorch}>
          <I n="bolt" />
        </button>
      </div>
      <div className="vf">
        <i />
        <i />
        <i />
        <i />
        <span className="scanl" />
      </div>
      <div className="scan-tx">
        {err ?? "Point at the QR code in winfer"}
        <div>Settings → Mobile → Pair phone</div>
      </div>
      <div className="foot" style={{ marginTop: "auto", position: "relative" }}>
        <button className="btn wide" style={{ background: "rgba(255,255,255,.14)", color: "#fff" }} onClick={onPaste}>
          <I n="paste" s="s" />
          Paste link instead
        </button>
      </div>
    </div>
  );
}

export function Pair({ error, canCancel, onPaired }: { error: string | null; canCancel: boolean; onPaired: () => void }) {
  const r = useRoute();
  const step = r.name === "pair" ? r.step : "welcome";
  const [link, setLink] = useState("");
  const [err, setErr] = useState<string | null>(error);
  const [scanning, setScanning] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [hint, setHint] = useState(false);

  function pair(text: string) {
    try {
      const p = parsePairPayload(text, location.origin);
      addPairing(p);
      haptic([8, 40, 8]);
      setScanning(false);
      setErr(null);
      setDone(p.name);
    } catch (e) {
      setScanning(false);
      setErr((e as Error).message);
      if (step !== "paste") go("/pair/paste");
    }
  }
  async function pasteFromClipboard() {
    try {
      const t = await navigator.clipboard.readText();
      if (t) setLink(t.trim());
    } catch {
      /* not allowed: the field takes a paste */
    }
  }

  if (done)
    return (
      <>
        <div className="empty">
          <span className="mark" style={{ color: "var(--ok)" }}>
            <I n="check" />
          </span>
          <h2>Paired with {done}</h2>
          <p>Its projects and threads show up here now. Turn on notifications so you hear when a thread needs you.</p>
        </div>
        <div className="foot">
          <button className="btn pri wide" onClick={() => (onPaired(), go("/settings/notifications"))}>
            <I n="bell" s="s" />
            Turn on notifications
          </button>
          <button className="btn ghost wide" onClick={onPaired}>
            Not now
          </button>
        </div>
      </>
    );

  if (scanning) return <Scanner onCode={pair} onClose={() => setScanning(false)} onPaste={() => (setScanning(false), go("/pair/paste"))} />;

  if (step === "paste")
    return (
      <>
        <Hdr back="/pair" t="Paste pair link" center r={<span style={{ width: 44 }} />} />
        <div style={{ padding: "14px 18px", display: "flex", flexDirection: "column", gap: 10 }}>
          <label className={`field${err ? " err" : ""}`}>
            <I n="link" s="s" />
            <input
              value={link}
              placeholder="https://…/m#p=…"
              aria-label="Pair link"
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              inputMode="url"
              enterKeyHint="go"
              onChange={(e) => {
                setLink(e.target.value);
                setErr(null);
              }}
              onKeyDown={(e) => e.key === "Enter" && link.trim() && pair(link)}
            />
            {!link && "clipboard" in navigator && (
              <button className="btn sm ghost" onClick={() => void pasteFromClipboard()}>
                Paste
              </button>
            )}
          </label>
          {err ? (
            <div className="ferr" role="alert">
              <I n="alert" />
              <span>{err}</span>
            </div>
          ) : (
            <div className="note" style={{ padding: 0 }}>
              Copy it on your computer: winfer → Settings → Mobile → Pair phone → Copy link. Links work for 10 minutes.
            </div>
          )}
        </div>
        <span className="sp" />
        <div className="foot">
          <button className="btn pri wide" disabled={!link.trim()} onClick={() => pair(link)}>
            Pair
          </button>
          {canCancel && (
            <button className="btn ghost wide" onClick={() => go("/")}>
              Cancel
            </button>
          )}
        </div>
      </>
    );

  const first = !loadPairings().length;
  return (
    <>
      {canCancel && <Hdr back="/settings" t="" />}
      <div className="empty" style={{ justifyContent: "flex-end", paddingBottom: 10 }}>
        <span className="mark">
          <PMark p="winfer" px={28} />
        </span>
        <h2 style={{ fontSize: 24 }}>{first ? "Your threads, in your pocket" : "Pair another machine"}</h2>
        <p>Approve, answer and start agent threads on your computers from here.</p>
        <div className="steps">
          <div>
            <span className="n">1</span>
            <span>
              On your computer open <b>winfer → Settings → Mobile → Pair phone</b>
            </span>
          </div>
          <div>
            <span className="n">2</span>
            <span>Scan the QR code it shows{canScan() ? "" : " with your phone's Camera app"}</span>
          </div>
        </div>
        {err && (
          <div className="ferr" role="alert" style={{ marginTop: 10 }}>
            <I n="alert" />
            <span>{err}</span>
          </div>
        )}
        {hint && <div className="note">Open the Camera app, point it at the code and tap the link it shows. winfer opens paired.</div>}
      </div>
      <div className="foot">
        <button className="btn pri wide" onClick={() => (haptic(6), canScan() ? setScanning(true) : setHint(true))}>
          <I n="camera" s="s" />
          Scan QR code
        </button>
        <button className="btn line wide" onClick={() => go("/pair/paste")}>
          <I n="paste" s="s" />
          Paste pair link
        </button>
        <div className="lock">
          <I n="lock" />
          End-to-end encrypted · the relay only sees ciphertext
        </div>
      </div>
    </>
  );
}

/** This phone was removed by its only machine: pair again, or keep the others. */
export function Revoked({ name, others, onUnpair }: { name: string; others: string | null; onUnpair: () => void }) {
  return (
    <>
      <div className="empty">
        <span className="mark">
          <I n="lock" />
        </span>
        <h2>This phone was unpaired</h2>
        <p>{name} removed this phone. Pair again from winfer on your computer to reconnect.</p>
      </div>
      <div className="foot">
        <button className="btn pri wide" onClick={() => (onUnpair(), go("/pair"))}>
          <I n="camera" s="s" />
          Pair again
        </button>
        {others && (
          <button className="btn line wide" onClick={() => (onUnpair(), go("/"))}>
            Use {others} only
          </button>
        )}
      </div>
    </>
  );
}
