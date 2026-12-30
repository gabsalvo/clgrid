"""Draws the README images from the screens dumped by `cargo test shots -- --ignored`.

Needs Pillow and ffmpeg (for the GIF), and Consolas, which Windows has.
"""
import json
import subprocess
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

HERE = Path(__file__).parent
BUILD = HERE / "build"
FONTS = Path("C:/Windows/Fonts")
BG, FG = (13, 17, 23), (201, 209, 217)
COLORS = {
    "Reset": None, "Black": (13, 17, 23), "White": (240, 246, 252), "Gray": (177, 186, 196),
    "DarkGray": (110, 118, 129), "Red": (255, 123, 114), "LightRed": (255, 161, 152),
    "Green": (63, 185, 80), "LightGreen": (86, 211, 100), "Yellow": (227, 179, 65),
    "LightYellow": (255, 214, 70), "Blue": (88, 166, 255), "LightBlue": (121, 192, 255),
    "Magenta": (188, 140, 255), "LightMagenta": (210, 168, 255), "Cyan": (57, 197, 207), "LightCyan": (86, 212, 221),
}
# Arms of each box-drawing character: left, right, up, down. Drawn by hand so that lines always join.
BOX = {
    "─": "1100", "│": "0011", "┌": "0101", "┐": "1001", "└": "0110", "┘": "1010",
    "━": "2200", "┃": "0022", "┏": "0202", "┓": "2002", "┗": "0220", "┛": "2020",
    "═": "2200", "║": "0022", "╔": "0202", "╗": "2002", "╚": "0220", "╝": "2020",
}


def font(size, name="consola.ttf"):
    return ImageFont.truetype(str(FONTS / name), size)


