#!/usr/bin/env python3
"""Runs coding-agent harnesses on the tasks in suites/*/tasks/ and compares success, time and tokens.

Tasks are grouped in suites (coding, understanding, research, discipline). Each run gets a
fresh copy of the task's project (a git repo, so changes are visible), the harness works
headless with permissions off, then the task's hidden check decides pass/fail.

    python3 bench/run.py                                  # WinferCode vs Codex, all tasks
    python3 bench/run.py -s understanding,research        # only these suites
    python3 bench/run.py -H winfer,codex,pi -t 01,05 -n 3
    python3 bench/run.py -H oracle                        # checks the checks (reference solutions)
    python3 bench/run.py -H codex -m codex=gpt-6-luna      # another model for one harness
    python3 bench/run.py -H codex -m codex=gpt-6-luna -m codex=gpt-6.1-sol::high   # several models
    python3 bench/run.py -H codex,claude -e codex=high -e claude=high   # a reasoning effort
    python3 bench/run.py --list                           # harnesses and tasks as JSON (for the UI)
    python3 bench/run.py --pack                           # rebuild suites.tar.gz after editing tasks

The plugin drives everything through this script (so it works the same under cmd.exe on Windows):
    --list FILE, --history DIR, --delete PATH..., --detach OUT (start a run in the background and
    print its pid), --alive PID, --stop PID, --find LOG_NAME.
"""

import argparse
import atexit
import base64
import gzip
import hashlib
import json
import os
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from functools import lru_cache
from pathlib import Path

WINDOWS = os.name == "nt"
# The hidden tests run the agent's code, which may hang (an endless loop, a server left running).
CHECK_TIMEOUT = 300
# Output goes to a file the UI shows; Windows' default code page can't encode ▸ and friends.
for _stream in (sys.stdout, sys.stderr):
    if hasattr(_stream, "reconfigure"):
        _stream.reconfigure(encoding="utf-8", errors="replace")

HERE = Path(__file__).resolve().parent
# The tasks ship as one archive (the plugin store installs at most 500 files per plugin), built
# with --pack from the sources in a winfer checkout's plugins-src/harness-bench/suites.
ARCHIVE = HERE / "suites.tar.gz"
SOURCES = HERE.parents[2] / "plugins-src" / "harness-bench" / "suites"
SUITE_ORDER = ["coding", "understanding", "research", "discipline"]


def pack(src: Path, archive: Path) -> None:
    """Writes `src` to `archive` reproducibly: same files, same bytes."""
    with archive.open("wb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", mtime=0, filename="") as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.USTAR_FORMAT) as tar:
            for p in sorted(src.rglob("*")):
                if not p.is_file() or "__pycache__" in p.parts or p.name == ".DS_Store":
                    continue
                info = tarfile.TarInfo(p.relative_to(src).as_posix())
                info.size = p.stat().st_size
                info.mode = 0o755 if os.access(p, os.X_OK) else 0o644
                with p.open("rb") as f:
                    tar.addfile(info, f)


def unpack(archive: Path, dest: Path) -> Path:
    """Extracts `archive` next to `dest`, into a folder named after the archive's hash
    (`suites-<hash>`), unless it's there already; returns that folder. Safe when several
    run.py processes start at once (the plugin runs a few together): each extracts to its own
    temporary folder and renames it into place, and a folder in use is never replaced."""
    digest = hashlib.sha1(archive.read_bytes()).hexdigest()[:12]
    final = dest.parent / f"{dest.name}-{digest}"
    if not final.is_dir():
        tmp = Path(tempfile.mkdtemp(prefix=f".{dest.name}-", dir=dest.parent))
        with tarfile.open(archive) as tar:
            if hasattr(tarfile, "data_filter"):
                tar.extractall(tmp, filter="data")
            else:  # Python before 3.12 / 3.9.17: our own archive, but still refuse paths leaving tmp
                for m in tar.getmembers():
                    if m.name.startswith("/") or ".." in Path(m.name).parts or not (m.isfile() or m.isdir()):
                        sys.exit(f"{archive}: unexpected entry {m.name}")
                tar.extractall(tmp)
        try:
            tmp.rename(final)
        except OSError:  # another process got there first
            shutil.rmtree(tmp, ignore_errors=True)
            if not final.is_dir():
                raise
    # Earlier archives' folders (and the unhashed one older versions used), when nothing holds them.
    for old in dest.parent.glob(f"{dest.name}*"):
        if old.is_dir() and old != final and (old == dest or old.name.startswith(f"{dest.name}-")):
            shutil.rmtree(old, ignore_errors=True)
    for stamp in dest.parent.glob(f".{dest.name}.sha1"):
        stamp.unlink(missing_ok=True)
    return final


def find_suites() -> Path:
    if os.environ.get("BENCH_SUITES"):
        return Path(os.environ["BENCH_SUITES"])
    if SOURCES.is_dir():
        return SOURCES
    if ARCHIVE.exists():
        return unpack(ARCHIVE, HERE / "suites")
    return HERE / "suites"


@lru_cache(maxsize=None)
def suites_root() -> Path:
    """The task suites, found (and unpacked) on first use: the control commands don't need them."""
    return find_suites()
CATALOG = json.loads((HERE / "harnesses.json").read_text(encoding="utf-8"))
PRICES = CATALOG.get("_prices", {})


def winfer_bin() -> str:
    exe = ".exe" if WINDOWS else ""
    for c in [
        os.environ.get("WINFER_BIN"),
        # Run from a winfer checkout (plugins/harness-bench/bench).
        str(HERE.parents[2] / f"src-tauri/target/release/winfer{exe}"),
        str(HERE.parents[2] / f"src-tauri/target/debug/winfer{exe}"),
        "/Applications/winfer.app/Contents/MacOS/winfer",
        # The Windows installer's per-user and per-machine folders.
        *(str(Path(os.environ[v]) / "winfer" / "winfer.exe") for v in ("LOCALAPPDATA", "ProgramFiles") if WINDOWS and os.environ.get(v)),
    ]:
        if c and Path(c).exists():
            return str(Path(c).resolve())
    sys.exit("winfer binary not found; build it or set WINFER_BIN")


