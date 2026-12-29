// The compact form of a message (docs/mobile/protocol.md, "Compact form"; the desktop's is
// src-tauri/src/mobile/compact.rs): bytes a message carries as base64 travel as they are, and what's
// worth it is compressed. The rest of the app sees the same JSON.
import { b64Encode, utf8 } from "./b64";

/** What a side that reads this form lists in `caps`. */
export const CAP = "compact";

const ZIPPED = 1;
/** Smaller than this, compressing saves a few bytes at best. */
const WORTH_IT = 256;
/** Where in a message its bytes are: `data`, or `value.data`. */
const DATA = 1;
const VALUE_DATA = 2;

type Bytes = Uint8Array<ArrayBuffer>;
type Fields = Record<string, unknown>;

/** Browsers from before 2023 can't inflate: they keep the old form. */
export const readsCompact = (() => {
  try {
    new DecompressionStream("deflate-raw");
    new CompressionStream("deflate-raw");
    return true;
  } catch {
    return false;
  }
})();

const through = async (bytes: Bytes, by: GenericTransformStream): Promise<Bytes> =>
  new Uint8Array(await new Response(new Blob([bytes]).stream().pipeThrough(by as ReadableWritablePair<Bytes, Bytes>)).arrayBuffer());

function join(...parts: Uint8Array[]): Bytes {
  const out = new Uint8Array(new ArrayBuffer(parts.reduce((n, p) => n + p.length, 0)));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

function size(n: number): Bytes {
  const out = new Uint8Array(new ArrayBuffer(4));
  new DataView(out.buffer).setUint32(0, n);
  return out;
}

const sizeAt = (b: Bytes, at: number) => new DataView(b.buffer, b.byteOffset).getUint32(at);

/** Standard base64 → bytes; null unless it comes back the same. */
function bytesOf(data: unknown): Bytes | null {
  if (typeof data !== "string" || !data || data.length % 4) return null;
  try {
    const bin = atob(data);
    const out = new Uint8Array(new ArrayBuffer(bin.length));
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return btoa(bin) === data ? out : null;
  } catch {
    return null;
  }
}

export async function pack(msg: object): Promise<Bytes> {
  const { data, ...rest } = msg as Fields;
  const bytes = bytesOf(data);
  const json = utf8(JSON.stringify(bytes ? rest : msg));
  const body = bytes ? join(size(json.length), json, bytes) : json;
  const head = (bytes ? DATA : 0) << 1;
  // Uploads are mostly pictures, compressed already.
  if (body.length >= WORTH_IT && (msg as Fields).t !== "upload") {
    const zipped = await through(body, new CompressionStream("deflate-raw"));
    if (zipped.length + 4 < body.length) return join(Uint8Array.of(head | ZIPPED), size(body.length), zipped);
  }
  return join(Uint8Array.of(head), body);
}

/** Throws when it isn't a message in this form. */
export async function unpack(packed: Bytes): Promise<unknown> {
  const head = packed[0];
  const body = head & ZIPPED ? await through(packed.subarray(5), new DecompressionStream("deflate-raw")) : packed.subarray(1);
  const spot = head >> 1;
  const read = (b: Bytes) => JSON.parse(new TextDecoder().decode(b));
  if (!spot) return read(body);
  const end = 4 + sizeAt(body, 0);
  const msg = read(body.subarray(4, end));
  const holder = spot === DATA ? msg : spot === VALUE_DATA ? msg.value : null;
  if (!holder || end > body.length) throw new Error("not a message");
  holder.data = b64Encode(body.subarray(end));
  return msg;
}
