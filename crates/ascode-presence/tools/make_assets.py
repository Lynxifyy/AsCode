#!/usr/bin/env python3
"""Draw the Discord Rich Presence art into `crates/ascode-presence/assets`.

Rich Presence images are keyed, not paths: each PNG here is uploaded to the
Discord Developer Portal with the key of its filename (`lang_rust.png` becomes
`lang_rust`). The formatter in `src/formatter.rs` maps a language to those keys,
so the two lists change together.

    python3 crates/ascode-presence/tools/make_assets.py
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

SIZE = 512
ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "assets"

# The AsCode monogram, the same geometry as docs/assets/mark.svg.
MARK = [(16, 5), (27, 27), (21.8, 27), (19.7, 22.4), (12.3, 22.4), (10.2, 27), (5, 27)]
ORANGE = (242, 106, 27)

# Key, monogram, colour, optional ink. A two-letter monogram stays readable at
# the 20px Discord renders badges at; the colours are the languages' own.
LANGUAGES = [
    ("lang_rust", "RS", (183, 65, 14)),
    ("lang_typescript", "TS", (49, 120, 198)),
    ("lang_javascript", "JS", (247, 223, 30), (20, 20, 20)),
    ("lang_python", "PY", (55, 118, 171)),
    ("lang_go", "GO", (0, 173, 216), (10, 30, 40)),
    ("lang_c", "C", (168, 185, 204), (30, 30, 30)),
    ("lang_cpp", "C++", (0, 89, 156)),
    ("lang_java", "JV", (176, 114, 25)),
    ("lang_json", "{}", (110, 110, 110)),
    ("lang_toml", "TO", (156, 65, 33)),
    ("lang_yaml", "YA", (203, 23, 30)),
    ("lang_xml", "<>", (255, 102, 0)),
    ("lang_html", "H5", (227, 79, 38)),
    ("lang_css", "C#", (38, 77, 228)),
    ("lang_sql", "SQ", (51, 103, 145)),
    ("lang_markdown", "MD", (8, 63, 161)),
    ("lang_shell", "SH", (78, 170, 37)),
    ("lang_lua", "LU", (0, 0, 128)),
    ("lang_luau", "LU", (0, 150, 200)),
    ("lang_text", "TXT", (77, 77, 77)),
]


def font(size: int) -> ImageFont.FreeTypeFont:
    for path in (
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
    ):
        if Path(path).exists():
            return ImageFont.truetype(path, size)
    return ImageFont.load_default(size)


def write(image: Image.Image, name: str) -> None:
    image.save(OUT / f"{name}.png", optimize=True)


def monogram(text: str, colour, ink=(255, 255, 255)) -> Image.Image:
    image = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    draw.rounded_rectangle((0, 0, SIZE - 1, SIZE - 1), radius=96, fill=colour)
    face = font(230 if len(text) <= 2 else 170)
    box = draw.textbbox((0, 0), text, font=face)
    draw.text(
        ((SIZE - (box[2] - box[0])) / 2 - box[0], (SIZE - (box[3] - box[1])) / 2 - box[1]),
        text,
        font=face,
        fill=ink,
    )
    return image


def logo() -> Image.Image:
    image = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    scale = SIZE / 32
    draw.polygon([(x * scale, y * scale) for x, y in MARK], fill=ORANGE)
    # The counter of the A, punched out the way the SVG's inner subpath does.
    draw.polygon(
        [(16 * scale, 13.6 * scale), (18.6 * scale, 19 * scale), (13.4 * scale, 19 * scale)],
        fill=(0, 0, 0, 0),
    )
    return image


def idle() -> Image.Image:
    """A crescent, which reads as "away" at badge size."""
    image = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    draw.ellipse((72, 72, SIZE - 72, SIZE - 72), fill=(170, 178, 190))
    draw.ellipse((196, 40, SIZE + 40, SIZE - 180), fill=(0, 0, 0, 0))
    return image


def android() -> Image.Image:
    image = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    green = (61, 220, 132)
    draw.pieslice((96, 128, SIZE - 96, SIZE - 32), 180, 360, fill=green)
    draw.rectangle((96, 308, SIZE - 96, 340), fill=green)
    draw.line((160, 120, 120, 60), fill=green, width=22)
    draw.line((SIZE - 160, 120, SIZE - 120, 60), fill=green, width=22)
    for x in (190, 322):
        draw.ellipse((x, 190, x + 44, 234), fill=(255, 255, 255))
    return image


def main() -> int:
    OUT.mkdir(parents=True, exist_ok=True)
    write(logo(), "ascode_logo")
    write(logo(), "state_active")
    write(idle(), "state_idle")
    write(android(), "platform_android")
    for key, label, colour, *ink in LANGUAGES:
        write(monogram(label, colour, ink[0] if ink else (255, 255, 255)), key)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