def git_roots() -> list:
    """Where Git for Windows may be installed."""
    roots = []
    git = shutil.which("git")
    if git:
        roots += list(Path(git).resolve().parents)[:3]  # Git\cmd\git.exe, Git\mingw64\bin\git.exe
    roots += [Path(os.environ[v]) / "Git" for v in ("ProgramFiles", "ProgramW6432", "LOCALAPPDATA") if os.environ.get(v)]
    roots += [Path(os.environ["LOCALAPPDATA"]) / "Programs" / "Git"] if os.environ.get("LOCALAPPDATA") else []
    return roots


@lru_cache(maxsize=None)
def posix_sh() -> str:
    """sh for the tasks' check and solution scripts. Windows has none of its own: use Git for
    Windows' (git is needed for the work folders anyway). Its bin\\sh.exe comes first, before an
    `sh` on PATH: that one is often Git's bare usr\\bin\\sh.exe, which doesn't put the Unix tools
    ahead of System32 the way bin\\sh.exe does."""
    if not WINDOWS:
        return shutil.which("sh") or "sh"
    for r in git_roots():
        if (r / "bin" / "sh.exe").exists():
            return str(r / "bin" / "sh.exe")
    return shutil.which("sh") or "sh"


@lru_cache(maxsize=None)
def unix_tool_dirs() -> list:
    """The folders with the Unix tools next to posix_sh() (Git\\usr\\bin), on Windows. The check
    scripts use `timeout`, `find` and `sort`, which System32 also has under the same names
    (timeout.exe rejects GNU arguments and exits 1), so these must come first on PATH."""
    sh = Path(posix_sh())
    dirs = [sh.parent, sh.parent.parent / "usr" / "bin"]  # usr\bin\sh.exe, or Git\bin\sh.exe
    return [str(d) for d in dirs if (d / "timeout.exe").exists() or (d / "sort.exe").exists()]


@lru_cache(maxsize=None)
def python_shims() -> str:
    """A folder with `python3` and `python` scripts that run this Python, for the check scripts
    on Windows, where `python3` is often missing or the Microsoft Store placeholder."""
    d = Path(tempfile.mkdtemp(prefix="bench-python-"))
    for name in ("python3", "python"):
        (d / name).write_text(f'#!/bin/sh\nexec "{Path(sys.executable).as_posix()}" "$@"\n', encoding="utf-8", newline="\n")
    return str(d)


@lru_cache(maxsize=None)
def temp_dir() -> str:
    """The temp folder for work folders, harnesses and checks. On Windows %TEMP% is often an 8.3
    short path (C:\\Users\\RICKYP~1\\...) that realpath() expands to the long one, so a path
    built from it and the same path resolved don't compare equal: use the long form."""
    t = tempfile.gettempdir()
    return os.path.realpath(t) if WINDOWS else t


def temp_env() -> dict:
    return {"TEMP": temp_dir(), "TMP": temp_dir()} if WINDOWS else {}


def script_env(**extra) -> dict:
    env = {**os.environ, **temp_env(), **extra}
    if WINDOWS:
        env["PATH"] = os.pathsep.join([python_shims(), *unix_tool_dirs(), env.get("PATH", "")])
    return env


def node_shim_script(text: str):
    """The script an npm/pnpm `.cmd` shim runs (`"%dp0%\\node_modules\\...\\cli.js" %*`), relative
    to the shim, or None."""
    line = next((l for l in reversed(text.splitlines()) if "%*" in l), None)
    if line is None:
        return None
    rels = []
    for part in line.split('"'):
        for prefix in ("%dp0%\\", "%~dp0\\", "%~dp0"):
            if part.startswith(prefix):
                rel = part[len(prefix):]
                if rel and rel.lower() != "node.exe":
                    rels.append(rel)
                break
    return rels[-1].replace("\\", os.sep) if rels else None


def launcher(argv):
    """How to start a harness CLI. On Windows npm installs CLIs as `.cmd` shims, which
    subprocess can't find by name and which would pass the multi-line prompt through cmd.exe:
    run the shim's script with Node (or its native program) directly."""
    if not WINDOWS or not argv:
        return argv
    path = shutil.which(argv[0])
    if not path:
        return argv
    shim = Path(path)
    if shim.suffix.lower() in (".cmd", ".bat"):
        rel = node_shim_script(shim.read_text(encoding="utf-8", errors="replace"))
        target = shim.parent / rel if rel else None
        if target and target.is_file():
            ext = target.suffix.lower()
            if ext in (".exe", ".com"):
                return [str(target), *argv[1:]]
            with target.open("rb") as f:
                first = f.readline(128)
            if ext in (".js", ".cjs", ".mjs") or (first.startswith(b"#!") and b"node" in first):
                node = shim.parent / "node.exe"
                node = str(node) if node.exists() else shutil.which("node")
                if node:
                    return [node, str(target), *argv[1:]]
    return [path, *argv[1:]]


def fingerprint(root: Path) -> str:
    """Hash of every file under `root` (paths and contents)."""
    h = hashlib.sha1()
    for p in sorted(root.rglob("*")):
        if p.is_file() and "__pycache__" not in p.parts:
            h.update(str(p.relative_to(root)).encode())
            h.update(p.read_bytes())
    return h.hexdigest()


def suite_names(root: Path = None):
    """Suite folder names under `root`, known suites first in their usual order."""
    root = root or suites_root()
    found = [p.name for p in root.iterdir() if (p / "tasks").is_dir()] if root.is_dir() else []
    rank = lambda s: (SUITE_ORDER.index(s) if s in SUITE_ORDER else len(SUITE_ORDER), s)
    return sorted(found, key=rank)


def suite_info(name: str, root: Path = None) -> dict:
    root = root or suites_root()
    f = root / name / "suite.json"
    info = json.loads(f.read_text(encoding="utf-8")) if f.exists() else {}
    return {"id": name, "label": info.get("label", name.capitalize()), "description": info.get("description", "")}


def all_tasks(root: Path = None, suites=None):
    """Task folders (those with a task.md) under `root`, grouped by suite then sorted by name."""
    root = root or suites_root()
    out = []
    for s in suite_names(root):
        if suites and s not in suites:
            continue
        out += sorted(t for t in (root / s / "tasks").iterdir() if (t / "task.md").is_file())
    return out


def suite_of(task: Path) -> str:
    """suites/<suite>/tasks/<task> → <suite>."""
    return task.parent.parent.name


