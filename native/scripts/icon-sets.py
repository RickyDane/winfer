#!/usr/bin/env python3
"""Writes the app's alternative icon sets to crates/winfer-app/assets/sets/<set>/<name>.svg.

Glyphs come from Iconify's JSON exports; which glyph stands in for which Lucide icon is in
icon-sets.map. A name a set has no glyph for gets the Lucide one, redrawn at the set's stroke width, so
the sets don't mix line weights.

    python3 native/scripts/icon-sets.py <dir with ph.json, solar.json, ...>

The JSON files are https://raw.githubusercontent.com/iconify/icon-sets/master/json/<prefix>.json;
missing ones are downloaded into <dir>.
"""
import json
import pathlib
import shutil
import sys
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/winfer-app/assets/sets"
COLUMNS = ["ph", "solar", "hugeicons", "tabler", "iconoir"]
# set id -> (Iconify prefix, glyph suffix)
SETS = {
    "solar-linear": ("solar", "-linear"),
    "solar-duotone": ("solar", "-bold-duotone"),
    "phosphor": ("ph", ""),
    "phosphor-fill": ("ph", "-fill"),
    "phosphor-duotone": ("ph", "-duotone"),
    "hugeicons": ("hugeicons", ""),
    "tabler": ("tabler", ""),
    "iconoir": ("iconoir", ""),
}
# Small marks and spinners read badly filled (discs, boxes, triangles): the filled sets draw them as lines.
PLAIN_SUFFIX = {"solar-duotone": "-linear", "phosphor-fill": "", "phosphor-duotone": ""}
PLAIN = ("arrow-", "chevron", "corner-", "move-", "loader", "rows-", "list", "maximize", "minimize", "shrink", "fold-", "sort-", "refresh-", "rotate-", "undo-", "repeat")
PLAIN_NAMES = {"asterisk", "check", "close", "code", "ellipsis", "minus", "plus", "type", "x", "line-mode-autopilot"}
# The line width (on a 24px grid) of the Lucide stand-ins; Lucide itself draws 2.
STROKE = {"tabler": "2"}
DEFAULT_STROKE = "1.5"
# Names gpui-kit has that Lucide calls something else.
LUCIDE_NAMES = {"close": "x"}


def load(cache, prefix):
    path = cache / f"{prefix}.json"
    if not path.exists():
        cache.mkdir(parents=True, exist_ok=True)
        urllib.request.urlretrieve(f"https://raw.githubusercontent.com/iconify/icon-sets/master/json/{prefix}.json", path)
    return json.loads(path.read_text())


def glyph(data, name):
    """The SVG of `name` (following aliases), or None."""
    icons, aliases = data["icons"], data.get("aliases", {})
    seen = {}
    while name not in icons:
        alias = aliases.get(name)
        if alias is None:
            return None
        seen = {**alias, **seen}
        name = alias["parent"]
    icon = {**icons[name], **{k: v for k, v in seen.items() if k != "parent"}}
    w = icon.get("width", data.get("width", 16))
    h = icon.get("height", data.get("height", 16))
    body = icon["body"]
    if icon.get("hFlip") or icon.get("vFlip"):
        sx, sy = -1 if icon.get("hFlip") else 1, -1 if icon.get("vFlip") else 1
        body = f'<g transform="translate({w if sx < 0 else 0} {h if sy < 0 else 0}) scale({sx} {sy})">{body}</g>'
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 {w} {h}">{body}</svg>\n'


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    cache = pathlib.Path(sys.argv[1])
    rows = [line.strip().split("|") for line in (ROOT / "scripts/icon-sets.map").read_text().splitlines() if line.strip() and not line.startswith("#")]
    data = {prefix: load(cache, prefix) for prefix in [*COLUMNS, "lucide"]}
    shutil.rmtree(OUT, ignore_errors=True)
    bad = []
    for set_id, (prefix, suffix) in SETS.items():
        column = 1 + COLUMNS.index(prefix)
        folder = OUT / set_id
        folder.mkdir(parents=True)
        count, stand_ins = 0, 0
        plain = PLAIN_SUFFIX.get(set_id)
        for row in rows:
            if len(row) != 1 + len(COLUMNS):
                sys.exit(f"bad row: {'|'.join(row)}")
            end = plain if plain is not None and (row[0].startswith(PLAIN) or row[0] in PLAIN_NAMES) else suffix
            svg = None
            if row[column] != "-":
                svg = next((s for s in (glyph(data[prefix], n + end) for n in row[column].split(",")) if s), None)
                if svg is None:
                    bad.append(f"{set_id}: {row[0]} ({row[column]})")
            if svg is None:
                svg = glyph(data["lucide"], LUCIDE_NAMES.get(row[0], row[0]))
                if svg is None:
                    continue  # winfer's own icons and the window buttons stay as they are
                svg = svg.replace('stroke-width="2"', f'stroke-width="{STROKE.get(set_id, DEFAULT_STROKE)}"')
                stand_ins += 1
            (folder / f"{row[0]}.svg").write_text(svg)
            count += 1
        print(f"{set_id}: {count} of {len(rows)} ({stand_ins} from Lucide)")
    if bad:
        print("no glyph:", *bad, sep="\n  ")


if __name__ == "__main__":
    main()
