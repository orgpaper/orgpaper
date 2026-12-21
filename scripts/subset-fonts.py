#!/usr/bin/env python3
"""Regenerate the embedded Iosevka subset fonts used by the app.

Manual maintenance tool (CI never runs it: the subsetted TTFs are
committed under crates/orgpaper-app/assets/fonts/). It downloads the
pinned upstream release archives, extracts only the faces the app
renders with, renames their families to the OrgPaper-prefixed names
(so a system-wide Iosevka can never shadow the embedded faces), and
subsets each face to the Unicode ranges the editor actually needs.

Memory stays bounded by construction: fonts are processed one face
per subprocess (pyftsubset CLI / a short-lived rename worker), and
only ever from single-face .ttf files -- never from the SuperTTC
collections, which would load hundreds of faces at once.

Requires: python3 with fontTools, and pyftsubset on PATH. The flake
devShell provides both (`nix develop`); otherwise e.g.
`nix shell nixpkgs#fonttools` plus a fontTools python package.
"""

import hashlib
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

VERSION = "34.9.2"

# name -> (url, sha256 of the zip)
ARCHIVES = {
    "aile": (
        f"https://github.com/be5invis/Iosevka/releases/download/v{VERSION}/"
        f"PkgTTF-Unhinted-IosevkaAile-{VERSION}.zip",
        "a51ec2cb858dfbe6733687c79ddaa6d163029a030d6ea112cbfc5aa3bb1297ae",
    ),
    "curly": (
        f"https://github.com/be5invis/Iosevka/releases/download/v{VERSION}/"
        f"PkgTTF-Unhinted-IosevkaTermCurly-{VERSION}.zip",
        "a831d9fa8b650f3c062d8803dba3e2d519a51c812694f466a2614d7075533bbc",
    ),
}

# (archive key, upstream face suffix, style label, PostScript suffix)
FACES = [
    ("aile", "Regular", "Regular", "Regular"),
    ("aile", "Italic", "Italic", "Italic"),
    ("aile", "Bold", "Bold", "Bold"),
    ("aile", "BoldItalic", "Bold Italic", "BoldItalic"),
    ("aile", "SemiBold", "SemiBold", "SemiBold"),
    ("curly", "Regular", "Regular", "Regular"),
    ("curly", "Italic", "Italic", "Italic"),
]

FAMILIES = {
    "aile": ("IosevkaAile", "OrgPaper Iosevka Aile", "OrgPaperIosevkaAile"),
    "curly": ("IosevkaTermCurly", "OrgPaper Iosevka Term Curly", "OrgPaperIosevkaTermCurly"),
}

# Deliberately NOT included: emoji ranges (U+1F300-U+1FAFF) and CJK
# ideographs. Iosevka has only ~100 monochrome emoji-adjacent glyphs
# (which would shadow the system colour-emoji font) and no CJK at
# all; both fall back to system fonts at shaping time. Script ranges
# absent from the source font (e.g. Hebrew) are harmless no-ops.
UNICODES = ",".join(
    [
        "U+0020-007E", "U+00A0-00FF", "U+0100-024F", "U+0250-02FF",
        "U+0300-036F", "U+0370-03FF", "U+0400-052F", "U+0530-058F",
        "U+0590-05FF", "U+0600-06FF", "U+1D00-1D7F", "U+1E00-1EFF",
        "U+2000-206F", "U+2070-209F", "U+20A0-20BF", "U+2100-214F",
        "U+2190-21FF", "U+2200-22FF", "U+2300-23FF", "U+2460-24FF",
        "U+2500-257F", "U+2580-259F", "U+25A0-25FF", "U+2600-266F",
        "U+2700-27BF", "U+2900-297F", "U+3000-303F", "U+FB01-FB06",
        "U+FF01-FF65", "U+1D400-1D7CB",
    ]
)
LAYOUT_FEATURES = "kern,mark,mkmk,ccmp,locl,liga,calt,rlig,tnum,frac,zero"

BUDGET_BYTES = 10 * 1024 * 1024
ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "crates" / "orgpaper-app" / "assets" / "fonts"