def prepare(task: Path, work: Path) -> None:
    if (task / "repo").exists():
        shutil.copytree(task / "repo", work, dirs_exist_ok=True)
    if (task / "setup.py").exists():
        subprocess.run([sys.executable, str(task / "setup.py"), str(work)], check=True)
    git = lambda *a: subprocess.run(["git", *a], cwd=work, check=True, capture_output=True)
    git("init", "-q")
    # Keep files byte for byte whatever the user's Git config says. With core.autocrlf=true (Git
    # for Windows' default) a file can be committed with one line ending and compared with the
    # other, and the checks' `git diff --quiet HEAD -- tests` then reports untouched tests as
    # modified. Repo-local config and info/attributes win over global/system config.
    git("config", "core.autocrlf", "false")
    git("config", "core.safecrlf", "false")
    (work / ".git" / "info").mkdir(parents=True, exist_ok=True)
    (work / ".git" / "info" / "attributes").write_text("* -text\n", encoding="utf-8")
    git("add", "-A")
    git("-c", "user.name=bench", "-c", "user.email=bench@local", "commit", "-q", "--allow-empty", "-m", "start")


# ---- output parsers: (input tokens, cached input tokens, output tokens, tool calls, cost, cache writes) ----
# Input counts everything sent. Cache writes are the part of it stored in the prompt cache; None: not reported.

def lines(out: str):
    for line in out.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                yield json.loads(line)
            except json.JSONDecodeError:
                pass


def parse_winfer(out):
    usage, tools = {}, 0
    for e in lines(out):
        if e.get("type") == "usage":
            usage = e
        elif e.get("type") == "tool_start":
            tools += 1
    # Bridges report totals; the ChatGPT backend reports running totals too.
    return usage.get("input", 0), usage.get("cached", 0), usage.get("output", 0), tools, usage.get("cost"), usage.get("cache_write")


def parse_claude(out):
    i = c = o = tools = 0
    cost = w = None
    for e in lines(out):
        if e.get("type") == "assistant":
            tools += sum(1 for b in e.get("message", {}).get("content", []) if b.get("type") == "tool_use")
        if e.get("type") == "result":
            u = e.get("usage", {})
            c = u.get("cache_read_input_tokens", 0)
            w = u.get("cache_creation_input_tokens", 0)
            i = u.get("input_tokens", 0) + c + w
            o = u.get("output_tokens", 0)
            cost = e.get("total_cost_usd")
    return i, c, o, tools, cost, w


def parse_agy(out):
    i = c = o = tools = 0
    for e in lines(out):
        if e.get("event") == "step_update":
            s = e.get("step_update", {})
            if s.get("step_type") == "tool" and s.get("state") == "DONE":
                tools += 1
        elif e.get("event") == "result":
            u = e.get("result", {}).get("usage", {})
            # Cache reads aren't part of input_tokens.
            c = u.get("cache_read_tokens", 0)
            i = u.get("input_tokens", 0) + c
            o = u.get("output_tokens", 0) + u.get("thinking_tokens", 0)
    return i, c, o, tools, None, None


def parse_codex(out):
    i = c = o = tools = 0
    w = None
    for e in lines(out):
        if e.get("type") == "turn.completed":
            u = e.get("usage", {})
            i += u.get("input_tokens", 0)
            c += u.get("cached_input_tokens", 0)
            if "cache_write_input_tokens" in u:
                w = (w or 0) + u["cache_write_input_tokens"]
            o += u.get("output_tokens", 0)
        if e.get("type") == "item.completed" and e.get("item", {}).get("type") not in ("agent_message", "reasoning"):
            tools += 1
    return i, c, o, tools, None, w


def parse_pi(out):
    i = c = o = w = tools = 0
    cost = 0.0
    for e in lines(out):
        m = e.get("message", {})
        if e.get("type") == "message_end" and m.get("role") == "assistant":
            u = m.get("usage", {})
            i += u.get("input", 0) + u.get("cacheRead", 0) + u.get("cacheWrite", 0)
            c += u.get("cacheRead", 0)
            w += u.get("cacheWrite", 0)
            o += u.get("output", 0)
            cost += (u.get("cost") or {}).get("total", 0) or 0
            tools += sum(1 for b in m.get("content", []) if b.get("type") in ("toolCall", "tool_use"))
    return i, c, o, tools, cost or None, w


def parse_opencode(out):
    i = c = o = w = tools = 0
    cost = 0.0
    for e in lines(out):
        if e.get("type") == "tool_use":
            tools += 1
        if e.get("type") == "step_finish":
            p = e.get("part", {})
            t = p.get("tokens", {})
            cache = t.get("cache", {})
            # `input` excludes what came from the prompt cache.
            i += t.get("input", 0) + cache.get("read", 0) + cache.get("write", 0)
            c += cache.get("read", 0)
            w += cache.get("write", 0)
            o += t.get("output", 0) + t.get("reasoning", 0)
            cost += p.get("cost") or 0
    return i, c, o, tools, cost or None, w


PARSERS = {"winfer": parse_winfer, "claude": parse_claude, "codex": parse_codex, "pi": parse_pi, "agy": parse_agy, "opencode": parse_opencode, "none": lambda out: (0, 0, 0, 0, None, None)}


def first_request(parser, out, tools, codex_home=None):
    """(input, cached) tokens of a run's first model request, which tell a cold start (the provider's
    cache didn't have the system prompt and tools) from a warm one. (None, None): not reported."""
    seen = []  # input and cached tokens so far, or per request; only the first and their number matter
    if parser == "winfer":
        for e in lines(out):
            # Running totals, repeated while a request streams.
            if e.get("type") == "usage" and (e.get("input") or 0) > (seen[-1][0] if seen else 0):
                seen.append((e["input"], e.get("cached") or 0))
    elif parser == "claude":
        for e in lines(out):
            u = (e.get("message") or {}).get("usage") if e.get("type") == "assistant" and not e.get("parent_tool_use_id") else None
            if u:
                c = u.get("cache_read_input_tokens") or 0
                i = (u.get("input_tokens") or 0) + c + (u.get("cache_creation_input_tokens") or 0)
                if i:
                    return i, c
    elif parser in ("pi", "opencode"):
        kind = "message_end" if parser == "pi" else "step_finish"
        for e in lines(out):
            if e.get("type") == kind:
                i, c = PARSERS[parser](json.dumps(e))[:2]
                if i:
                    return i, c
    elif parser == "codex":
        return codex_first_request(out, codex_home)
    else:
        i, c = PARSERS.get(parser, PARSERS["none"])(out)[:2]
        if i:
            seen.append((i, c))
    # One count for a run that called tools is the sum of several requests (Cursor, Antigravity, ...).
    if not seen or (len(seen) == 1 and tools):
        return None, None
    return seen[0]


