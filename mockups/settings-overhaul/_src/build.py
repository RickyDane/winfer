#!/usr/bin/env python3
"""Inline the shared sources into the two self-contained mockups (v1-a.html, v1-b.html)."""
from pathlib import Path
src = Path(__file__).parent
out = src.parent
r = lambda n: (src / n).read_text()
for d in ("a", "b"):
    html = r(f"{d}.html")
    html = html.replace("/*BASE*/", r("base.css") + "\n" + r("pages.css")).replace("/*LAYOUT*/", r(f"{d}.css"))
    html = html.replace("<!--ICONS-->", r("icons.svg"))
    html = html.replace("/*CORE*/", r("core.js") + "\n" + r("widgets.js") + "\n" + r("pages.js") + "\n" + r(f"{d}.js"))
    (out / f"v1-{d}.html").write_text(html)
    print(f"v1-{d}.html", len(html))
