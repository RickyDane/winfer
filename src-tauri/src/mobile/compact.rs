//! The compact form of a message, for peers that said they read it ([`CAP`]): bytes a message carries as
//! base64 travel as they are, and what's worth it is compressed. The layers above see the same JSON. For
//! the phones (relay.rs) and, included from there, between machines (native/crates/winfer-connect).
//!
//! Byte 0 says what follows: bit 0, it's compressed (4 bytes of size, big-endian, then the stream); bits
//! 1-2, where the bytes were ([`Spot`]). With bytes, the JSON's length (4 bytes, big-endian) comes first,
//! then the JSON without them, then the bytes; without, just the JSON.
//!
//! Every message is compressed by itself: a shared window would let the sizes of later ones tell about
//! earlier ones.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

/// What a side that reads this form lists in `caps`.
pub const CAP: &str = "compact";

const ZIPPED: u8 = 1;
/// Smaller than this, compressing saves a few bytes at best.
const WORTH_IT: usize = 256;

/// Where in a message its bytes are.
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    None = 0,
    /// `data`
    Data = 1,
    /// `value.data` (the answer to a request)
    ValueData = 2,
}

/// Takes the base64 text out of `holder.data`, as bytes. Only what comes back the same: the engine
/// refuses any other spelling (no padding, stray bits).
fn take_bytes(holder: &mut Value) -> Option<Vec<u8>> {
    let bytes = STANDARD.decode(holder["data"].as_str().filter(|s| !s.is_empty())?).ok()?;
    holder.as_object_mut()?.remove("data");
    Some(bytes)
}

/// How a kind of peer compresses: zstd between machines, deflate with phones (browsers have it).
pub struct Zip {
    pub zip: fn(&[u8]) -> Option<Vec<u8>>,
    /// To at most this many bytes.
    pub unzip: fn(&[u8], usize) -> Option<Vec<u8>>,
    /// The largest message taken.
    pub max: usize,
    /// The types with video and pictures: compressed already.
    pub media: &'static [&'static str],
}

pub fn pack(mut msg: Value, with: &Zip) -> Vec<u8> {
    let media = msg["t"].as_str().is_some_and(|t| with.media.contains(&t));
    let (spot, bytes) = if msg.get("data").is_some() {
        take_bytes(&mut msg).map(|b| (Spot::Data, b))
    } else if msg.get("value").is_some_and(|v| v.get("data").is_some()) {
        take_bytes(&mut msg["value"]).map(|b| (Spot::ValueData, b))
    } else {
        None
    }
    .unwrap_or((Spot::None, Vec::new()));
    let json = msg.to_string();
    let mut out = Vec::with_capacity(json.len() + bytes.len() + 5);
    out.push((spot as u8) << 1);
    if spot != Spot::None {
        out.extend_from_slice(&(json.len() as u32).to_be_bytes());
    }
    out.extend_from_slice(json.as_bytes());
    out.extend_from_slice(&bytes);
    let body = &out[1..];
    if !media
        && body.len() >= WORTH_IT
        && let Some(zipped) = (with.zip)(body)
        && zipped.len() + 4 < body.len()
    {
        let mut small = Vec::with_capacity(zipped.len() + 5);
        small.push(out[0] | ZIPPED);
        small.extend_from_slice(&(body.len() as u32).to_be_bytes());
        small.extend_from_slice(&zipped);
        return small;
    }
    out
}

fn split_len(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let (len, rest) = bytes.split_first_chunk::<4>()?;
    Some((u32::from_be_bytes(*len) as usize, rest))
}

/// None: not a message in this form.
pub fn unpack(packed: &[u8], with: &Zip) -> Option<Value> {
    let (&head, body) = packed.split_first()?;
    let unzipped;
    let body = if head & ZIPPED != 0 {
        let (len, zipped) = split_len(body)?;
        if len > with.max {
            return None;
        }
        unzipped = (with.unzip)(zipped, len)?;
        &unzipped[..]
    } else {
        body
    };
    let spot = head >> 1;
    if spot == Spot::None as u8 {
        return serde_json::from_slice(body).ok();
    }
    let (len, rest) = split_len(body)?;
    let (json, bytes) = rest.split_at_checked(len)?;
    let mut msg: Value = serde_json::from_slice(json).ok()?;
    let holder = match spot {
        s if s == Spot::Data as u8 => &mut msg,
        s if s == Spot::ValueData as u8 => msg.get_mut("value")?,
        _ => return None,
    };
    holder.as_object_mut()?.insert("data".into(), STANDARD.encode(bytes).into());
    Some(msg)
}
