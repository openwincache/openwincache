"""Wrap hardcoded English message literals in Rust sources with `t("...")`.

Only literals that start with an uppercase letter and contain a space are
touched; protocol keys, matching fragments and test assertions stay as-is.
`format!` templates are left for manual conversion to `tf(...)`.
"""
import re
import sys
from pathlib import Path

FILES = {
    "crates/ui/src/errors.rs": "ui",
    "crates/ui/src/main.rs": "ui",
}

LIT = re.compile(r'"((?:[^"\\]|\\.)*)"')


def wrap(path: Path, is_ui: bool) -> int:
    text = path.read_text(encoding="utf-8")
    cut = text.find("#[cfg(test)]")
    head, tail = (text, "") if cut < 0 else (text[:cut], text[cut:])
    out = []
    count = 0
    for line in head.splitlines(keepends=True):
        if line.lstrip().startswith("//"):
            out.append(line)
            continue
        pos = 0
        new = ""
        for m in LIT.finditer(line):
            lit = m.group(1)
            new += line[pos:m.start()]
            before = line[: m.start()]
            wrap_it = (
                lit[:1].isupper()
                and " " in lit
                and not re.search(r"\bt\s*\(\s*$", before)
                and "format!(" not in before
            )
            if wrap_it:
                new += 't("' + lit + '")'
                count += 1
            else:
                new += m.group(0)
            pos = m.end()
        new += line[pos:]
        out.append(new)
    if is_ui:
        head = "".join(out)
        if "use crate::i18n::" not in head:
            head = "use crate::i18n::{t, tf};\n" + head
        path.write_text(head + tail, encoding="utf-8", newline="")
    return count


def main() -> int:
    for name, kind in FILES.items():
        path = Path(name)
        n = wrap(path, kind == "ui")
        print(f"{name}: wrapped {n}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
