"""Inline the engine's own icons into the mockup: python build.py -> sequencer.html."""
import json
import re
from pathlib import Path

here = Path(__file__).resolve().parent
icons = here.parents[3] / "crates/ui/wgpui-component/crates/ui/assets/icons"
template = (here / "sequencer.template.html").read_text(encoding="utf-8")

# Every icon name used as a string literal in the template that has a file.
names = {n for n in re.findall(r'"([a-z0-9][a-z0-9-]*)"', template) if (icons / f"{n}.svg").is_file()}
table = {}
for name in sorted(names):
    svg = (icons / f"{name}.svg").read_text(encoding="utf-8")
    svg = re.sub(r"<\?xml[^>]*\?>|<!--.*?-->", "", svg, flags=re.S).strip()
    svg = re.sub(r"<svg\b", '<svg class="i"', svg, count=1)
    table[name] = svg.replace("#000000", "currentColor").replace("</", "<\\/")

out = template.replace("/*ICONS*/{}", json.dumps(table).replace("<\\\\/", "<\\/"))
(here / "sequencer.html").write_text(out, encoding="utf-8")
print(f"sequencer.html: {len(table)} icons, {len(out)} bytes")