def codex_first_request(out, home=None):
    """`codex exec` only prints a turn's total; the session it saves has each request."""
    thread = next((e.get("thread_id") for e in lines(out) if e.get("type") == "thread.started"), None)
    if not thread or not re.fullmatch(r"[\w-]+", thread):
        return None, None
    home = Path(home or os.environ.get("CODEX_HOME") or Path.home() / ".codex")
    for p in home.glob(f"sessions/*/*/*/rollout-*{thread}.jsonl"):
        try:
            text = p.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        for e in lines(text):
            u = ((e.get("payload") or {}).get("info") or {}).get("last_token_usage") if e.get("type") == "event_msg" else None
            if u and u.get("input_tokens"):
                return u["input_tokens"], u.get("cached_input_tokens") or 0
    return None, None


def estimate_cost(model, tokens_in, cached, tokens_out):
    """Standard API token estimate; aggregate usage cannot recover per-request surcharges."""
    price = PRICES.get(model) or PRICES.get(model.rsplit("/", 1)[-1])
    if price is None or not (tokens_in > 0 or tokens_out > 0):
        return None
    cached = min(tokens_in, max(0, cached))
    return ((tokens_in - cached) * price["input"] + cached * price["cached"] + tokens_out * price["output"]) / 1_000_000


def serve_site(task: Path):
    """Serves the task's `site/` folder (a fake docs site for research tasks) on a free local
    port for the length of one run. Returns (server or None, base URL or "")."""
    root = task / "site"
    if not root.is_dir():
        return None, ""

    class Quiet(SimpleHTTPRequestHandler):
        def __init__(self, *a, **kw):
            super().__init__(*a, directory=str(root), **kw)

        def log_message(self, *a):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Quiet)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f"http://127.0.0.1:{server.server_address[1]}"


def variants(names, specs, models, efforts):
    """What to run: one (harness, model, effort) per `-m harness=model[::effort]`, so a harness
    can run on several models; a harness without `-m` runs once on its own model. `-e
    harness=level` applies to its entries that name no effort of their own."""
    efforts = dict(e.split("=", 1) for e in efforts if "=" in e)
    picked = [m.split("=", 1) for m in models if "=" in m]
    out = []
    for name in names:
        for value in [v for n, v in picked if n == name] or [""]:
            model, own, effort = value.partition("::")
            effort = effort if own else efforts.get(name, "")
            v = (name, model or specs[name].get("model", ""), "" if effort == "default" else effort)
            if v not in out:
                out.append(v)
    return out


def harness_argv(spec, model: str, effort: str, prompt: str, extra=()):
    """The harness command line: placeholders filled in, plus the effort when one is picked.
    Effort goes in before {prompt} (some CLIs stop reading options at the prompt), or into the
    model name when the spec has a model template (e.g. OpenCode's provider/model#variant)."""
    how = spec.get("effort") or {}
    argv = list(spec["argv"])
    model_arg = model
    if effort:
        if how.get("model"):
            model_arg = how["model"].replace("{model}", model).replace("{effort}", effort)
        elif how.get("argv"):
            at = argv.index("{prompt}") if "{prompt}" in argv else len(argv)
            argv[at:at] = [a.replace("{effort}", effort) for a in how["argv"]]
    at = argv.index("{prompt}") if "{prompt}" in argv else len(argv)
    if at and argv[at - 1] == "-p":  # takes the prompt as its value
        at -= 1
    argv[at:at] = extra
    return [a.replace("{prompt}", prompt).replace("{model}", model_arg) for a in argv]


# ---- clean setup: a harness without the user's own skills, MCP servers, plugins, hooks and instructions ----

def clean_setup(spec, model: str):
    """How to run a harness clean, from its `clean` entry in harnesses.json: {"argv", "env", "home"}
    (`home`: its Codex home, for `used_home`). None when it can't be: it then runs on the user's setup."""
    how = spec.get("clean")
    if how and "providers" in how:  # WinferCode: by the model's provider
        how = how["providers"].get(model.split("/")[0])
    if how is None:
        return None
    argv, env, home = how.get("argv", []), dict(how.get("env", {})), None
    if argv and not has_options(tuple(spec["clean"]["help"]), tuple(argv)):
        # An older version. WinferCode's own additions are few: without them there's nothing to leave out.
        if spec["parser"] != "winfer" or winfer_extras():
            return None
        argv = []
    if how.get("codex_home"):
        home = clean_codex_home()
        if not home:
            return None
        env["CODEX_HOME"] = str(home)
    return {"argv": argv, "env": env, "home": home}


@lru_cache(maxsize=None)
def has_options(argv, options) -> bool:
    """Whether a CLI's help lists all these options; one it doesn't know could end up in the prompt."""
    try:
        r = run_capped(launcher([winfer_bin() if a == "{winfer}" else a for a in argv]), 30)
    except (OSError, subprocess.TimeoutExpired):
        return False
    return all(o in r.stdout + r.stderr for o in options)


def winfer_extras() -> bool:
    """Whether the user gave WinferCode MCP servers or global instructions (what its --clean leaves out)."""
    home = Path.home()
    data = Path(os.environ.get("APPDATA") or home) if WINDOWS else home / "Library/Application Support" if sys.platform == "darwin" else Path(os.environ.get("XDG_DATA_HOME") or home / ".local/share")
    try:
        servers = json.loads((data / "dev.winfer.app/harness/config.json").read_text(encoding="utf-8")).get("mcp_servers")
    except (OSError, ValueError):
        servers = None
    return bool(servers) or (home / ".config/winfer/AGENTS.md").exists()


CODEX_HOMES = "bench-codex-home-"
codex_lock = threading.Lock()