def mix(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def screen(name, size=22):
    data = json.loads((BUILD / f"{name}.json").read_text(encoding="utf-8"))
    regular, bold, symbol = font(size), font(size, "consolab.ttf"), font(round(size * 0.86), "seguisym.ttf")
    cw, ch = round(regular.getlength("M")), round(size * 1.3)
    img = Image.new("RGB", (data["w"] * cw, data["h"] * ch), BG)
    d = ImageDraw.Draw(img)
    thin = max(1, size // 14)
    for x, y, s, fg, bg, is_bold, dim, reverse in data["cells"]:
        fg, bg = COLORS.get(fg) or FG, COLORS.get(bg) or BG
        if reverse:
            fg, bg = bg, fg
        if dim:
            fg = mix(fg, bg, 0.45)
        px, py = x * cw, y * ch
        if bg != BG:
            d.rectangle([px, py, px + cw - 1, py + ch - 1], fill=bg)
        if s in BOX:
            mx, my = px + cw // 2, py + ch // 2
            ends = [(px, my), (px + cw, my), (mx, py), (mx, py + ch)]
            for arm, end in zip(BOX[s], ends):
                if arm != "0":
                    r = thin * int(arm) / 2
                    x0, x1 = sorted([mx, end[0]])
                    y0, y1 = sorted([my, end[1]])
                    d.rectangle([x0 - r, y0 - r, x1 + r - 1, y1 + r - 1], fill=fg)
        elif s.strip():
            f = symbol if s in "⚠↻●▶" else bold if is_bold else regular
            d.text((px, py + (ch - size) / 2 - 1), s, font=f, fill=fg)
    return img


def window(img, title="clgrid", pad=26, bar=44):
    """Puts a terminal screen in a plain window frame."""
    w, h = img.width + pad * 2, img.height + pad + bar + 8
    out = Image.new("RGB", (w, h), (1, 4, 9))
    d = ImageDraw.Draw(out)
    d.rounded_rectangle([0, 0, w - 1, h - 1], 16, fill=BG, outline=(48, 54, 61), width=2)
    f = font(18)
    d.text(((w - f.getlength(title)) / 2, 13), title, font=f, fill=(125, 133, 144))
    out.paste(img, (pad, bar + 4))
    return out


def banner():
    """1280x640, which is also the size of a GitHub social preview."""
    k = 2
    W, H = 1280 * k, 640 * k
    base = Image.new("RGB", (W, H), (8, 11, 16))
    d = ImageDraw.Draw(base)
    states = ["busy", "wait", "busy", "idle", "idle", "busy", "wait", "idle", "busy", "busy", "err", "idle"]
    hue = {"busy": (63, 185, 80), "wait": (255, 214, 70), "idle": (72, 79, 88), "err": (255, 123, 114)}
    label = {"busy": "● BUSY", "wait": "WAITING", "idle": "IDLE", "err": "ERROR"}
    glow = Image.new("RGB", (W, H), (0, 0, 0))
    g = ImageDraw.Draw(glow)
    left, top, tw, th, gap = 640 * k, 64 * k, 136 * k, 158 * k, 14 * k
    boxes = []
    for i, s in enumerate(states):
        x, y = left + (i % 4) * (tw + gap), top + (i // 4) * (th + gap)
        boxes.append((x, y, s, "1234567890ab"[i]))
        if s == "wait":
            g.rounded_rectangle([x - 6, y - 6, x + tw + 6, y + th + 6], 24, fill=(120, 98, 20))
    base = Image.blend(base, Image.composite(glow, base, Image.new("L", (W, H), 255)).filter(ImageFilter.GaussianBlur(44)), 0.5)
    d = ImageDraw.Draw(base)
    small, key = font(17 * k, "consolab.ttf"), font(19 * k, "consolab.ttf")
    dot = font(14 * k, "seguisym.ttf")
    for x, y, s, name in boxes:
        c = hue[s]
        d.rounded_rectangle([x, y, x + tw, y + th], 20, fill=(13, 17, 23), outline=c, width=(4 if s == "wait" else 2) * k // 2 + 1)
        d.text((x + 13 * k, y + 12 * k), f"[{name}]", font=key, fill=mix(c, (255, 255, 255), 0.35))
        tx = x + 13 * k
        text = label[s]
        if text.startswith("●"):
            d.text((tx, y + 44 * k), "●", font=dot, fill=c)
            tx, text = tx + 17 * k, text[2:]
        d.text((tx, y + 42 * k), text, font=small, fill=c)
        for j, frac in enumerate([0.78, 0.55, 0.66][: 2 if s == "idle" else 3]):
            yy = y + (80 + j * 21) * k
            d.rounded_rectangle([x + 13 * k, yy, x + 13 * k + (tw - 26 * k) * frac, yy + 7 * k], 7, fill=(38, 44, 52))
    x = 64 * k
    d.text((x, 150 * k), "clgrid", font=font(118 * k, "consolab.ttf"), fill=(240, 246, 252))
    big = font(33 * k, "consolab.ttf")
    d.text((x + 4 * k, 300 * k), "Every Claude Code session.", font=big, fill=(240, 246, 252))
    d.text((x + 4 * k, 344 * k), "One screen. Zero scrolling.", font=big, fill=(255, 214, 70))
    f = font(21 * k)
    d.text((x + 4 * k, 416 * k), "See who is waiting. Press w. Answer.", font=f, fill=(145, 152, 161))
    d.text((x + 4 * k, 448 * k), "Native Rust for Windows Terminal.", font=f, fill=(145, 152, 161))
    return base.resize((1280, 640), Image.LANCZOS)


def main():
    if not (BUILD / "grid.json").is_file():
        sys.exit("run `cargo test shots -- --ignored` first")
    banner().save(HERE / "banner.png", optimize=True)
    for name in ["grid", "new-session", "help"]:
        window(screen(name)).save(HERE / f"{name}.png", optimize=True)
    for f in sorted(BUILD.glob("frame-*.json")):
        window(screen(f.stem, 15), pad=16, bar=36).save(BUILD / f"{f.stem}.png")
    subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error", "-framerate", "2", "-i", str(BUILD / "frame-%02d.png"), "-vf",
         "split[a][b];[a]palettegen=max_colors=64[p];[b][p]paletteuse=dither=none", "-loop", "0", str(HERE / "demo.gif")],
        check=True,
    )


main()
