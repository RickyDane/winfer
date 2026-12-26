import { useEffect, useRef, useState, type ChangeEvent } from "react";
import type { DesktopMsg, PhoneMsg, UploadedFile } from "../protocol";
import { fileSize, tooBig, uploadFiles, type UploadTarget } from "../upload";
import { I } from "./icons";
import { Row, Sheet } from "./kit";

/** The files picked for a composer's next message. Render `inputs` once; `AttachSheet` opens them. */
export function useAttachments(onError: (error: string) => void) {
  const [files, setFiles] = useState<File[]>([]);
  const [progress, setProgress] = useState<{ sent: number; total: number } | null>(null);
  const any = useRef<HTMLInputElement>(null);
  const photos = useRef<HTMLInputElement>(null);
  const camera = useRef<HTMLInputElement>(null);

  const picked = (e: ChangeEvent<HTMLInputElement>) => {
    const chosen = Array.from(e.target.files ?? []);
    // Cleared, so the same file can be picked again after it was removed.
    e.target.value = "";
    const big = chosen.map(tooBig).find(Boolean);
    if (big) onError(big);
    setFiles((current) => [...current, ...chosen.filter((f) => !tooBig(f))]);
  };

  return {
    files,
    progress,
    remove: (gone: File[]) => setFiles((current) => current.filter((f) => !gone.includes(f))),
    /** Sends the files to the machine of `to`; they stay picked until removed, for another try. */
    upload: async (request: (msg: PhoneMsg) => Promise<DesktopMsg>, to: UploadTarget, machine?: string): Promise<UploadedFile[]> => {
      try {
        return await uploadFiles(request, to, files, (sent, total) => setProgress({ sent, total }), machine);
      } finally {
        setProgress(null);
      }
    },
    open: { camera: () => camera.current?.click(), photos: () => photos.current?.click(), any: () => any.current?.click() },
    inputs: (
      <>
        <input ref={any} type="file" multiple hidden onChange={picked} />
        <input ref={photos} type="file" accept="image/*" multiple hidden onChange={picked} />
        <input ref={camera} type="file" accept="image/*" capture="environment" hidden onChange={picked} />
      </>
    ),
  };
}
export type Attachments = ReturnType<typeof useAttachments>;

function Thumb({ file }: { file: File }) {
  const [url, setUrl] = useState<string>();
  useEffect(() => {
    const u = URL.createObjectURL(file);
    setUrl(u);
    return () => URL.revokeObjectURL(u);
  }, [file]);
  return <i style={url ? { background: `center / cover url("${url}")` } : undefined} />;
}

/** The picked files over the composer's text (its `att`), and how far they are while they're sent. */
export function AttachList({ attach, busy }: { attach: Attachments; busy: boolean }) {
  const { files, progress, remove } = attach;
  if (!files.length && !progress) return null;
  return (
    <div className="att">
      {files.map((f, i) => (
        <span key={`${f.name}-${i}`} title={f.name}>
          {f.type.startsWith("image/") ? <Thumb file={f} /> : <I n="file" s="xs" />}
          <span className="ell" style={{ maxWidth: 140 }}>
            {f.name}
          </span>
          <small style={{ color: "var(--subtle)" }}>{fileSize(f.size)}</small>
          {!busy && (
            <button aria-label={`Remove ${f.name}`} onClick={() => remove([f])}>
              <I n="x" />
            </button>
          )}
        </span>
      ))}
      {progress && <span>Sending files… {progress.total ? Math.round((progress.sent / progress.total) * 100) : 0}%</span>}
    </div>
  );
}

/** Where to attach from: the camera, photos, files, or the clipboard's text (`onPaste`). */
export function AttachSheet({ attach, onPaste, onError, onClose }: { attach: Attachments; onPaste: (text: string) => void; onError: (error: string) => void; onClose: () => void }) {
  return (
    <Sheet label="Attach" title="Attach" onClose={onClose}>
      <div className="rows">
        <Row i="camera" l="Take photo" chev={false} onClick={() => (onClose(), attach.open.camera())} />
        <Row i="image" l="Photo library" chev={false} onClick={() => (onClose(), attach.open.photos())} />
        <Row i="file" l="Files" chev={false} onClick={() => (onClose(), attach.open.any())} />
        <Row
          i="paste"
          l="Paste from clipboard"
          chev={false}
          onClick={() => {
            onClose();
            void navigator.clipboard
              ?.readText()
              .then((t) => t && onPaste(t))
              .catch(() => onError("The clipboard can't be read here. Long-press the message field and paste."));
          }}
        />
      </div>
      <div style={{ height: 6 }} />
    </Sheet>
  );
}