def clean_codex_home():
    """A Codex home with nothing of the user's but the sign-in, shared by this bench's runs. None
    without a sign-in file to use (e.g. it's in the keychain) or with a model provider of the
    user's own, which only their config.toml knows.

    The sign-in is a copy without its refresh token: a refresh replaces that token, so one made
    from the copy would sign the user out of the real one."""
    real = Path(os.environ.get("CODEX_HOME") or Path.home() / ".codex")
    try:
        config = (real / "config.toml").read_text(encoding="utf-8")
    except OSError:
        config = ""
    if re.search(r"^\s*model_provider\s*=", config.split("\n[")[0], re.M):
        return None
    try:
        auth = json.loads((real / "auth.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    tokens = auth.get("tokens")
    if tokens:
        if token_expiry(tokens.get("access_token", "")) < time.time() + 3600:
            return None  # Codex renews it in the real home, on the run that follows.
        tokens["refresh_token"] = ""
        auth["last_refresh"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())  # else it may try to renew an old one
    home = Path(tempfile.gettempdir()) / f"{CODEX_HOMES}{os.getpid()}"
    with codex_lock:
        if not home.exists():
            home.mkdir(mode=0o700)
            atexit.register(shutil.rmtree, home, ignore_errors=True)
            # Skills in ~/.agents are read whatever the home; apps are the ChatGPT account's own.
            skills = {str(p) for f in (Path.home() / ".agents/skills").glob("*/SKILL.md") for p in (f, f.resolve())}
            off = "".join(f"[[skills.config]]\npath = {json.dumps(p)}\nenabled = false\n" for p in sorted(skills))
            (home / "config.toml").write_text("[features]\napps = false\n" + off, encoding="utf-8")
            if (real / "models_cache.json").exists():
                shutil.copy(real / "models_cache.json", home)
        # Written again for every run, as Codex may have renewed the real one meanwhile.
        part = home / f"auth.{threading.get_ident()}"
        with os.fdopen(os.open(part, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w", encoding="utf-8") as f:
            json.dump(auth, f)
        os.replace(part, home / "auth.json")
    return home


def token_expiry(jwt: str) -> float:
    try:
        body = jwt.split(".")[1]
        return float(json.loads(base64.urlsafe_b64decode(body + "=" * (-len(body) % 4)))["exp"])
    except (IndexError, KeyError, ValueError, TypeError):
        return 0.0


def used_home(home: Path, work: Path) -> bool:
    """Whether Codex really ran in this home: it saves the session there, with the work folder in it.
    WinferCode may have picked another of the user's Codex accounts, which has a home of its own."""
    for p in home.glob("sessions/**/*.jsonl"):
        with p.open(encoding="utf-8", errors="replace") as f:
            if work.name in f.readline():
                return True
    return False


def drop_codex_homes() -> None:
    """Removes the homes of benches that were stopped before they could."""
    for p in Path(tempfile.gettempdir()).glob(f"{CODEX_HOMES}*"):
        pid = p.name[len(CODEX_HOMES):]
        if pid.isdigit() and not alive(int(pid)):
            shutil.rmtree(p, ignore_errors=True)


def changed_files(work: Path) -> str:
    """The tracked files that differ from the start commit, for a check's "was modified" message."""
    r = subprocess.run(["git", "-c", "core.quotepath=off", "diff", "--stat=80", "HEAD"], cwd=work,
                       capture_output=True, text=True, encoding="utf-8", errors="replace")
    return "\n" + "\n".join(r.stdout.strip().splitlines()[-6:]) if r.stdout.strip() else ""


def kill_tree(p: subprocess.Popen) -> None:
    """Ends `p` and everything it started (its own process group / job tree)."""
    if WINDOWS:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(p.pid)], capture_output=True)
    else:
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except OSError:
            pass
    try:
        p.kill()
    except OSError:
        pass


def run_capped(argv, timeout, cwd=None, env=None) -> subprocess.CompletedProcess:
    """Like subprocess.run(capture_output=True, text=True, timeout=...), but safe against
    processes the command leaves behind. An agent that starts a server in the background
    (`python3 -m app.serve &`) hands it the output pipes, so subprocess.run would wait for
    EOF forever, even after its timeout killed the agent. Here the command gets its own process
    group, which is killed once the command exits or times out, and the pipes are read on
    threads so a leftover holder can't block us. Raises TimeoutExpired with the output so far."""
    kw = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WINDOWS else {"start_new_session": True}
    p = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                         stderr=subprocess.PIPE, **kw)
    chunks = {"out": [], "err": []}

    def pump(stream, key):
        for block in iter(lambda: stream.read(65536), b""):
            chunks[key].append(block)

    readers = [threading.Thread(target=pump, args=(p.stdout, "out"), daemon=True),
               threading.Thread(target=pump, args=(p.stderr, "err"), daemon=True)]
    for t in readers:
        t.start()
    timed_out = False
    try:
        p.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
    kill_tree(p)
    p.wait()
    for t in readers:
        t.join(timeout=5)
    if not any(t.is_alive() for t in readers):
        p.stdout.close()
        p.stderr.close()
    text =lambda key: b"".join(chunks[key]).decode("utf-8", errors="replace")
    if timed_out:
        raise subprocess.TimeoutExpired(argv, timeout, output=text("out"), stderr=text("err"))
    return subprocess.CompletedProcess(argv, p.returncode, text("out"), text("err"))


def run_one(name, spec, task: Path, timeout: int, keep: bool, model: str = "", effort: str = "", clean: bool = False):
    work = Path(tempfile.mkdtemp(prefix=f"bench-{task.name}-{name}-", dir=temp_dir()))
    prepare(task, work)
    server, site = serve_site(task)
    prompt = (task / "task.md").read_text(encoding="utf-8").strip().replace("{site}", site)
    started = time.time()
    out, err, code, timed_out = "", "", 0, False
    setup = clean_setup(spec, model or spec.get("model", "")) if clean else None
    if spec["parser"] == "oracle":
        if (task / "solution").exists():
            shutil.copytree(task / "solution", work, dirs_exist_ok=True)
        if (task / "solution.sh").exists():
            subprocess.run([posix_sh(), str(task / "solution.sh")], cwd=work, check=True, env=script_env())
    else:
        model = model or spec.get("model", "")
        argv = harness_argv(spec, model, effort, prompt, setup["argv"] if setup else [])
        argv = launcher([winfer_bin() if a == "{winfer}" else a for a in argv])
        try:
            # Some CLIs take their project folder from $PWD rather than the real working directory.
            env = {**os.environ, **temp_env(), **(setup["env"] if setup else {}), "PWD": str(work)}
            r = run_capped(argv, timeout, cwd=work, env=env)
            out, err, code = r.stdout, r.stderr, r.returncode
        except FileNotFoundError as e:
            out, code = json.dumps({"type": "error", "text": f"harness not installed: {e.filename}"}), 127
        except subprocess.TimeoutExpired as e:
            out, timed_out = e.stdout or "", True
    seconds = time.time() - started
    if server:
        server.shutdown()
        server.server_close()
    env = script_env(VERIFY_DIR=str(task / "verify"))
    try:
        check = run_capped([posix_sh(), str(task / "verify/check.sh")], CHECK_TIMEOUT, cwd=work, env=env)
    except subprocess.TimeoutExpired as e:
        check = subprocess.CompletedProcess(e.cmd, 124, e.stdout or "", f"check timed out after {CHECK_TIMEOUT}s")
    why = (check.stdout + check.stderr).strip()[-400:] if check.returncode else ""
    if "was modified" in why:
        why += changed_files(work)
    i, c, o, tools, cost, w = PARSERS.get(spec["parser"], PARSERS["none"])(out)
    first_input, first_cached = first_request(spec["parser"], out, tools, setup["home"] if setup else None)
    cost_estimated = False
    if cost is None:
        cost = estimate_cost(model or spec.get("model", ""), i, c, o)
        cost_estimated = cost is not None
    error = None if timed_out else harness_error(spec, out, err, code, i, tools)
    result = {
        "task": task.name,
        "suite": suite_of(task),
        "harness": name,
        "model": model or spec.get("model", ""),
        "effort": effort,
        # Asked for a clean setup and got it; else the harness ran on the user's own.
        "clean": bool(setup) and (not setup["home"] or used_home(setup["home"], work)),
        "pass": check.returncode == 0 and not timed_out and not error,
        # The harness itself failed (crashed, rate-limited, not logged in) without doing the task.
        "error": error,
        "started": round(started, 2),
        "seconds": round(seconds, 1),
        "input": i,
        "cached": c,
        # The part of input - cached that was written to the prompt cache; None: not reported.
        "cache_write": w,
        # The first model request alone, to tell cold starts; None: not reported.
        "first_input": first_input,
        "first_cached": first_cached,
        "output": o,
        "tools": tools,
        "cost": cost,
        "cost_estimated": cost_estimated,
        "timed_out": timed_out,
        "why": why,
        "dir": str(work) if keep else None,
    }
    (work / ".bench-output.jsonl").write_text(out, encoding="utf-8")
    if not keep:
        shutil.rmtree(work, ignore_errors=True)
    return result


def harness_error(spec, out, err, code, tokens_in, tools):
    """Why the harness failed to work on the task at all, or None. A harness that ran and got
    the task wrong is a failure, not an error."""
    if spec["parser"] in ("oracle", "none") and code == 0:
        return None
    did_nothing = tokens_in == 0 and tools == 0
    messages = []
    for e in lines(out):
        if e.get("type") in ("error", "exited", "turn.failed", "result") and e.get("is_error", True):
            detail = e.get("error")
            m = e.get("text") or e.get("message") or (detail.get("message") if isinstance(detail, dict) else detail)
            if isinstance(m, str) and m.strip():
                messages.append(m.strip())
    crashed = code not in (0, None)
    if did_nothing and (crashed or (messages and spec["parser"] != "none")):
        tail = messages[-1] if messages else (err.strip().splitlines() or [f"exit code {code}"])[-1]
        return tail[-300:]
    return None


def fmt_tokens(n):
    return f"{n / 1000:.1f}k" if n >= 1000 else str(int(n))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("-H", "--harnesses", default="winfer,codex")
    p.add_argument("-s", "--suites", default="all", help="comma-separated suites, e.g. coding,research")
    p.add_argument("-t", "--tasks", default="all", help="comma-separated task prefixes, e.g. 01,03,u02")
    p.add_argument("-n", "--runs", type=int, default=1)
    p.add_argument("--timeout", type=int, default=900)
    p.add_argument("--keep", action="store_true", help="keep work directories for inspection")
    p.add_argument("--clean", action="store_true", help="run harnesses without your own skills, MCP servers, plugins, hooks and instructions, where they can (Claude Code, Codex, pi, WinferCode on those and on its own backends)")
    p.add_argument("--out", default=str(HERE / "results"))
    p.add_argument("-m", "--model", action="append", default=[], help="harness=model[::effort], repeat to run a harness on several models, e.g. -m codex=gpt-6-luna -m codex=gpt-6.1-sol::high")
    p.add_argument("-e", "--effort", action="append", default=[], help="harness=level, a reasoning/thinking effort, e.g. codex=high (levels in harnesses.json)")
    p.add_argument("--log", help="write per-run results to this JSONL file")
    p.add_argument("--status", help="keep a JSON progress file up to date (for the UI)")
    p.add_argument("--list", nargs="?", const="-", metavar="FILE", help="print (or write to FILE) harnesses and tasks as JSON and exit")
    p.add_argument("--history", metavar="DIR", help="print the saved runs (*.jsonl) in DIR, newest first, and exit")
    p.add_argument("--delete", nargs="+", metavar="PATH", help="delete saved run files (.jsonl, .out, .usage.json) and exit")
    p.add_argument("--detach", metavar="OUT", help="start this run in the background with its output in OUT; print its pid")
    p.add_argument("--alive", type=int, metavar="PID", help="print yes if the process is running, else no")
    p.add_argument("--stop", type=int, metavar="PID", help="stop a background run and the agents it started")
    p.add_argument("--find", metavar="LOG_NAME", help="print the pid of a background run writing LOG_NAME (POSIX only)")
    p.add_argument("--winfer-bin", help="the winfer program (same as $WINFER_BIN)")
    p.add_argument("--pack", action="store_true", help=f"rebuild {ARCHIVE.name} from {SOURCES} and exit")
    p.add_argument("--retries", type=int, default=1, help="retry a run whose harness errored (rate limit, crash) this many times")
    p.add_argument("--retry-wait", type=int, default=30, help="seconds to wait before retrying an errored run")
    p.add_argument(
        "-p",
        "--parallel",
        choices=["harness", "all", "none"],
        default="harness",
        help="harness: every harness and model at once, each running its tasks in turn (default); all: every run at once; none: one at a time",
    )
    args = p.parse_args()

    harnesses = {k: v for k, v in CATALOG.items() if not k.startswith("_")}
    if args.winfer_bin:
        os.environ["WINFER_BIN"] = args.winfer_bin
    if args.history:
        print("\n".join(history(Path(args.history))))
        return
    if args.delete:
        delete(args.delete)
        return
    if args.alive is not None:
        print("yes" if alive(args.alive) else "no")
        return
    if args.stop is not None:
        stop(args.stop)
        return
    if args.find:
        print(find_runner(args.find) or "")
        return
    if args.list:
        text = json.dumps(listing(harnesses))
        if args.list == "-":
            print(text)
        else:
            Path(args.list).parent.mkdir(parents=True, exist_ok=True)
            Path(args.list).write_text(text, encoding="utf-8")
        return
    if args.pack:
        if not SOURCES.is_dir():
            sys.exit(f"no task sources at {SOURCES}; --pack runs in a winfer checkout")
        pack(SOURCES, ARCHIVE)
        print(f"{ARCHIVE}: {len(all_tasks(SOURCES))} tasks, {ARCHIVE.stat().st_size // 1024} KB")
        return
    names = [h.strip() for h in args.harnesses.split(",")]
    for n in names:
        if n not in harnesses:
            sys.exit(f"unknown harness {n}; see harnesses.json")
    picks = variants(names, harnesses, args.model, args.effort)
    for n, _, effort in picks:
        if effort and not harnesses[n].get("effort"):
            sys.exit(f"{n} has no effort setting; see harnesses.json")
    if args.detach:
        if args.status:
            Path(args.status).unlink(missing_ok=True)
        print(detach(without_option(sys.argv[1:], "--detach"), Path(args.detach)))
        return
    # Harnesses get copies made from a snapshot taken now, so one that writes outside its work
    # folder (into the task sources) can't hand later runs a changed or pre-solved project.
    suites = None
    if args.suites != "all":
        suites = [s.strip() for s in args.suites.split(",") if s.strip()]
        for s in suites:
            if s not in suite_names():
                sys.exit(f"unknown suite {s}; have {', '.join(suite_names())}")
    drop_codex_homes()
    SUITES = suites_root()
    snapshot = Path(tempfile.mkdtemp(prefix="bench-tasks-"))
    shutil.copytree(SUITES, snapshot / "suites", ignore=shutil.ignore_patterns("__pycache__"))
    original = fingerprint(SUITES)
    tasks = all_tasks(snapshot / "suites", suites)
    if args.tasks != "all":
        wanted = args.tasks.split(",")
        tasks = [t for t in tasks if any(t.name.startswith(w) for w in wanted)]

    os.makedirs(args.out, exist_ok=True)
    log = Path(args.log) if args.log else Path(args.out) / f"{time.strftime('%Y%m%d-%H%M%S')}.jsonl"
    log.parent.mkdir(parents=True, exist_ok=True)
    results = []
    total = len(tasks) * len(picks) * args.runs
    lock = threading.Lock()
    running = {}  # job id -> what it's doing, for the status file

    def progress(**kw):
        if args.status:
            Path(args.status).write_text(json.dumps({"total": total, "done": len(results), "log": str(log), "pid": os.getpid(), **kw}), encoding="utf-8")

    def label(pick):
        """The harness, with what tells its variants apart when it has several."""
        name, model, effort = pick
        several = sum(p[0] == name for p in picks) > 1
        return " · ".join(x for x in (name, model if several else "", effort) if x)

    def job(task, pick, k):
        name, model, effort = pick
        key = (task.name, pick, k)
        with lock:
            running[key] = {"task": task.name, "harness": name, "model": model, "effort": effort, "run": k + 1, "since": time.time()}
            progress(running=list(running.values()))
            print(f"▸ {task.name} · {label(pick)} · run {k + 1}/{args.runs}", flush=True)
        for attempt in range(args.retries + 1):
            r = run_one(name, harnesses[name], task, args.timeout, args.keep, model, effort, args.clean)
            r["attempts"] = attempt + 1
            with lock:
                if fingerprint(SUITES) != original:
                    # It worked on the bench's own task files instead of its copy: undo that and
                    # don't count the run.
                    shutil.rmtree(SUITES)
                    shutil.copytree(snapshot / "suites", SUITES)
                    r["pass"] = False
                    r["error"] = f"{name} changed the bench's task files instead of its work folder (restored; run not counted)"
                    print(f"  ERROR {r['error']}", flush=True)
            if r["error"] and "task files" in r["error"]:
                break
            if not r.get("error") or attempt == args.retries:
                break
            with lock:
                print(f"  ERROR {task.name} · {label(pick)}: {r['error'][:120]} (retrying in {args.retry_wait}s)", flush=True)
            time.sleep(args.retry_wait)
        with lock:
            running.pop(key, None)
            results.append(r)
            with log.open("a", encoding="utf-8") as f:
                f.write(json.dumps(r) + "\n")
            progress(running=list(running.values()))
            status = "PASS" if r["pass"] else "ERROR" if r.get("error") else "FAIL"
            print(f"  {status}  {task.name} · {label(pick)}  {r['seconds']}s  in {fmt_tokens(r['input'])} (cached {fmt_tokens(r['cached'])})  out {fmt_tokens(r['output'])}  tools {r['tools']}", flush=True)
            if r["why"]:
                print("    " + r["why"].replace("\n", "\n    "), flush=True)

    jobs = [(task, pick, k) for task in tasks for pick in picks for k in range(args.runs)]
    if args.parallel == "none":
        for j in jobs:
            job(*j)
    elif args.parallel == "all":
        with ThreadPoolExecutor(max_workers=len(jobs) or 1) as pool:
            list(pool.map(lambda j: job(*j), jobs))
    else:
        # Every contender (harness, model, effort) has its own lane: it works through its tasks in
        # turn and starts the next as soon as it's done, without waiting for the others.
        lanes = {}
        for j in jobs:
            lanes.setdefault(j[1], []).append(j)
        with ThreadPoolExecutor(max_workers=len(lanes) or 1) as pool:
            list(pool.map(lambda lane: [job(*j) for j in lane], lanes.values()))

    # Summary per harness and model (medians over runs and tasks).
    print("\n| harness | pass | median time | median input | median new input | median output | tools |")
    print("|---|---|---|---|---|---|---|")
    of = lambda pick: [r for r in results if (r["harness"], r["model"], r["effort"]) == pick]
    for pick in picks:
        rs = of(pick)
        if not rs:
            continue
        med = lambda k: statistics.median(r[k] for r in rs)
        uncached = statistics.median(r["input"] - r["cached"] for r in rs)
        passed = sum(r["pass"] for r in rs)
        print(f"| {label(pick)} | {passed}/{len(rs)} | {med('seconds'):.0f}s | {fmt_tokens(med('input'))} | {fmt_tokens(uncached)} | {fmt_tokens(med('output'))} | {med('tools'):.0f} |")
    ran = [s for s in suite_names(snapshot / "suites") if any(r["suite"] == s for r in results)]
    if len(ran) > 1:
        print("\n| harness | " + " | ".join(ran) + " |")
        print("|---|" + "---|" * len(ran))
        for pick in picks:
            cells = []
            for s in ran:
                rs = [r for r in of(pick) if r["suite"] == s]
                cells.append(f"{sum(r['pass'] for r in rs)}/{len(rs)}" if rs else "—")
            print(f"| {label(pick)} | " + " | ".join(cells) + " |")
    print(f"\nPer-run results: {log}")
    shutil.rmtree(snapshot, ignore_errors=True)
    progress(running=[], finished=time.time())


# ---- control commands for the plugin (no POSIX shell needed) ----

def history(folder: Path):
    """Saved runs in `folder`, newest first."""
    folder.mkdir(parents=True, exist_ok=True)
    return [p.name for p in sorted(folder.glob("*.jsonl"), key=lambda p: p.stat().st_mtime, reverse=True)]


def delete(paths):
    """Deletes saved run files; anything else is left alone."""
    for p in map(Path, paths):
        if p.name.endswith((".jsonl", ".out", ".usage.json")):
            p.unlink(missing_ok=True)


def without_option(argv, name):
    """`argv` without `name VALUE` / `name=VALUE`."""
    out, skip = [], False
    for a in argv:
        if skip:
            skip = False
        elif a == name:
            skip = True
        elif not a.startswith(name + "="):
            out.append(a)
    return out


def detach(argv, out: Path) -> int:
    """Starts run.py with `argv` in the background, in its own process group (so stop() can end
    the agents too), with its output in `out`; returns its pid. Nothing of the caller's is
    inherited, so the caller's output pipe closes when it returns."""
    out.parent.mkdir(parents=True, exist_ok=True)
    kw = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.CREATE_NO_WINDOW} if WINDOWS else {"start_new_session": True}
    with out.open("wb") as f:
        p = subprocess.Popen(
            [sys.executable, str(Path(__file__).resolve()), *argv],
            cwd=HERE, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, **kw,
        )
    return p.pid