def rename_worker(src: str, dst: str, family: str, full: str, ps_name: str, style: str) -> None:
    """Rename a font's family to the OrgPaper-prefixed one.

    Run as its own subprocess (see main) so only one font is ever
    loaded at a time.
    """
    from fontTools.ttLib import TTFont

    font = TTFont(src)
    name = font["name"]
    entries = {1: family, 2: style, 4: full, 6: ps_name, 16: family, 17: style}
    platforms = [(3, 1, 0x409), (1, 0, 0), (0, 3, 0)]
    for name_id, text in entries.items():
        for plat, enc, lang in platforms:
            name.setName(text, name_id, plat, enc, lang)
    font.save(dst)
    font.close()


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def check_font(path: Path, family: str) -> None:
    """Light verification: name table + cmap spot checks (lazy load)."""
    from fontTools.ttLib import TTFont

    font = TTFont(str(path), lazy=True)
    names = font["name"]
    got = names.getDebugName(1)
    assert got == family, f"{path.name}: family {got!r} != {family!r}"
    cmap = font.getBestCmap()
    for cp, label in [(0x41, "A"), (0x416, "Cyrillic Zhe"), (0x3C9, "omega"), (0x2500, "box")]:
        assert cp in cmap, f"{path.name}: missing U+{cp:04X} ({label})"
    assert 0x1F600 not in cmap, f"{path.name}: emoji glyph leaked into subset"
    assert 0x4E2D not in cmap, f"{path.name}: CJK glyph leaked into subset"
    font.close()


def main() -> int:
    if len(sys.argv) == 8 and sys.argv[1] == "--rename-worker":
        _, _, src, dst, family, full, ps_name, style = sys.argv
        rename_worker(src, dst, family, full, ps_name, style)
        return 0

    pyftsubset = shutil.which("pyftsubset")
    if pyftsubset is None:
        print("error: pyftsubset not found on PATH (nix develop provides it)", file=sys.stderr)
        return 1
    try:
        import fontTools  # noqa: F401
    except ImportError:
        print("error: fontTools not importable by this python (nix develop provides it)", file=sys.stderr)
        return 1

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    total = 0
    with tempfile.TemporaryDirectory(prefix="orgpaper-fonts-") as tmp:
        tmp = Path(tmp)
        zips: dict[str, Path] = {}
        for key, (url, digest) in ARCHIVES.items():
            zp = tmp / f"{key}.zip"
            print(f"downloading {url}")
            urllib.request.urlretrieve(url, zp)
            got = sha256(zp)
            if got != digest:
                print(f"error: {zp.name} sha256 {got} != pinned {digest}", file=sys.stderr)
                return 1
            zips[key] = zp

        for key, suffix, style, ps_suffix in FACES:
            upstream_base, family, ps_base = FAMILIES[key]
            src_name = f"{upstream_base}-{suffix}.ttf"
            out_name = f"{ps_base}-{ps_suffix}.ttf"
            src = tmp / src_name
            with zipfile.ZipFile(zips[key]) as zf:
                zf.extract(src_name, tmp)
            renamed = tmp / f"renamed-{out_name}"
            full = f"{family} {style}"
            ps_name = f"{ps_base}-{ps_suffix}"
            subprocess.run(
                [sys.executable, __file__, "--rename-worker",
                 str(src), str(renamed), family, full, ps_name, style],
                check=True,
            )
            out = OUT_DIR / out_name
            subprocess.run(
                [
                    pyftsubset, str(renamed),
                    f"--output-file={out}",
                    f"--unicodes={UNICODES}",
                    f"--layout-features={LAYOUT_FEATURES}",
                    "--no-hinting",
                    "--drop-tables+=DSIG,gasp",
                    "--name-legacy",
                    "--notdef-glyph", "--notdef-outline",
                    "--recalc-bounds",
                    "--glyph-names=",
                    "--name-IDs=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,16,17,18",
                ],
                check=True,
            )
            check_font(out, family)
            size = out.stat().st_size
            total += size
            print(f"{out_name}: {size / 1e6:.3f} MB")

    print(f"total: {total / 1e6:.2f} MB (budget {BUDGET_BYTES / 1e6:.0f} MB)")
    if total > BUDGET_BYTES:
        print("error: subset total exceeds budget", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
