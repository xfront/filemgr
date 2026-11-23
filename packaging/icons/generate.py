#!/usr/bin/env python3
"""Generate the filemgr application icon in PNG / ICO / ICNS formats.

Requires Pillow. Run from anywhere: python3 packaging/icons/generate.py
"""

from pathlib import Path

from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parent
S = 4096


def rounded_gradient(size, radius, top, bottom, alpha=255):
    grad = Image.new("RGBA", size)
    draw = ImageDraw.Draw(grad)
    h = size[1]
    for y in range(h):
        t = y / max(1, h - 1)
        color = tuple(round(top[i] + (bottom[i] - top[i]) * t) for i in range(3)) + (alpha,)
        draw.line((0, y, size[0], y), fill=color)
    mask = Image.new("L", size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size[0] - 1, size[1] - 1), radius=radius, fill=255)
    out = Image.new("RGBA", size, (0, 0, 0, 0))
    out.paste(grad, (0, 0), mask)
    return out


def build_icon():
    # 背景：深蓝到青色的圆角磁贴 + 左上角柔光。
    icon = rounded_gradient((S, S), S * 0.22, (7, 88, 190), (38, 190, 240))

    glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow)
    gd.ellipse((-S * 0.30, -S * 0.36, S * 0.72, S * 0.44), fill=(255, 255, 255, 36))
    glow_mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(glow_mask).rounded_rectangle((0, 0, S - 1, S - 1), radius=S * 0.22, fill=255)
    icon = Image.alpha_composite(icon, Image.composite(glow, Image.new("RGBA", (S, S), (0, 0, 0, 0)), glow_mask))

    d = ImageDraw.Draw(icon, "RGBA")

    # 三张标签页，像叠起来的文件夹标签。
    for i, (x0, y0, x1, y1, alpha) in enumerate(
        [
            (S * 0.27, S * 0.25, S * 0.74, S * 0.45, 70),
            (S * 0.23, S * 0.29, S * 0.70, S * 0.49, 95),
            (S * 0.19, S * 0.33, S * 0.66, S * 0.53, 130),
        ]
    ):
        d.rounded_rectangle((x0, y0, x1, y1), radius=S * 0.05, fill=(255, 255, 255, alpha))

    # 文件夹阴影与主体。
    d.rounded_rectangle(
        (S * 0.17, S * 0.52, S * 0.84, S * 0.84),
        radius=S * 0.09,
        fill=(0, 35, 80, 70),
    )
    folder_back = rounded_gradient(
        (S, S), S * 0.06, (244, 251, 255), (181, 226, 255), alpha=255
    )
    folder_mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(folder_mask).rounded_rectangle(
        (S * 0.20, S * 0.42, S * 0.50, S * 0.60), radius=S * 0.045, fill=255
    )
    icon = Image.alpha_composite(icon, Image.composite(folder_back, Image.new("RGBA", (S, S), (0, 0, 0, 0)), folder_mask))

    folder_front = rounded_gradient(
        (S, S), S * 0.075, (255, 255, 255), (199, 233, 255), alpha=255
    )
    front_mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(front_mask).rounded_rectangle(
        (S * 0.15, S * 0.50, S * 0.82, S * 0.80), radius=S * 0.075, fill=255
    )
    icon = Image.alpha_composite(icon, Image.composite(folder_front, Image.new("RGBA", (S, S), (0, 0, 0, 0)), front_mask))

    d = ImageDraw.Draw(icon, "RGBA")
    d.rounded_rectangle(
        (S * 0.18, S * 0.73, S * 0.79, S * 0.76),
        radius=S * 0.015,
        fill=(94, 174, 230, 80),
    )
    return icon.resize((1024, 1024), Image.Resampling.LANCZOS)


def icns_chunk(code, data):
    return code.encode("ascii") + (len(data) + 8).to_bytes(4, "big") + data


def write_icns(img, path):
    entries = [
        ("icp4", 16),
        ("icp5", 32),
        ("icp6", 64),
        ("ic07", 128),
        ("ic08", 256),
        ("ic09", 512),
        ("ic10", 1024),
    ]
    chunks = b""
    for code, size in entries:
        buf = __import__("io").BytesIO()
        img.resize((size, size), Image.Resampling.LANCZOS).save(buf, format="PNG")
        chunks += icns_chunk(code, buf.getvalue())
    header = b"icns" + (len(chunks) + 8).to_bytes(4, "big")
    path.write_bytes(header + chunks)


def main():
    icon = build_icon()
    icon.save(OUT / "filemgr.png", optimize=True)
    icon.resize((512, 512), Image.Resampling.LANCZOS).save(
        OUT / "filemgr_512.png", optimize=True
    )
    icon.save(
        OUT / "filemgr.ico",
        sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    write_icns(icon, OUT / "filemgr.icns")
    print("generated:", ", ".join(p.name for p in sorted(OUT.glob("filemgr.*"))))


if __name__ == "__main__":
    main()