def alive(pid: int) -> bool:
    if WINDOWS:
        import ctypes

        k = ctypes.windll.kernel32
        h = k.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not h:
            return False
        code = ctypes.c_ulong()
        ok = k.GetExitCodeProcess(h, ctypes.byref(code))
        k.CloseHandle(h)
        return bool(ok) and code.value == 259  # STILL_ACTIVE
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def stop(pid: int) -> None:
    """Stops a background run and the agents it started."""
    if WINDOWS:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(pid)], capture_output=True)
        return
    try:
        group = os.getpgid(pid)
        if group != os.getpgid(0):  # never our own group (the app's, for an old-style run)
            os.killpg(group, signal.SIGTERM)
    except OSError:
        pass
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        pass


def find_runner(log_name: str):
    """The pid of a run writing `log_name`, for status files from before they held the pid."""
    if WINDOWS or not shutil.which("pgrep"):
        return None
    pattern = "run\\.py.*" + log_name.replace(".", "\\.")
    r = subprocess.run(["pgrep", "-f", pattern], capture_output=True, text=True)
    pids = [int(x) for x in r.stdout.split() if x.isdigit() and int(x) != os.getpid()]
    return pids[0] if pids else None


def listed_models(spec):
    """The models a harness says it can use right now (id -> label), from its `list_models`
    command; empty when it has none or the command fails."""
    if not spec.get("list_models"):
        return {}
    try:
        argv = launcher([winfer_bin() if a == "{winfer}" else a for a in spec["list_models"]])
        r = subprocess.run(argv, capture_output=True, text=True, encoding="utf-8", errors="replace", stdin=subprocess.DEVNULL, timeout=20)
    except (OSError, subprocess.SubprocessError, SystemExit):
        return {}
    rows = [line.split("\t", 1) for line in r.stdout.splitlines()] if r.returncode == 0 else []
    return {row[0].strip(): row[1].strip() for row in rows if len(row) == 2 and row[0].strip()}


