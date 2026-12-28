//! Private screens for agents on a Linux server: each pane gets an X screen of its own (Xvfb with
//! openbox) the first time it asks for one, so agents testing apps with windows don't take each
//! other's focus and pointer. Agents use `winferd screen` (winferd/src/screen.rs); a paired desktop
//! watches and uses one in its device panel (`devices.rs`, platform `screen`).
//!
//! A screen is a folder under the user's runtime folder, named after its pane. Nothing about it is
//! kept in winferd's memory, so the command and the daemon both work with it and a restart of
//! winferd leaves it running. [`tidy`] ends the ones nobody needs any more.

use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

/// Whether the pane `id` has a screen now.
pub fn runs(id: &str) -> bool {
    #[cfg(target_os = "linux")]
    return find(id).is_some();
    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        false
    }
}

/// A screen nobody used or watched for this long ends, unless its agent is at work.
pub const IDLE: Duration = Duration::from_secs(30 * 60);
pub const DEFAULT_SIZE: (u32, u32) = (1280, 800);

/// A window on a screen, in the screen's pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: u32,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// What a screen's pane is doing, for [`tidy`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pane {
    /// Closed or archived.
    Gone,
    Working,
    Idle,
}

/// Whether `id` can name a screen: it becomes a folder's name, and comes from other machines, too.
pub fn valid_id(id: &str) -> bool {
    (1..=80).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether a screen ends: its pane is gone, or it's unused and its agent isn't at work.
pub fn ends(pane: Pane, unused: Duration) -> bool {
    match pane {
        Pane::Gone => true,
        Pane::Working => false,
        Pane::Idle => unused >= IDLE,
    }
}

/// "1280x800", within what's useful and what memory allows.
pub fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once(['x', 'X'])?;
    let (w, h) = (w.parse().ok()?, h.parse().ok()?);
    ((200..=3840).contains(&w) && (200..=2400).contains(&h)).then_some((w, h))
}

/// Pixels of a screen, top to bottom, four bytes each: blue, green, red, unused.
#[derive(Clone, PartialEq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgrx: Vec<u8>,
}

impl Pixels {
    pub fn rgb(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bgrx.len() / 4 * 3);
        for p in self.bgrx.chunks_exact(4) {
            out.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        out
    }

    pub fn jpeg(&self, quality: u8) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode(&self.rgb(), self.width, self.height, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())?;
        Ok(out)
    }

    pub fn png(&self) -> Result<Vec<u8>, String> {
        use image::ImageEncoder as _;
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out).write_image(&self.rgb(), self.width, self.height, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())?;
        Ok(out)
    }
}

/// Reads the framebuffer file Xvfb keeps (`-fbdir`): an XWD picture, its header big-endian, its
/// pixels as the machine has them.
pub fn read_xwd(file: &[u8]) -> Result<Pixels, String> {
    let field = |i: usize| file.get(i * 4..i * 4 + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap())).ok_or("the screen's picture is cut off");
    let (header, version, width, height) = (field(0)? as usize, field(1)?, field(4)?, field(5)?);
    let (bits, line, colors) = (field(11)?, field(12)? as usize, field(19)? as usize);
    if version != 7 || bits != 32 || field(7)? != 0 || !(1..=16384).contains(&width) || !(1..=16384).contains(&height) || line < width as usize * 4 {
        return Err("the screen's picture has an unknown format".into());
    }
    let start = colors.checked_mul(12).and_then(|c| c.checked_add(header)).ok_or("the screen's picture is cut off")?;
    let end = line.checked_mul(height as usize).and_then(|n| n.checked_add(start)).ok_or("the screen's picture is cut off")?;
    let pixels = file.get(start..end).ok_or("the screen's picture is cut off")?;
    let row = width as usize * 4;
    let bgrx = if line == row { pixels.to_vec() } else { pixels.chunks_exact(line).flat_map(|l| &l[..row]).copied().collect() };
    Ok(Pixels { width, height, bgrx })
}

/// An Xauthority file with `cookie` for every display: the server picks its number after reading it.
pub fn xauthority(cookie: &[u8; 16]) -> Vec<u8> {
    const NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";
    let mut out = vec![0xff, 0xff, 0, 0, 0, 0];
    for part in [NAME, cookie] {
        out.extend((part.len() as u16).to_be_bytes());
        out.extend(part);
    }
    out
}

