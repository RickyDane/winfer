#!/usr/bin/env python3
"""Inline the sources into the self-contained mockup ../v1.html."""
from pathlib import Path
src = Path(__file__).parent
r = lambda n: (src / n).read_text()
html = r("v1.html").replace("/*CSS*/", r("base.css")).replace("<!--ICONS-->", r("icons.svg"))
html = html.replace("/*JS*/", "\n".join(r(n) for n in ("core.js", "screens.js", "app.js")))
(src.parent / "v1.html").write_text(html)
print("v1.html", len(html))