def models_of(spec):
    """The default model, the models to offer and their labels. A listed model beats a suggested
    one: the suggestions it doesn't list (a provider that isn't signed in) are left out."""
    default, models = spec.get("model", ""), spec.get("models", [])
    labels = listed_models(spec)
    if labels:
        known = [m for m in models if m in labels]
        models = known + [m for m in labels if m not in known]
        default = default if default in labels else models[0]
    return {"model": default, "models": models, "labels": labels}


def listing(harnesses):
    """Harnesses (with whether their CLI is installed) and tasks, for the UI."""
    def installed(spec):
        argv = spec.get("argv") or []
        if not argv:
            return True
        if argv[0] == "{winfer}":
            try:
                return bool(winfer_bin())
            except SystemExit:
                return False
        return shutil.which(argv[0]) is not None

    tasks = []
    for t in all_tasks():
        prompt = (t / "task.md").read_text(encoding="utf-8").strip()
        tasks.append({"id": t.name, "suite": suite_of(t), "prompt": prompt, "hash": hashlib.sha1(prompt.encode()).hexdigest()[:8]})
    return {
        "format": 2,  # raised when the app can't use an older listing (see CATALOG_FORMAT in index.js)
        "suites": [suite_info(s) for s in suite_names()],
        "prices": PRICES,
        "pricing": CATALOG.get("_pricing", {}),
        "harnesses": [
            {"id": k, "label": v.get("label", k), **models_of(v), "efforts": (v.get("effort") or {}).get("levels", []), "providers": v.get("providers"), "installed": installed(v)}
            for k, v in harnesses.items()
        ],
        "tasks": tasks,
    }


if __name__ == "__main__":
    main()
