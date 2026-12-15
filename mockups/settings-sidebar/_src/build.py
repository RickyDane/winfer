"""Builds ../index.html: inlines the app's Lucide icons and theme swatches into template.html."""
import base64, glob, json, pathlib, re

here = pathlib.Path(__file__).resolve().parent
root = here.parents[2]
html = (here / "template.html").read_text()
icons_dir = pathlib.Path(sorted(glob.glob(str(pathlib.Path.home() / ".cargo/registry/src/*/gpui-kit-assets-*/assets/icons")))[-1])
names = set(re.findall(r"I\('([a-z0-9-]+)'\)", html)) | set(re.findall(r"^'?[a-z-]+'?:\['[^']+','([a-z0-9-]+)'", html, re.M)) | set(re.findall(r"\['[^']+','([a-z0-9-]+)',(?:\[|sec|tab)", html))
symbols = []
for n in sorted(names):
    svg = (icons_dir / f"{n}.svg").read_text()
    inner = re.sub(r"\s+", " ", re.search(r"<svg[^>]*>(.*)</svg>", svg, re.S).group(1)).strip()
    symbols.append(f'<symbol id="i-{n}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{inner}</symbol>')
assets = root / "native/crates/winfer-app/assets"
for n in ["claude", "codex", "opencode", "winfer-color"]:
    svg = (assets / "providers" / f"{n}.svg").read_text()
    head, inner = re.search(r"<svg([^>]*)>(.*)</svg>", svg, re.S).groups()
    keep = " ".join(re.findall(r'(?:viewBox|fill|fill-rule|stroke|stroke-width|stroke-linecap|stroke-linejoin)="[^"]*"', head))
    symbols.append(f'<symbol id="l-{n}" {keep}>{inner.strip()}</symbol>')
logo = "data:image/svg+xml;base64," + base64.b64encode((assets / "logo.svg").read_bytes()).decode()
themes = json.loads((root / "native/crates/winfer-core/assets/themes.json").read_text())
pick = lambda mode: json.dumps([[t["name"], t["ui"]["app"], t["ui"]["accent"]] for t in themes if t["mode"] == mode], ensure_ascii=False)
out = html.replace("__ICONS__", "".join(symbols)).replace("__LOGO__", logo).replace("__DARK__", pick("dark")).replace("__LIGHT__", pick("light"))
(here.parent / "index.html").write_text(out)
print(len(names), "icons,", len(out), "bytes")