/// The X keysym of a character.
pub fn char_keysym(c: char) -> u32 {
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        ' '..='~' | '\u{a0}'..='\u{ff}' => c as u32,
        _ => 0x0100_0000 | c as u32,
    }
}

/// The X keysym of a key's name, as X, the browser or winfer call it.
pub fn named_keysym(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(char_keysym(c));
    }
    let lower = name.to_ascii_lowercase().replace(['_', '-'], "");
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some(0xffbd + n);
    }
    Some(match lower.as_str() {
        "enter" | "return" => 0xff0d,
        "tab" => 0xff09,
        "escape" | "esc" => 0xff1b,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" => 0xff63,
        "space" => 0x20,
        "plus" => 0x2b,
        "minus" => 0x2d,
        "left" | "arrowleft" => 0xff51,
        "up" | "arrowup" => 0xff52,
        "right" | "arrowright" => 0xff53,
        "down" | "arrowdown" => 0xff54,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" | "prior" => 0xff55,
        "pagedown" | "next" => 0xff56,
        "menu" => 0xff67,
        _ => modifier_keysym(&lower)?,
    })
}

fn modifier_keysym(lower: &str) -> Option<u32> {
    Some(match lower {
        "ctrl" | "control" => 0xffe3,
        "shift" => 0xffe1,
        "alt" | "option" => 0xffe9,
        "super" | "meta" | "cmd" | "win" => 0xffeb,
        _ => return None,
    })
}

/// "ctrl+shift+t" as the keys to hold and the one to press. "ctrl++" presses plus.
pub fn parse_chord(text: &str) -> Result<(Vec<u32>, u32), String> {
    let text = text.trim();
    let (held, key) = match text.strip_suffix("++") {
        Some(held) => (held, "+"),
        None if text == "+" => ("", "+"),
        None => text.rsplit_once('+').unwrap_or(("", text)),
    };
    let modifiers = held.split('+').filter(|m| !m.is_empty()).map(|m| modifier_keysym(&m.to_ascii_lowercase()).ok_or(format!("unknown modifier {m}: use ctrl, shift, alt or super"))).collect::<Result<_, _>>()?;
    let key = named_keysym(key).ok_or(format!("unknown key {key}: use a character or a name such as Enter, Escape, Tab, Delete, Left, PageDown or F5"))?;
    Ok((modifiers, key))
}

/// What the server's keyboard has on its keys.
pub struct Keymap {
    pub first: u8,
    pub per_key: usize,
    pub syms: Vec<u32>,
}

impl Keymap {
    /// The key for `sym`, and whether it takes Shift.
    pub fn find(&self, sym: u32) -> Option<(u8, bool)> {
        let rows = || self.syms.chunks_exact(self.per_key.max(1)).enumerate();
        // Without Shift first: some symbols are on two keys.
        [0, 1].into_iter().find_map(|level| rows().find(|(_, row)| row.get(level) == Some(&sym)).map(|(i, _)| (self.first + i as u8, level == 1)))
    }

    /// Keys with nothing on them, to put other characters on.
    pub fn spare(&self) -> Vec<u8> {
        self.syms.chunks_exact(self.per_key.max(1)).enumerate().filter(|(_, row)| row.iter().all(|s| *s == 0)).map(|(i, _)| self.first + i as u8).collect()
    }
}

