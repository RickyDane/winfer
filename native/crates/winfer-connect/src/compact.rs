//! The compact form of messages between machines (`form`), compressed with zstd.

use crate::wire::MAX_MESSAGE;
use form::Zip;
pub use form::CAP;
use serde_json::Value;

/// Shared with the phones' connections.
#[path = "../../../../src-tauri/src/mobile/compact.rs"]
mod form;

const ZSTD: Zip = Zip {
    zip: |body| zstd::bulk::compress(body, 3).ok(),
    unzip: |zipped, len| zstd::bulk::decompress(zipped, len).ok(),
    max: MAX_MESSAGE,
    media: &["browser.frame", "device.frame"],
};

pub fn pack(msg: Value) -> Vec<u8> {
    form::pack(msg, &ZSTD)
}

/// None: not a message in this form.
pub fn unpack(packed: &[u8]) -> Option<Value> {
    form::unpack(packed, &ZSTD)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::json;

    #[test]
    fn messages_come_back_the_same() {
        let long = "the same words again and again, ".repeat(100);
        for msg in [
            json!({"t": "hello"}),
            json!({"t": "threads", "threads": [long]}),
            json!({"t": "term.out", "paneId": "p", "data": STANDARD.encode(b"a")}),
            json!({"t": "term.out", "paneId": "p", "data": STANDARD.encode(&long)}),
            json!({"t": "device.frame", "key": true, "data": STANDARD.encode([0xff; 5000])}),
            json!({"t": "ack", "ok": true, "value": {"data": STANDARD.encode(&long), "size": 7}}),
            // Not base64, or not spelled as we would: stays text.
            json!({"t": "x", "data": "héllo"}),
            json!({"t": "x", "data": "YQ"}),
            json!({"t": "x", "data": "YR=="}),
            json!({"t": "x", "data": ""}),
            json!({"t": "x", "data": "test"}),
            json!({"t": "x", "data": {"data": "YQ=="}}),
            json!({"t": "x", "value": null, "data": 5}),
            json!(null),
            json!([1, 2]),
        ] {
            assert_eq!(unpack(&pack(msg.clone())), Some(msg));
        }
    }

    #[test]
    fn text_shrinks_and_media_isnt_tried() {
        let text = "warning: unused variable `x`\r\n".repeat(200);
        let msg = json!({"t": "term.out", "data": STANDARD.encode(&text)});
        assert!(pack(msg).len() < text.len() / 10);
        let frame = pack(json!({"t": "browser.frame", "data": STANDARD.encode([0; 4096])}));
        assert_eq!(frame[0] & 1, 0);
        assert!(frame.len() < 4096 + 64);
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in [&[][..], &[0], &[2, 0, 0, 0, 9, b'{'], &[1, 0xff, 0xff, 0xff, 0xff, 0], &[1, 0, 0, 0, 1, 9, 9], &[6, 0, 0, 0, 2, b'{', b'}'], &[2, 0, 0, 0, 1, b'5'], &[4, 0, 0, 0, 2, b'{', b'}']] {
            assert_eq!(unpack(bad), None, "{bad:?}");
        }
        // It says it's smaller than it is.
        let mut lies = pack(json!({"t": "x", "s": "y".repeat(5000)}));
        lies[1..5].copy_from_slice(&10u32.to_be_bytes());
        assert_eq!(unpack(&lies), None);
    }
}
