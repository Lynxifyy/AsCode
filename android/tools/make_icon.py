#!/usr/bin/env python3
"""Draw the AsCode launcher icon and write every density.

The mark is the VS Code silhouette, recoloured to an orange gradient, with the
Android robot sitting in the notch. Keeping the geometry here means the icon can
be regenerated at any size without a design tool.

    python3 android/tools/make_icon.py
"""

import re
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

# Silhouette of the mark in a 100x100 box: the body, two flaps and the spine.
# The notch triangle is punched out afterwards.
BODY = (
    "M70.9119 99.3171C72.4869 99.9307 74.2828 99.8914 75.8725 99.1264L96.4608 89.2197"
    "C98.6242 88.1787 100 85.9892 100 83.5872V16.4133C100 14.0113 98.6243 11.8218 "
    "96.4609 10.7808L75.8725 0.873756C73.7862 -0.130129 71.3446 0.11576 69.5135 "
    "1.44695C69.252 1.63711 69.0028 1.84943 68.769 2.08341L29.3551 38.0415L12.1872 "
    "25.0096C10.589 23.7965 8.35363 23.8959 6.86933 25.2461L1.36303 30.2549C-0.452552 "
    "31.9064 -0.454633 34.7627 1.35853 36.417L16.2471 50.0001L1.35853 63.5832C-0.454633 "
    "65.2374 -0.452552 68.0938 1.36303 69.7453L6.86933 74.7541C8.35363 76.1043 10.589 "
    "76.2037 12.1872 74.9905L29.3551 61.9587L68.769 97.9167C69.3925 98.5406 70.1246 "
    "99.0104 70.9119 99.3171Z"
)
UPPER_FLAP = (
    "M96.4614 10.7962L75.8569 0.875542C73.4719 -0.272773 70.6217 0.211611 68.75 2.08333"
    "L1.29858 63.5832C-0.515693 65.2373 -0.513607 68.0937 1.30308 69.7452L6.81272 "
    "74.754C8.29793 76.1042 10.5347 76.2036 12.1338 74.9905L93.3609 13.3699C96.086 "
    "11.3026 100 13.2462 100 16.6667V16.4275C100 14.0265 98.6246 11.8378 96.4614 10.7962Z"
)
LOWER_FLAP = (
    "M96.4614 89.2038L75.8569 99.1245C73.4719 100.273 70.6217 99.7884 68.75 97.9167"
    "L1.29858 36.4169C-0.515693 34.7627 -0.513607 31.9063 1.30308 30.2548L6.81272 "
    "25.246C8.29793 23.8958 10.5347 23.7964 12.1338 25.0095L93.3609 86.6301C96.086 "
    "88.6974 100 86.7538 100 83.3334V83.5726C100 85.9735 98.6246 88.1622 96.4614 89.2038Z"
)
SPINE = (
    "M75.8578 99.1263C73.4721 100.274 70.6219 99.7885 68.75 97.9166C71.0564 100.223 75 "
    "98.5895 75 95.3278V4.67213C75 1.41039 71.0564 -0.223106 68.75 2.08329C70.6219 "
    "0.211402 73.4721 -0.273666 75.8578 0.873633L96.4587 10.7807C98.6234 11.8217 100 "
    "14.0112 100 16.4132V83.5871C100 85.9891 98.6234 88.1786 96.4586 89.2196L75.8578 "
    "99.1263Z"
)
NOTCH = [(75.0152, 27.2989), (45.1091, 50.0), (75.0152, 72.7012)]

LIGHT = (247, 169, 59)
DARK = (214, 106, 32)
ROBOT = (61, 220, 132)
WHITE = (255, 255, 255)

TOKEN = re.compile(r"[MCLHVZQSmclhvzqs]|-?\d*\.?\d+(?:[eE][-+]?\d+)?")