/// Whole notches of a wheel out of the parts a trackpad sends; what's left over stays in `rest`.
pub fn notches(rest: &mut f32, add: f32) -> i32 {
    *rest = (*rest + add).clamp(-50.0, 50.0);
    let whole = rest.trunc();
    *rest -= whole;
    whole as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_cannot_leave_the_folder() {
        assert!(valid_id("p-12_ab"));
        for id in ["", "..", "a/b", "a b", "ä", ".", "a.lock", &"x".repeat(81)] {
            assert!(!valid_id(id), "{id}");
        }
    }

    #[test]
    fn unused_screens_end_unless_the_agent_works() {
        assert!(ends(Pane::Gone, Duration::ZERO));
        assert!(!ends(Pane::Working, IDLE * 10));
        assert!(!ends(Pane::Idle, IDLE - Duration::from_secs(1)));
        assert!(ends(Pane::Idle, IDLE));
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1280x800"), Some((1280, 800)));
        for bad in ["", "1280", "1280x", "0x0", "99999x800", "1280x800x24", "-1x800"] {
            assert_eq!(parse_size(bad), None, "{bad}");
        }
    }

    /// A picture as Xvfb writes it, with `pad` unused bytes after each line.
    fn xwd(width: u32, height: u32, pad: u32, pixels: &[[u8; 4]]) -> Vec<u8> {
        let mut head = [0u32; 25];
        (head[0], head[1], head[2], head[3], head[4], head[5]) = (100 + 8, 7, 2, 24, width, height);
        (head[11], head[12], head[19]) = (32, width * 4 + pad, 2);
        let mut out: Vec<u8> = head.iter().flat_map(|n| n.to_be_bytes()).collect();
        out.extend([0; 8 + 2 * 12]);
        for line in pixels.chunks(width as usize) {
            out.extend(line.concat());
            out.extend(vec![9; pad as usize]);
        }
        out
    }

    #[test]
    fn reads_the_framebuffer() {
        let (red, blue) = ([0, 0, 255, 0], [255, 0, 0, 0]);
        for pad in [0, 8] {
            let p = read_xwd(&xwd(2, 2, pad, &[red, blue, blue, red])).unwrap();
            assert_eq!((p.width, p.height), (2, 2));
            assert_eq!(p.rgb(), [255, 0, 0, 0, 0, 255, 0, 0, 255, 255, 0, 0]);
        }
    }

    #[test]
    fn refuses_a_broken_framebuffer() {
        let good = xwd(2, 2, 0, &[[1; 4]; 4]);
        assert!(read_xwd(&good[..good.len() - 1]).is_err());
        assert!(read_xwd(&good[..50]).is_err());
        assert!(read_xwd(&[]).is_err());
        let mut huge = good.clone();
        huge[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(read_xwd(&huge).is_err());
        let mut colors = good;
        colors[76..80].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(read_xwd(&colors).is_err());
    }

    #[test]
    fn encodes_pictures() {
        let p = read_xwd(&xwd(2, 1, 0, &[[0, 0, 255, 0], [255, 0, 0, 0]])).unwrap();
        let png = image::load_from_memory(&p.png().unwrap()).unwrap().into_rgb8();
        assert_eq!(png.into_raw(), [255, 0, 0, 0, 0, 255]);
        assert_eq!(image::load_from_memory(&p.jpeg(80).unwrap()).unwrap().into_rgb8().dimensions(), (2, 1));
    }

    #[test]
    fn chords() {
        assert_eq!(parse_chord("ctrl+s"), Ok((vec![0xffe3], 's' as u32)));
        assert_eq!(parse_chord("Ctrl+Shift+Tab"), Ok((vec![0xffe3, 0xffe1], 0xff09)));
        assert_eq!(parse_chord("ctrl++"), Ok((vec![0xffe3], '+' as u32)));
        assert_eq!(parse_chord("+"), Ok((vec![], '+' as u32)));
        assert_eq!(parse_chord("F5"), Ok((vec![], 0xffc2)));
        assert_eq!(parse_chord("Page_Down"), Ok((vec![], 0xff56)));
        assert_eq!(parse_chord("f"), Ok((vec![], 'f' as u32)));
        assert!(parse_chord("hyper+s").is_err());
        assert!(parse_chord("ctrl+nope").is_err());
        assert!(parse_chord("").is_err());
    }

    #[test]
    fn finds_keys_for_characters() {
        let map = Keymap { first: 8, per_key: 2, syms: vec!['a' as u32, 'A' as u32, 0, 0, '1' as u32, '!' as u32] };
        assert_eq!(map.find('a' as u32), Some((8, false)));
        assert_eq!(map.find('!' as u32), Some((10, true)));
        assert_eq!(map.find(char_keysym('€')), None);
        assert_eq!(map.spare(), [9]);
        assert_eq!(char_keysym('ü'), 0xfc);
        assert_eq!(char_keysym('€'), 0x0100_20ac);
    }

    #[test]
    fn a_trackpad_adds_up_to_notches() {
        let mut rest = 0.0;
        assert_eq!(notches(&mut rest, 0.4), 0);
        assert_eq!(notches(&mut rest, 0.7), 1);
        assert_eq!(notches(&mut rest, -1.2), -1);
        assert_eq!(notches(&mut rest, f32::MAX), 50);
    }

    #[test]
    fn the_cookie_is_for_every_display() {
        let file = xauthority(&[7; 16]);
        assert_eq!(&file[..6], [255, 255, 0, 0, 0, 0]);
        assert_eq!(&file[6..26], [&[0, 18][..], b"MIT-MAGIC-COOKIE-1"].concat());
        assert_eq!(&file[26..], [&[0, 16][..], &[7; 16]].concat());
    }
}
