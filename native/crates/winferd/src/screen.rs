//! `winferd screen`: an agent's own X screen for apps with windows (winfer_core::screens). Each
//! action can answer with a picture, so an agent sees what it did without another round trip.

use crate::host::Host;
use std::path::PathBuf;
use std::time::Duration;
use winfer_core::model::AgentStatus;
use winfer_core::screens::{self, Pane, Screen, X};

const HELP: &str = "winferd screen: a private screen for apps with windows. Each agent has its own, started on first use.
The user can watch and use it in winfer's device panel.

usage:
  winferd screen run [--size 1280x800] [--wait <seconds>] [--] <command> [args]
                                      start a program on it in the background and wait for its window (20 s)
  winferd screen shot [file.png]      save what it shows; look at that file
  winferd screen click <x> <y>        --right, --middle, --double
  winferd screen move <x> <y>
  winferd screen drag <x> <y> <x2> <y2>
  winferd screen scroll <x> <y> up|down|left|right [notches]
  winferd screen type <text>
  winferd screen key <key>...         e.g. Enter, ctrl+s, alt+F4
  winferd screen windows              the open windows, with where they are
  winferd screen env                  DISPLAY and XAUTHORITY, for: env $(winferd screen env) <command>
  winferd screen list                 every agent's screen on this machine
  winferd screen stop                 end it and what runs on it

Points are pixels from the top left. run, click, move, drag, scroll, type and key take --shot [file.png]: once the
screen is still, save a picture, too. --id <name> uses another screen than this agent's own, or opens one.";

/// The daemon's part: it knows the panes, so it ends the screens nobody needs.
pub fn start() {
    screens::set_panes(|id| {
        Host::get().with_state(|s| match s.pane(id) {
            Some(p) => (if p.archived { Pane::Gone } else if p.status == AgentStatus::Working { Pane::Working } else { Pane::Idle }, Some(s.pane_label(p))),
            None => (Pane::Gone, None),
        })
    });
    std::thread::Builder::new()
        .name("winferd-screens".into())
        .spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(60));
                screens::tidy();
            }
        })
        .expect("screens thread");
}

/// The screen of shells that aren't an agent's.
const SHARED: &str = "shared";

#[derive(Debug, PartialEq, Default)]
struct Options {
    id: Option<String>,
    size: Option<(u32, u32)>,
    wait: Option<u64>,
    /// `Some(None)`: a picture, in a file of our choice.
    shot: Option<Option<String>>,
    right: bool,
    middle: bool,
    double: bool,
    rest: Vec<String>,
}

/// Options may come anywhere, but for `run` only before the command, whose own they'd be after it;
/// likewise for `type`, whose text may look like one.
fn parse(verb: &str, args: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().cloned().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--" => {
                o.rest.extend(args.cloned());
                break;
            }
            "--id" => o.id = Some(value("--id")?),
            "--size" => o.size = Some(screens::parse_size(&value("--size")?).ok_or("--size takes e.g. 1280x800 (at most 3840x2400)")?),
            "--wait" => o.wait = Some(value("--wait")?.parse::<u64>().ok().filter(|s| *s <= 600).ok_or("--wait takes seconds (at most 600)")?),
            "--shot" => o.shot = Some(args.next_if(|a| a.ends_with(".png")).cloned()),
            "--right" => o.right = true,
            "--middle" => o.middle = true,
            "--double" => o.double = true,
            // Negative numbers are no options.
            a if a.starts_with("--") && a.len() > 2 && verb != "type" => return Err(format!("unknown option {a}")),
            _ => {
                o.rest.push(arg.clone());
                if verb == "run" {
                    o.rest.extend(args.cloned());
                    break;
                }
            }
        }
    }
    Ok(o)
}

fn numbers<const N: usize>(args: &[String]) -> Result<[i32; N], String> {
    let all: Vec<i32> = args.iter().take(N).map(|a| a.parse::<f64>().map(|n| n.round() as i32).map_err(|_| format!("not a number: {a}"))).collect::<Result<_, _>>()?;
    all.try_into().map_err(|_| format!("this takes {N} numbers"))
}