def flatten(d: str, steps: int = 40) -> list[list[tuple[float, float]]]:
    """Turn an SVG path of lines and cubics into polylines."""
    tokens = TOKEN.findall(d)
    subpaths: list[list[tuple[float, float]]] = []
    current: list[tuple[float, float]] = []
    point = (0.0, 0.0)
    start = (0.0, 0.0)
    command = "M"
    i = 0
    while i < len(tokens):
        token = tokens[i]
        if token.isalpha():
            command = token
            i += 1
            if command in "Zz":
                if current:
                    current.append(start)
                    subpaths.append(current)
                    current = []
                point = start
            continue
        if command in "Mm":
            x, y = float(tokens[i]), float(tokens[i + 1])
            i += 2
            if current:
                subpaths.append(current)
            point = start = (x, y)
            current = [point]
            command = "L" if command == "M" else "l"
        elif command in "Ll":
            x, y = float(tokens[i]), float(tokens[i + 1])
            i += 2
            point = (x, y) if command == "L" else (point[0] + x, point[1] + y)
            current.append(point)
        elif command in "Hh":
            x = float(tokens[i])
            i += 1
            point = (x if command == "H" else point[0] + x, point[1])
            current.append(point)
        elif command in "Vv":
            y = float(tokens[i])
            i += 1
            point = (point[0], y if command == "V" else point[1] + y)
            current.append(point)
        elif command in "Cc":
            raw = [float(t) for t in tokens[i : i + 6]]
            i += 6
            if command == "c":
                raw = [
                    raw[0] + point[0],
                    raw[1] + point[1],
                    raw[2] + point[0],
                    raw[3] + point[1],
                    raw[4] + point[0],
                    raw[5] + point[1],
                ]
            p0 = point
            p1, p2, p3 = (raw[0], raw[1]), (raw[2], raw[3]), (raw[4], raw[5])
            for step in range(1, steps + 1):
                t = step / steps
                u = 1 - t
                x = u**3 * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t**3 * p3[0]
                y = u**3 * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t**3 * p3[1]
                current.append((x, y))
            point = p3
        else:
            raise SystemExit(f"unsupported path command {command}")
    if current:
        subpaths.append(current)
    return subpaths


def mark_mask(size: int) -> Image.Image:
    """White where the mark is solid, black in the notch and outside."""
    scale = size / 100.0
    mask = Image.new("L", (size, size), 0)
    draw = ImageDraw.Draw(mask)
    for path in (BODY, UPPER_FLAP, LOWER_FLAP, SPINE):
        for sub in flatten(path):
            draw.polygon([(x * scale, y * scale) for x, y in sub], fill=255)
    draw.polygon([(x * scale, y * scale) for x, y in NOTCH], fill=0)
    return mask


def gradient(size: int) -> Image.Image:
    """Light orange at the top right, darker at the bottom left."""
    image = Image.new("RGB", (size, size))
    pixels = image.load()
    for y in range(size):
        for x in range(size):
            t = min(1.0, max(0.0, (x + (size - y)) / (2 * size)))
            pixels[x, y] = tuple(round(DARK[c] + (LIGHT[c] - DARK[c]) * t) for c in range(3))
    return image


def robot(size: int) -> Image.Image:
    """Android head: dome, two antennae, two eyes."""
    head = size
    width = head
    height = int(head * 0.72)
    layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    left = (size - width) / 2
    top = head * 0.12
    draw.pieslice([left, top, left + width, top + height * 2], 180, 360, fill=ROBOT)
    stroke = max(2, int(head * 0.09))
    for direction in (-1, 1):
        x = left + (0 if direction < 0 else width)
        draw.line(
            [(x, top + height * 0.26), (x + direction * head * 0.24, top - head * 0.13)],
            fill=ROBOT,
            width=stroke,
        )
    eye = max(2, int(head * 0.10))
    for offset in (-0.20, 0.20):
        cx = size / 2 + offset * width
        cy = top + height * 0.42
        draw.ellipse([cx - eye, cy - eye, cx + eye, cy + eye], fill=WHITE)
    return layer


