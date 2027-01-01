#!/usr/bin/env python3
r"""Check that the bundled fonts cover every non-ASCII glyph the app can render.

Scans:
  * assets/i18n/*.json — every embedded locale file (including extra-*.json);
    both keys and string values.
  * string literals and non-ASCII char literals in
    crates/smoothscroll-app/src/**/*.rs — native-only UI strings / fallbacks /
    format strings. Comments are skipped; raw/byte strings, `\u{...}` / `\xNN`
    escapes and non-ASCII char literals are handled.

Coverage is the effective *Proportional* font chain wired in
crates/smoothscroll-app/src/ui/theme.rs::install_fonts:
  bundled assets/fonts (prepended, in order):
      NotoSansSC-{Regular,Bold}.ttf          -> NotoSC / NotoSC-Bold
      NotoSansDevanagari-{Regular,Bold}.ttf  -> NotoDeva / NotoDeva-Bold
      NotoSansMath-Regular.ttf               -> NotoSymbols  (U+21BB "↻" subset)
      NotoEmoji-Regular.ttf                  -> NotoEmoji   (U+1F3AE "🎮" subset)
  egui always-on defaults (epaint_default_fonts, `default_fonts` feature):
      Ubuntu-Light.ttf, egui-icons.ttf       -> Proportional family tail
  NOT counted as coverage:
      Hack-Regular.ttf                       -> Monospace family only
      NotoEmoji-Regular.ttf, emoji-icon-font.ttf from epaint_default_fonts
                                             -> gated behind egui's
                                                `monochrome_emoji_fonts`
                                                feature, which
                                                smoothscroll-app does not
                                                enable (~740 KB); the bundled
                                                NotoEmoji subset covers the
                                                one emoji actually used.

The egui default fonts are located from the Cargo registry (epaint_default_fonts
crate); use --default-fonts-dir if auto-discovery fails. A missing always-on
default font or a missing bundled asset font is reported and fails the check.

Exit status:
  0  every scanned non-ASCII codepoint is covered (target: 0 missing)
  1  at least one codepoint is uncovered, or an expected font file is missing
  2  usage / setup error (no i18n files, bad --fonts-dir, fontTools missing;
     install fontTools with `uv tool install fonttools` or run via uvx)

`--self-test` runs the built-in Rust-literal scanner fixtures without reading
the repository or fonts (0 = pass, 1 = failure).
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import sys
import unicodedata
from collections import defaultdict
from pathlib import Path

# fontTools is imported lazily inside main() after argument parsing so
# --help and --self-test work on machines where fontTools is not installed.
TTFont = None

# ---------------------------------------------------------------------------
# Font manifest (keep in sync with assets/fonts and theme.rs::install_fonts)
# ---------------------------------------------------------------------------

# (asset filename, short role in theme.rs, what it is)
BUNDLED_FONTS = [
    ("NotoSansSC-Regular.ttf", "NotoSC", "Noto Sans CJK SC Regular (subset)"),
    ("NotoSansSC-Bold.ttf", "NotoSC-Bold", "Noto Sans CJK SC Bold (subset)"),
    (
        "NotoSansDevanagari-Regular.ttf",
        "NotoDeva",
        "Noto Sans Devanagari Regular (U+0900-097F subset)",
    ),
    (
        "NotoSansDevanagari-Bold.ttf",
        "NotoDeva-Bold",
        "Noto Sans Devanagari Bold (U+0900-097F subset)",
    ),
    (
        "NotoSansMath-Regular.ttf",
        "NotoSymbols",
        "Noto Sans Math Regular (U+21BB subset)",
    ),
    ("NotoEmoji-Regular.ttf", "NotoEmoji", "Noto Emoji Regular (U+1F3AE subset)"),
]

# epaint_default_fonts/fonts/*.ttf names wired by epaint's FontDefinitions::default().
DEFAULT_ALWAYS = [
    ("Ubuntu-Light.ttf", "Ubuntu-Light"),
    ("egui-icons.ttf", "egui-icons"),
]
DEFAULT_MONO_ONLY = [("Hack-Regular.ttf", "Hack")]
DEFAULT_GATED = [
    ("NotoEmoji-Regular.ttf", "NotoEmoji-Regular (egui)"),
    ("emoji-icon-font.ttf", "emoji-icon-font (egui)"),
]

EMOJI_RANGES = [
    (0x1F000, 0x1FAFF),  # Mahjong..Symbols and Pictographs Extended-A
    (0x1F1E6, 0x1F1FF),  # Regional indicator symbols
    (0x2600, 0x27BF),  # Miscellaneous Symbols + Dingbats
    (0x2B00, 0x2BFF),  # Miscellaneous Symbols and Arrows
    (0xFE0F, 0xFE0F),  # Variation selector-16
]


# ---------------------------------------------------------------------------
# Font loading
# ---------------------------------------------------------------------------


def load_cmap(path: Path):
    """Return (codepoint set, glyph count) for the first font in *path*."""
    font = TTFont(str(path), lazy=True)
    try:
        cmap = set()
        for table in font["cmap"].tables:
            if table.isUnicode():
                cmap.update(table.cmap.keys())
        glyphs = font["maxp"].numGlyphs
    finally:
        font.close()
    return cmap, glyphs


def parse_version_key(path: str):
    m = re.search(r"epaint_default_fonts-([0-9][0-9.]*)", path)
    if not m:
        return (0,)
    return tuple(int(part) for part in m.group(1).split(".") if part.isdigit()) or (0,)


def find_default_fonts_dir(root: Path, cli_value: str | None) -> Path | None:
    if cli_value:
        return Path(cli_value)
    cargo_homes = []
    if os.environ.get("SMOOTHSCROLL_TOOLCHAIN_ROOT"):
        cargo_homes.append(Path(os.environ["SMOOTHSCROLL_TOOLCHAIN_ROOT"]) / "cargo")
    if os.environ.get("CARGO_HOME"):
        cargo_homes.append(Path(os.environ["CARGO_HOME"]))
    cargo_homes += [
        root / ".research" / "env" / "toolchain" / "cargo",
        Path.home() / ".cargo",
        Path.home() / ".local" / "share" / "smoothscroll-rs" / "cargo",
    ]
    seen = set()
    for cargo_home in cargo_homes:
        try:
            key = cargo_home.resolve()
        except OSError:
            key = cargo_home
        if key in seen:
            continue
        seen.add(key)
        matches = sorted(
            glob.glob(
                str(cargo_home / "registry" / "src" / "*" / "epaint_default_fonts-*" / "fonts")
            ),
            key=parse_version_key,
        )
        if matches:
            return Path(matches[-1])
    return None


def classify(cp: int) -> str:
    """Coarse kind of a codepoint for missing-glyph diagnostics."""
    try:
        cat = unicodedata.category(chr(cp))
    except ValueError:
        return "text"
    if cat.startswith("S") or any(lo <= cp <= hi for lo, hi in EMOJI_RANGES):
        return "emoji/symbol"
    return "text"


def glyph_label(cp: int) -> str:
    ch = chr(cp)
    try:
        name = unicodedata.name(ch)
    except ValueError:
        name = "?"
    cat = unicodedata.category(ch)
    return f"U+{cp:04X} {ch!r} [{classify(cp)} {cat}] {name}"


# ---------------------------------------------------------------------------
# Source scanning
# ---------------------------------------------------------------------------


def json_codepoints(path: Path):
    """Return (unique non-ASCII codepoints, total occurrences) in keys+values."""
    data = json.loads(path.read_text(encoding="utf-8"))
    cps = set()
    occurrences = 0

    def walk(obj):
        nonlocal occurrences
        if isinstance(obj, str):
            for ch in obj:
                if ord(ch) > 0x7F:
                    cps.add(ord(ch))
                    occurrences += 1
        elif isinstance(obj, dict):
            for key, value in obj.items():
                walk(key)
                walk(value)
        elif isinstance(obj, list):
            for value in obj:
                walk(value)

    walk(data)
    return cps, occurrences


_UNICODE_ESCAPE_RE = re.compile(r"u\{([0-9a-fA-F_]+)\}")
_HEX_ESCAPE_RE = re.compile(r"x([0-9a-fA-F]{2})")
_SIMPLE_ESCAPES = {
    "n": "\n",
    "r": "\r",
    "t": "\t",
    "0": "\0",
    "\\": "\\",
    "'": "'",
    '"': '"',
}
_CHAR_LITERAL_RE = re.compile(
    r"'(?P<body>\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^'\\])'"
)


def decode_rust_escapes(raw: str) -> str:
    """Decode escapes in a non-raw Rust string/char literal body.

    Handles `\\u{...}` (hex, optional `_` separators), `\\xNN` (decoded when it
    denotes an ASCII character; higher `\\xNN` bytes only occur in byte strings
    and are left verbatim because they are bytes, not Unicode codepoints),
    simple escapes and `\\`-newline continuations. Malformed escapes are kept
    verbatim instead of raising.
    """
    out = []
    i = 0
    n = len(raw)
    while i < n:
        if raw[i] != "\\":
            out.append(raw[i])
            i += 1
            continue
        if i + 1 >= n:
            out.append("\\")
            break
        nxt = raw[i + 1]
        if nxt in _SIMPLE_ESCAPES:
            out.append(_SIMPLE_ESCAPES[nxt])
            i += 2
        elif nxt == "u":
            m = _UNICODE_ESCAPE_RE.match(raw, i + 1)
            if m:
                try:
                    cp = int(m.group(1).replace("_", ""), 16)
                    if cp > 0x10FFFF or 0xD800 <= cp <= 0xDFFF:
                        raise ValueError("invalid Unicode scalar value")
                    out.append(chr(cp))
                except ValueError:
                    out.append(raw[i : m.end()])
                i = m.end()
            else:
                out.append(raw[i : i + 2])
                i += 2
        elif nxt == "x":
            m = _HEX_ESCAPE_RE.match(raw, i + 1)
            if m:
                value = int(m.group(1), 16)
                if value <= 0x7F:
                    out.append(chr(value))
                else:
                    # e.g. b"\xff": a byte, not a Unicode codepoint.
                    out.append(raw[i : m.end()])
                i = m.end()
            else:
                out.append(raw[i : i + 2])
                i += 2
        elif nxt in ("\n", "\r"):
            # Rust line continuation: drop the newline and following indent.
            i += 2
            if nxt == "\r" and i < n and raw[i] == "\n":
                i += 1
            while i < n and raw[i] in " \t\r\n":
                i += 1
        else:
            out.append("\\")
            out.append(nxt)
            i += 2
    return "".join(out)


def rust_string_literals(source: str):
    """Yield the rendered text of every Rust string/char literal in *source*.

    Plain (`"..."`, `c"..."`, `b"..."`) and raw (`r"..."`, `r#"..."#`)
    strings and char literals (`'x'`, `'条'`, `'\\u{6761}'`) are scanned.
    Escapes in non-raw strings/chars are decoded via `decode_rust_escapes`;
    raw strings are yielded verbatim. Comments and lifetimes (`'a`) are
    skipped. A tiny hand-written scanner is enough here: anything it misses
    is a comment, and comments never render.
    """
    i = 0
    n = len(source)
    while i < n:
        c = source[i]
        if c == "/" and i + 1 < n and source[i + 1] == "/":
            j = source.find("\n", i)
            i = n if j < 0 else j + 1
        elif c == "/" and i + 1 < n and source[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth:
                if source.startswith("/*", i):
                    depth += 1
                    i += 2
                elif source.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
        elif c == "r" and i + 1 < n and source[i + 1] in ('"', "#"):
            m = re.match(r'r(#*)"', source[i:])
            if not m:
                i += 1
                continue
            hashes = m.group(1)
            end = '"' + hashes
            start = i + len(m.group(0))
            j = source.find(end, start)
            if j < 0:
                break
            yield source[start:j]
            i = j + len(end)
        elif c == '"':
            j = i + 1
            while j < n:
                if source[j] == "\\":
                    j += 2
                elif source[j] == '"':
                    break
                else:
                    j += 1
            yield decode_rust_escapes(source[i + 1 : j])
            i = j + 1
        elif c == "'":
            # char literal ('x', '\n', '\u{...}', '条') vs lifetime ('a)
            m = _CHAR_LITERAL_RE.match(source, i)
            if m:
                yield decode_rust_escapes(m.group("body"))
                i = m.end()
            else:
                i += 1
        else:
            i += 1


def rust_codepoints(src_root: Path):
    """Return ordered list of (relative display path, unique cps) for literals."""
    rows = []
    for path in sorted(src_root.glob("**/*.rs")):
        source = path.read_text(encoding="utf-8")
        cps = set()
        for literal in rust_string_literals(source):
            for ch in literal:
                if ord(ch) > 0x7F:
                    cps.add(ord(ch))
        if cps:
            rows.append((path, cps))
    return rows


# ---------------------------------------------------------------------------
# Self-test (embedded fixtures; no repository or font files needed)
# ---------------------------------------------------------------------------

SELF_TEST_CASES = [
    # (label, Rust source snippet, expected non-ASCII codepoints)
    ("plain string literal", 'let s = "滚动条";', {0x6EDA, 0x52A8, 0x6761}),
    ("escaped unicode string", r'let s = "\u{6761}";', {0x6761}),
    (
        "escaped unicode BMP + astral",
        r'let s = "\u{6EDA}\u{52A8}\u{1F3AE}";',
        {0x6EDA, 0x52A8, 0x1F3AE},
    ),
    (
        "escaped quotes/backslash before unicode",
        r'let s = "a\"b\\c\u{6761}";',
        {0x6761},
    ),
    ("escaped backslash blocks unicode escape", r'let s = "\\u{6761}";', set()),
    ("ASCII hex escapes", r'let s = "\x41\x7f";', set()),
    ("non-ASCII char literal", "let c = '条';", {0x6761}),
    ("escaped char literal", r"let c = '\u{6761}';", {0x6761}),
    ("astral escaped char literal", r"let c = '\u{1F3AE}';", {0x1F3AE}),
    ("escaped quote char literal", r"let c = '\'';", set()),
    ("raw string does not decode escapes", r'let s = r"\u{6761}";', set()),
    (
        "raw string keeps literal unicode",
        'let s = r#"a "quoted" 条"#;',
        {0x6761},
    ),
    ("raw byte string does not decode", r'let b = br"\u{6761}";', set()),
    ("byte escape is not a codepoint", r'let b = b"\xff";', set()),
    (
        "comments are skipped",
        r'''// "条" '\u{6761}' "\u{6761}"
/* '\u{6761}' "条" */
let x = 1;''',
        set(),
    ),
    (
        "lifetimes are not char literals",
        "fn f<'a>(x: &'a str) -> &'a str { let _ = 'x'; x }",
        set(),
    ),
    ("c string literal", 'let c = c"条";', {0x6761}),
]

SELF_TEST_DECODE_CASES = [
    (r"\u{6761}", "条"),
    (r"\u{1F3AE}", "\U0001F3AE"),
    (r"\u{6_761}", "条"),
    (r"\x41\x42", "AB"),
    (r"\n\t\\\"\0", "\n\t\\\"\0"),
    ("a\\\n    b", "ab"),
    ("a\\\r\n    b", "ab"),
    (r"\x7f", "\x7f"),
    (r"\xff", r"\xff"),
    (r"\u{zz}", r"\u{zz}"),
    (r"\x4", r"\x4"),
]


def self_test() -> int:
    """Run the built-in scanner fixtures; 0 on pass, 1 on failure."""
    failures = []

    def non_ascii(source: str) -> set[int]:
        return {
            ord(ch)
            for literal in rust_string_literals(source)
            for ch in literal
            if ord(ch) > 0x7F
        }

    for label, source, expected in SELF_TEST_CASES:
        found = non_ascii(source)
        if found != expected:
            failures.append(
                f"{label}: expected "
                f"{sorted(f'U+{cp:04X}' for cp in expected)}, got "
                f"{sorted(f'U+{cp:04X}' for cp in found)}"
            )
    for raw, expected in SELF_TEST_DECODE_CASES:
        found = decode_rust_escapes(raw)
        if found != expected:
            failures.append(f"decode {raw!r}: expected {expected!r}, got {found!r}")

    if failures:
        print("self-test: FAIL")
        for failure in failures:
            print(f"  - {failure}")
        return 1
    print(
        f"self-test: PASS ({len(SELF_TEST_CASES)} scanner fixtures, "
        f"{len(SELF_TEST_DECODE_CASES)} escape-decoding fixtures)"
    )
    return 0


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------


def main(argv=None) -> int:
    script_dir = Path(__file__).resolve().parent
    parser = argparse.ArgumentParser(
        description="Verify bundled fonts cover every non-ASCII codepoint in "
        "assets/i18n/*.json and crates/smoothscroll-app/src/**/*.rs literals.",
    )
    parser.add_argument(
        "--root",
        default=str(script_dir.parent),
        help="repository root (default: parent of this script)",
    )
    parser.add_argument(
        "--fonts-dir",
        default=None,
        help="directory holding the bundled asset fonts (default: <root>/assets/fonts)",
    )
    parser.add_argument(
        "--default-fonts-dir",
        default=None,
        help="directory holding epaint_default_fonts fonts; auto-discovered from "
        "the Cargo registry by default",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="also list every scanned codepoint and which fonts cover it",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="run built-in Rust-literal scanner fixtures and exit "
        "(no repository/font access)",
    )
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()

    global TTFont
    try:
        from fontTools.ttLib import TTFont as _TTFont
    except ImportError:
        print(
            "error: fontTools is required (install with: uv tool install fonttools; "
            "or run with: uvx --with fonttools python3 scripts/check-font-coverage.py)",
            file=sys.stderr,
        )
        return 2
    TTFont = _TTFont

    root = Path(args.root).resolve()
    fonts_dir = Path(args.fonts_dir).resolve() if args.fonts_dir else root / "assets" / "fonts"
    i18n_dir = root / "assets" / "i18n"
    rust_src = root / "crates" / "smoothscroll-app" / "src"
    default_fonts_dir = find_default_fonts_dir(root, args.default_fonts_dir)

    if not i18n_dir.is_dir():
        print(f"error: i18n directory not found: {i18n_dir}", file=sys.stderr)
        return 2
    if not fonts_dir.is_dir():
        print(f"error: fonts directory not found: {fonts_dir}", file=sys.stderr)
        return 2
    if not rust_src.is_dir():
        print(f"error: Rust source directory not found: {rust_src}", file=sys.stderr)
        return 2

    failures = []

    # egui feature wiring in the app manifest: `default_fonts` makes
    # Ubuntu-Light/egui-icons always available for the check; the gated emoji
    # fonts are only compiled when `monochrome_emoji_fonts` is enabled, and are
    # deliberately never counted as coverage (bundled assets must cover them).
    manifest_text = ""
    for manifest in (root / "Cargo.toml", root / "crates/smoothscroll-app/Cargo.toml"):
        if manifest.is_file():
            manifest_text += manifest.read_text(encoding="utf-8")
    if "default_fonts" not in manifest_text:
        failures.append(
            "eframe/egui `default_fonts` feature not found in workspace/app Cargo.toml; "
            "always-on defaults (Ubuntu-Light, egui-icons) would not be compiled"
        )
    mono_feature_on = "monochrome_emoji_fonts" in manifest_text

    # ---- load bundled fonts ----
    print(f"Font coverage check — root {root}")
    print()
    print(f"Bundled asset fonts ({fonts_dir}):")
    bundled_cmaps = {}
    for filename, role, description in BUNDLED_FONTS:
        path = fonts_dir / filename
        if not path.is_file():
            print(f"  MISSING  {filename:34s}  ({role}: {description})")
            failures.append(f"missing bundled font: {filename} ({description})")
            continue
        try:
            cmap, glyphs = load_cmap(path)
        except Exception as exc:  # corrupt font
            print(f"  ERROR    {filename:34s}  {exc}")
            failures.append(f"unreadable bundled font: {filename} ({exc})")
            continue
        bundled_cmaps[filename] = cmap
        print(
            f"  ok       {filename:34s}  {path.stat().st_size:>9,} B  "
            f"{glyphs:>5,} glyphs  {len(cmap):>5,} cmap cps  [{role}] {description}"
        )

    # ---- load egui default fonts ----
    print()
    default_cmaps = {}
    mono_cmaps = {}
    gated_cmaps = {}
    if default_fonts_dir is not None and default_fonts_dir.is_dir():
        print(f"egui default fonts ({default_fonts_dir}):")
    else:
        print(
            "egui default fonts: NOT FOUND (pass --default-fonts-dir; defaults counted as absent)"
        )
        failures.append(
            "epaint_default_fonts fonts directory not found; cannot verify always-on defaults"
        )

    def load_default_group(group, target, label, required):
        for filename, role in group:
            path = (default_fonts_dir / filename) if default_fonts_dir else None
            if path is None or not path.is_file():
                print(f"  MISSING  {filename:34s}  {label} [{role}]")
                if required:
                    failures.append(f"missing egui default font: {filename} ({role})")
                continue
            try:
                cmap, glyphs = load_cmap(path)
            except Exception as exc:
                print(f"  ERROR    {filename:34s}  {label} [{role}]: {exc}")
                if required:
                    failures.append(f"unreadable egui default font: {filename} ({exc})")
                continue
            target[filename] = cmap
            print(
                f"  ok       {filename:34s}  {path.stat().st_size:>9,} B  "
                f"{glyphs:>5,} glyphs  {len(cmap):>5,} cmap cps  {label} [{role}]"
            )

    load_default_group(DEFAULT_ALWAYS, default_cmaps, "always-on Proportional tail", True)
    load_default_group(DEFAULT_MONO_ONLY, mono_cmaps, "monospace-only, not counted", False)
    load_default_group(DEFAULT_GATED, gated_cmaps, "gated (monochrome_emoji_fonts), not counted", False)
    print(
        "  feature wiring: eframe `default_fonts` = "
        + ("on" if "default_fonts" in manifest_text else "NOT FOUND")
        + "; egui `monochrome_emoji_fonts` = "
        + ("mentioned in Cargo.toml (gated fonts still not counted)" if mono_feature_on else "off (gated fonts not compiled)")
    )
    print()

    # ---- scan sources ----
    i18n_rows = []
    for path in sorted(i18n_dir.glob("*.json")):
        cps, occurrences = json_codepoints(path)
        i18n_rows.append((path.name, cps, occurrences))
    if not i18n_rows:
        print(f"error: no JSON files in {i18n_dir}", file=sys.stderr)
        return 2

    rust_rows = []
    for path, cps in rust_codepoints(rust_src):
        rel = path.relative_to(root / "crates" / "smoothscroll-app").as_posix()
        rust_rows.append((rel, cps))

    overall = set()
    sources = defaultdict(set)
    for label, cps, _occ in i18n_rows:
        overall |= cps
        for cp in cps:
            sources[cp].add(label)
    for label, cps in rust_rows:
        overall |= cps
        for cp in cps:
            sources[cp].add(label)

    def covers_bundled(cp: int) -> list[str]:
        return [filename for filename, cmap in bundled_cmaps.items() if cp in cmap]

    def covers_default(cp: int) -> list[str]:
        return [filename for filename, cmap in default_cmaps.items() if cp in cmap]

    def covers_gated(cp: int) -> list[str]:
        return [filename for filename, cmap in gated_cmaps.items() if cp in cmap]

    def summarize(cps):
        bundled = {cp for cp in cps if covers_bundled(cp)}
        defaults = {cp for cp in cps if cp not in bundled and covers_default(cp)}
        missing = cps - bundled - defaults
        return bundled, defaults, missing

    def print_table(title, headers, rows):
        print(title)
        widths = [len(h) for h in headers]
        for row in rows:
            for idx, cell in enumerate(row):
                widths[idx] = max(widths[idx], len(str(cell)))
        print("  " + "  ".join(h.ljust(widths[i]) for i, h in enumerate(headers)))
        print("  " + "  ".join("-" * widths[i] for i in range(len(headers))))
        for row in rows:
            print("  " + "  ".join(str(cell).ljust(widths[i]) for i, cell in enumerate(row)))
        print()

    # ---- i18n table ----
    i18n_table = []
    for label, cps, occurrences in i18n_rows:
        bundled, defaults, missing = summarize(cps)
        i18n_table.append(
            [label, len(cps), occurrences, len(bundled), len(defaults), len(missing)]
        )
    print_table(
        "i18n assets — unique non-ASCII codepoints (keys + values):",
        ["file", "unique", "occurrences", "bundled", "egui-default", "missing"],
        i18n_table,
    )

    # ---- Rust literals table ----
    rust_table = []
    for label, cps in rust_rows:
        bundled, defaults, missing = summarize(cps)
        rust_table.append([label, len(cps), len(bundled), len(defaults), len(missing)])
    print_table(
        "Rust UI string literals — unique non-ASCII codepoints "
        "(crates/smoothscroll-app/src/**/*.rs):",
        ["file", "unique", "bundled", "egui-default", "missing"],
        rust_table,
    )

    # ---- overall coverage ----
    all_bundled, all_defaults, all_missing = summarize(overall)
    print("Overall coverage (i18n + Rust UI literals):")
    print(
        f"  unique non-ASCII codepoints : {len(overall)} "
        f"({len(all_bundled)} bundled, {len(all_defaults)} egui-default-only, {len(all_missing)} missing)"
    )
    print("  bundled font usage (unique scanned codepoints):")
    for filename, role, _desc in BUNDLED_FONTS:
        if filename not in bundled_cmaps:
            continue
        covered = {cp for cp in overall if cp in bundled_cmaps[filename]}
        print(f"    {role:14s} {filename:34s} {len(covered):>4} cps")
    noto_core = set()
    for filename, role, _desc in BUNDLED_FONTS:
        if role in ("NotoSC", "NotoSC-Bold", "NotoDeva", "NotoDeva-Bold") and filename in bundled_cmaps:
            noto_core |= bundled_cmaps[filename]
    for filename, role, _desc in BUNDLED_FONTS:
        if role in ("NotoSymbols", "NotoEmoji") and filename in bundled_cmaps:
            needed = sorted(cp for cp in overall if cp in bundled_cmaps[filename] and cp not in noto_core)
            rendered = ", ".join(f"U+{cp:04X} {chr(cp)!r}" for cp in needed) or "(none)"
            print(f"    {role:14s} {filename:34s} needed for: {rendered}")

    if all_defaults:
        by_font = defaultdict(list)
        for cp in sorted(all_defaults):
            by_font[tuple(covers_default(cp))].append(cp)
        print("  covered only by egui always-on defaults (not bundled):")
        for fonts, cps in sorted(by_font.items()):
            chars = " ".join(f"{chr(cp)}(U+{cp:04X})" for cp in cps)
            print(f"    {' + '.join(fonts)}: {chars}")
    if not all_defaults and not all_missing:
        print("  no codepoint relies on egui defaults; all non-ASCII glyphs are bundled")

    # ---- missing details ----
    if all_missing:
        print()
        print(
            f"MISSING — {len(all_missing)} codepoint(s) not covered by bundled fonts "
            "or egui's always-on defaults:"
        )
        for cp in sorted(all_missing):
            gated = covers_gated(cp)
            srcs = ", ".join(sorted(sources[cp]))
            if gated:
                hint = (
                    f"present in gated egui fallback {'+'.join(gated)}, but that requires "
                    "monochrome_emoji_fonts (not enabled); bundle a subset in assets/fonts"
                )
            elif classify(cp) == "emoji/symbol":
                hint = (
                    "bundle a subset of a Noto OFL symbol/emoji font covering it "
                    "(NotoEmoji / NotoSansSymbols2 / NotoSansMath) in assets/fonts"
                )
            else:
                hint = (
                    "bundle a Noto OFL subset covering it (Devanagari -> "
                    "NotoSansDevanagari; text -> NotoSansSC) in assets/fonts"
                )
            print(f"  {glyph_label(cp)}")
            print(f"      in: {srcs}")
            print(f"      fix: {hint}")
    else:
        print()
        print("No missing non-ASCII codepoints: every scanned glyph is covered.")

    if args.verbose:
        print()
        print("Per-codepoint coverage:")
        for cp in sorted(overall):
            names = covers_bundled(cp) or covers_default(cp)
            print(f"  U+{cp:04X} {chr(cp)!r} -> {', '.join(names)}")

    print()
    if failures:
        print("FAILURES:")
        for failure in failures:
            print(f"  - {failure}")
    if all_missing or failures:
        print(
            f"FAIL: {len(all_missing)} missing codepoint(s), {len(failures)} font failure(s)."
        )
        return 1
    print(
        f"PASS: {len(overall)} unique non-ASCII codepoints covered; 0 missing; "
        f"{len(bundled_cmaps)} bundled + {len(default_cmaps)} egui-default fonts checked."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