pub fn cli(args: &[String]) -> i32 {
    let Some((verb, rest)) = args.split_first().filter(|(v, _)| !matches!(v.as_str(), "help" | "--help" | "-h")) else {
        println!("{HELP}");
        return 0;
    };
    match parse(verb, rest).and_then(|o| act(verb, &o)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn act(verb: &str, o: &Options) -> Result<i32, String> {
    // This agent's own is named after its pane; one it opens with `--id` is its, too.
    let pane = std::env::var("WINFER_PANE_ID").ok().filter(|i| !i.is_empty());
    let id = o.id.clone().or_else(|| pane.clone()).unwrap_or_else(|| SHARED.into());
    let none = || "there's no screen yet: start a program on it with winferd screen run <command>".to_string();
    let mut code = 0;
    match verb {
        "list" => {
            let all = screens::all();
            if all.is_empty() {
                println!("no screens");
            }
            for s in all {
                let (w, h) = s.size();
                println!("{} · {w}x{h} · DISPLAY={}{}", s.id, s.display(), if s.id == id { " · this agent's" } else { "" });
            }
            return Ok(0);
        }
        "env" => {
            let (screen, _) = screens::open(&id, o.size, pane)?;
            println!("{}", screen.env().iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" "));
            return Ok(0);
        }
        "stop" => {
            println!("{}", if screens::stop(&id)? { "ended" } else { "it wasn't running" });
            return Ok(0);
        }
        "run" => {
            if o.rest.is_empty() {
                return Err("usage: winferd screen run <command> [args]".into());
            }
            let (screen, new) = screens::open(&id, o.size, pane)?;
            if !new && o.size.is_some_and(|s| s != screen.size()) {
                return Err(format!("the screen runs at {}x{}: winferd screen stop ends it, then --size works", screen.size().0, screen.size().1));
            }
            let started = screen.run(&o.rest, Duration::from_secs(o.wait.unwrap_or(20)))?;
            let log = started.log.display();
            match (&started.window, started.ended) {
                (Some(w), _) => println!("pid {} · window \"{}\" {}x{} at {},{} · output in {log}", started.pid, w.title, w.width, w.height, w.x, w.y),
                (None, Some(Some(0))) => println!("ended without a window · output in {log}"),
                (None, Some(status)) => {
                    let text = std::fs::read(&started.log).unwrap_or_default();
                    eprintln!("ended with {}:\n{}", status.map_or("a signal".into(), |c| format!("exit code {c}")), String::from_utf8_lossy(&text[text.len().saturating_sub(3000)..]).trim());
                    return Ok(1);
                }
                (None, None) => println!("pid {} · no window yet · output in {log}", started.pid),
            }
            if o.shot.is_some() {
                shot(&screen, o.shot.clone().flatten())?;
            }
            return Ok(0);
        }
        "shot" | "windows" | "click" | "move" | "drag" | "scroll" | "type" | "key" => {}
        other => return Err(format!("unknown: winferd screen {other}\n\n{HELP}")),
    }
    let screen = screens::find(&id).ok_or_else(none)?;
    screen.used();
    if verb == "shot" {
        return shot(&screen, o.rest.first().cloned().or(o.shot.clone().flatten())).map(|()| 0);
    }
    let x = screen.connect()?;
    let point = |x: &X, px: i32, py: i32| {
        let (w, h) = screen.size();
        if !(0..w as i32).contains(&px) || !(0..h as i32).contains(&py) {
            return Err(format!("{px},{py} is outside the screen ({w}x{h})"));
        }
        x.pointer(px, py)
    };
    let button = if o.right { 3 } else if o.middle { 2 } else { 1 };
    match verb {
        "windows" => {
            let all = x.windows()?;
            if all.is_empty() {
                println!("no windows");
                code = 1;
            }
            for w in all {
                println!("\"{}\" {}x{} at {},{}", w.title, w.width, w.height, w.x, w.y);
            }
        }
        "move" => {
            let [px, py] = numbers(&o.rest)?;
            point(&x, px, py)?;
        }
        "click" => {
            let [px, py] = numbers(&o.rest)?;
            point(&x, px, py)?;
            x.click(button, if o.double { 2 } else { 1 })?;
        }
        "drag" => {
            let [x1, y1, x2, y2] = numbers(&o.rest)?;
            point(&x, x1, y1)?;
            x.button(button, true)?;
            // Programs start a drag after some way, and drop where they last saw the pointer.
            let moved = (1..=12).try_for_each(|i| {
                std::thread::sleep(Duration::from_millis(12));
                point(&x, x1 + (x2 - x1) * i / 12, y1 + (y2 - y1) * i / 12)
            });
            x.button(button, false)?;
            moved?;
        }
        "scroll" => {
            let [px, py] = numbers(&o.rest)?;
            let n = o.rest.get(3).map_or(Ok(3), |n| n.parse::<i32>().ok().filter(|n| (1..=50).contains(n)).ok_or("notches: 1 to 50"))?;
            let (h, v) = match o.rest.get(2).map(String::as_str) {
                Some("up") => (0, n),
                Some("down") => (0, -n),
                Some("left") => (-n, 0),
                Some("right") => (n, 0),
                _ => return Err("usage: winferd screen scroll <x> <y> up|down|left|right [notches]".into()),
            };
            point(&x, px, py)?;
            x.scroll(h, v)?;
        }
        "type" => {
            if o.rest.is_empty() {
                return Err("usage: winferd screen type <text>".into());
            }
            x.text(&o.rest.join(" "))?;
        }
        "key" => {
            if o.rest.is_empty() {
                return Err("usage: winferd screen key <key>...".into());
            }
            // All of them are checked before the first is pressed.
            o.rest.iter().try_for_each(|k| screens::parse_chord(k).map(|_| ()))?;
            o.rest.iter().try_for_each(|k| x.chord(k))?;
        }
        _ => unreachable!("checked above"),
    }
    if o.shot.is_some() {
        shot(&screen, o.shot.clone().flatten())?;
    }
    Ok(code)
}

/// Saves a picture once the screen is still, and says where.
fn shot(screen: &Screen, file: Option<String>) -> Result<(), String> {
    let png = screen.settled(Duration::from_millis(250), Duration::from_secs(3))?.png()?;
    let file = file.map_or_else(|| screen.picture_file(), PathBuf::from);
    std::fs::write(&file, png).map_err(|e| format!("{}: {e}", file.display()))?;
    let (w, h) = screen.size();
    println!("{} ({w}x{h})", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn a_program_keeps_its_own_options() {
        let o = parse("run", &args("--size 800x600 --shot a.png app --size 1 -- --shot")).unwrap();
        assert_eq!((o.size, o.shot), (Some((800, 600)), Some(Some("a.png".into()))));
        assert_eq!(o.rest, args("app --size 1 -- --shot"));
        assert_eq!(parse("run", &args("--wait 5 -- --odd name")).unwrap().rest, args("--odd name"));
    }

    #[test]
    fn options_go_anywhere_else() {
        let o = parse("click", &args("10 --double 20 --shot")).unwrap();
        assert_eq!((o.rest, o.double, o.shot), (args("10 20"), true, Some(None)));
        assert!(parse("click", &args("10 20 --nope")).is_err());
        assert!(parse("click", &args("10 20 --id")).is_err());
        assert_eq!(parse("type", &args("a --flag")).unwrap().rest, args("a --flag"));
    }

    #[test]
    fn points() {
        assert_eq!(numbers(&args("10 20.6")), Ok([10, 21]));
        assert!(numbers::<2>(&args("10")).is_err());
        assert!(numbers::<2>(&args("10 x")).is_err());
    }
}