def compose(size: int, padding: float, rounded: bool) -> Image.Image:
    """Mark on a white tile, optionally with rounded corners."""
    inner = int(size * (1 - 2 * padding))
    offset = (size - inner) // 2
    tinted = gradient(inner).convert("RGBA")
    tinted.putalpha(mark_mask(inner))
    # The robot lives in the notch and is clipped by it, exactly as in the
    # supplied artwork.
    robot_size = int(inner * 0.34)
    art = robot(robot_size)
    robot_x = int(inner * 0.655) - robot_size // 2
    robot_y = int(inner * 0.45) - robot_size // 2
    full = Image.new("RGBA", (inner, inner), (0, 0, 0, 0))
    full.paste(art, (robot_x, robot_y))
    notch = Image.new("L", (inner, inner), 0)
    ImageDraw.Draw(notch).polygon(
        [(x * inner / 100, y * inner / 100) for x, y in NOTCH], fill=255
    )
    full.putalpha(ImageChops.multiply(full.split()[3], notch))
    tinted.alpha_composite(full)

    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    if rounded:
        radius = int(size * 0.22)
        ImageDraw.Draw(canvas).rounded_rectangle(
            [0, 0, size - 1, size - 1], radius=radius, fill=WHITE + (255,)
        )
    else:
        canvas = Image.new("RGBA", (size, size), WHITE + (255,))
    canvas.alpha_composite(tinted, (offset, offset))
    return canvas


def round_icon(size: int) -> Image.Image:
    """Same art, cropped to a circle for launchers that ask for it."""
    square = compose(size, 0.16, False)
    mask = Image.new("L", (size * 4, size * 4), 0)
    ImageDraw.Draw(mask).ellipse([0, 0, size * 4 - 1, size * 4 - 1], fill=255)
    square.putalpha(mask.resize((size, size), Image.LANCZOS))
    return square


DENSITIES = {"mdpi": 48, "hdpi": 72, "xhdpi": 96, "xxhdpi": 144, "xxxhdpi": 192}


def main() -> int:
    res = Path(__file__).resolve().parents[1] / "app/src/main/res"
    if not res.is_dir():
        print(f"missing {res}", file=sys.stderr)
        return 1
    for name, size in DENSITIES.items():
        folder = res / f"mipmap-{name}"
        folder.mkdir(parents=True, exist_ok=True)
        compose(size, 0.12, True).save(folder / "ic_launcher.png")
        round_icon(size).save(folder / "ic_launcher_round.png")
        print(f"wrote {folder}/ic_launcher.png ({size}px)")

    # Adaptive icon: launchers crop the outer third, so the art sits in the
    # middle 288 of the 432 canvas.
    foreground = Image.new("RGBA", (432, 432), (0, 0, 0, 0))
    foreground.alpha_composite(compose(216, 0.0, False), (108, 108))
    for name, size in (("xhdpi", 216), ("xxhdpi", 324), ("xxxhdpi", 432)):
        foreground.resize((size, size), Image.LANCZOS).save(
            res / f"mipmap-{name}" / "ic_launcher_foreground.png"
        )
    anydpi = res / "mipmap-anydpi-v26"
    anydpi.mkdir(parents=True, exist_ok=True)
    (res / "values").mkdir(parents=True, exist_ok=True)
    (res / "values/ic_launcher_background.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<resources>\n"
        '    <color name="ic_launcher_background">#FFFFFF</color>\n'
        "</resources>\n"
    )
    adaptive = (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
        '    <background android:drawable="@color/ic_launcher_background" />\n'
        '    <foreground android:drawable="@mipmap/ic_launcher_foreground" />\n'
        "</adaptive-icon>\n"
    )
    (anydpi / "ic_launcher.xml").write_text(adaptive)
    (anydpi / "ic_launcher_round.xml").write_text(adaptive)
    print("wrote adaptive icon")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
