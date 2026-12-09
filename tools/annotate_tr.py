"""Wrap user-visible Slint string literals with @tr(...) for i18n.

This is a one-off migration helper. It is deliberately conservative: anything
that looks like an internal key, path, URL, font name, version or numeric
placeholder is left untouched.
"""
import re
import sys
from pathlib import Path

UI = Path(__file__).resolve().parent.parent / "crates" / "ui" / "ui"
FILES = ["app.slint", "dashboard.slint", "wizard.slint", "updates.slint", "types.slint"]

# Properties whose string values are protocol/internal keys, never display text.
KEY_PROPS = {
    "severity", "kind", "tag-kind", "status-severity", "prewarm-phase",
    "prewarm-badge-kind", "update-phase", "update-channel", "wizard-priority",
    "active-profile", "mode-badge", "kind-codes",
}

# Function calls whose string arguments are not display text.
SKIP_CALLS = {
    "@image-url", "@linear-gradient", "@radial-gradient", "@tr",
    "ends-with", "starts-with", "select-profile", "set-update-channel",
}

SKIP_EXACT = {
    "", "OpenWinCache", "D:\\Games\\MyGame", "127.0.0.1:3260 (0 sessions)",
    "0s", "0.0%", "0 / 0 MiB", "--", "0.2.0", "Segoe UI", "Consolas",
    "PRODUCTION", "SANDBOX",
    "%", " MB", " KB", " GB", " s", " min", " ms", " us",
}

NON_TEXT = re.compile(
    r"^(icons/|https?://|@|[A-Za-z]:\\\\|\.\.?/|#[0-9a-fA-F]{3,8}$|[\d.]+$)"
)


def enclosing_call(src: str, pos: int) -> str | None:
    depth = 0
    i = pos - 1
    while i >= 0:
        c = src[i]
        if c == ")":
            depth += 1
        elif c == "(":
            if depth == 0:
                j = i - 1
                while j >= 0 and (src[j].isalnum() or src[j] in "_-@."):
                    j -= 1
                name = src[j + 1:i]
                return name.rsplit(".", 1)[-1]
            depth -= 1
        i -= 1
    return None


def statement_prefix(src: str, pos: int) -> str:
    start = max(src.rfind(";", 0, pos), src.rfind("{", 0, pos), src.rfind("}", 0, pos))
    return src[start + 1:pos]


PROP_AT_START = re.compile(
    r"^\s*(?:(?:in-out|in|out|private|public)\s+)?property\s*(?:<[^>]*>)?\s*([\w-]+)\s*:"
)
PLAIN_PROP_AT_START = re.compile(r"^\s*([\w-]+)\s*:")


def key_property(prefix: str) -> bool:
    m = PROP_AT_START.match(prefix) or PLAIN_PROP_AT_START.match(prefix)
    if not m:
        return False
    name = m.group(1)
    return name in KEY_PROPS or name.endswith(".update-channel")


def should_wrap(src: str, start: int, end: int, lit: str) -> bool:
    if lit in SKIP_EXACT or lit.strip() == "":
        return False
    if NON_TEXT.match(lit):
        return False
    # Pure separators/punctuation add nothing to translate.
    if lit.strip().strip("·|•—-/\\()[]{}.,:;") == "":
        return False
    line_start = src.rfind("\n", 0, start) + 1
    line_prefix = src[line_start:start]
    # Comments and imports/exports are not UI text.
    if "//" in line_prefix:
        return False
    if re.match(r"^\s*(import|export|from)\b", line_prefix):
        return False
    if re.search(r"\b(from|import)\s*$", line_prefix):
        return False
    # Already translated?
    prefix_all = src[:start]
    if re.search(r"@tr\(\s*$", prefix_all):
        return False
    call = enclosing_call(src, start)
    if call in SKIP_CALLS:
        return False
    prefix = statement_prefix(src, start)
    # Right-hand side of a comparison.
    if re.search(r"(!=|==)\s*$", prefix):
        return False
    # Whole statement assigns an internal key property (including ternaries).
    if key_property(prefix):
        return False
    # Assignment / property initializer for an internal key property.
    m = re.search(r"([A-Za-z_][\w-]*)\s*:\s*$", prefix)
    if m and m.group(1) in KEY_PROPS:
        return False
    m = re.search(r"\.?([A-Za-z_][\w-]*)\s*=\s*$", prefix)
    if m and m.group(1) in KEY_PROPS:
        return False
    # Callback invocations that take key codes.
    if re.search(r"(add-rule|browse-rule-folder|browse-prewarm-folder|prewarm-folder)\s*\(\s*$", prefix):
        return False
    return True


def transform(text: str) -> tuple[str, list[str]]:
    out = []
    wrapped = []
    i = 0
    n = len(text)
    while i < n:
        c = text[i]
        if c == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] == '"':
                    break
                j += 1
            lit = text[i + 1:j]
            if should_wrap(text, i, j + 1, lit):
                out.append("@tr(" + text[i:j + 1] + ")")
                wrapped.append(lit)
            else:
                out.append(text[i:j + 1])
            i = j + 1
            continue
        out.append(c)
        i += 1
    return "".join(out), wrapped


def main() -> int:
    total = 0
    for name in FILES:
        path = UI / name
        src = path.read_text(encoding="utf-8")
        new, wrapped = transform(src)
        if new != src:
            path.write_text(new, encoding="utf-8", newline="")
        total += len(wrapped)
        print(f"{name}: {len(wrapped)} strings wrapped")
        for s in wrapped:
            print("   ", repr(s))
    print(f"total: {total}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
