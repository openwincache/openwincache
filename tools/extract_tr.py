"""Extract @tr("...") literals from the Slint UI into a gettext .pot/.po skeleton.

The project compiles Slint with `DefaultTranslationContext::None`, so every
message id is the bare English source string (no msgctxt).
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UI = ROOT / "crates" / "ui" / "ui"
OUT = ROOT / "crates" / "ui" / "locales" / "openwincache-ui.pot"
FILES = ["app.slint", "dashboard.slint", "wizard.slint", "updates.slint", "types.slint"]

TR_RE = re.compile(r'@tr\("((?:[^"\\]|\\.)*)"\)')

ESCAPES = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\"}


def unescape(s: str) -> str:
    out = []
    i = 0
    while i < len(s):
        if s[i] == "\\" and i + 1 < len(s):
            out.append(ESCAPES.get(s[i + 1], s[i + 1]))
            i += 2
        else:
            out.append(s[i])
            i += 1
    return "".join(out)


def po_quote(s: str) -> str:
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


def main() -> int:
    seen = {}
    order = []
    for name in FILES:
        text = (UI / name).read_text(encoding="utf-8")
        for m in TR_RE.finditer(text):
            msg = unescape(m.group(1))
            if msg not in seen:
                seen[msg] = []
                order.append(msg)
            seen[msg].append(name)

    lines = [
        "# Translation template for the OpenWinCache desktop UI.",
        "# This file is distributed under the same license as the project (GPL-3.0-or-later).",
        "msgid \"\"",
        "msgstr \"\"",
        '"Project-Id-Version: OpenWinCache 0.7.0\\n"',
        '"Content-Type: text/plain; charset=UTF-8\\n"',
        '"Content-Transfer-Encoding: 8bit\\n"',
    ]
    for msg in order:
        lines.append("")
        for src in dict.fromkeys(seen[msg]):
            lines.append(f"#: crates/ui/ui/{src}")
        lines.append("msgid " + po_quote(msg))
        lines.append('msgstr ""')

    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="")
    print(f"{len(order)} unique messages -> {OUT}")

    dump = ROOT / "tools" / "tr_messages.txt"
    dump.write_text("\n".join(order) + "\n", encoding="utf-8", newline="")
    return 0


if __name__ == "__main__":
    sys.exit(main())
