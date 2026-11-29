#!/usr/bin/env python3
"""用 assets/icon.svg 生成 assets/icon.ico（Windows 可执行文件图标）。

各尺寸直接由 SVG 渲染，容器里全部存 PNG：Windows Vista 起支持，256 那张也省空间
（BMP 要 270 KB）。图标改过之后手动运行一次，CI 不调用本脚本。
"""

import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

SIZES = (16, 24, 32, 48, 64, 128, 256)


def main() -> int:
    if shutil.which("rsvg-convert") is None:
        print("需要 rsvg-convert（librsvg2-bin 或 librsvg）", file=sys.stderr)
        return 1

    root = Path(__file__).resolve().parents[2]
    svg = root / "assets" / "icon.svg"
    out = root / "assets" / "icon.ico"

    with tempfile.TemporaryDirectory() as tmp:
        images = []
        for size in SIZES:
            png = Path(tmp) / f"{size}.png"
            subprocess.run(
                [
                    "rsvg-convert",
                    "-w",
                    str(size),
                    "-h",
                    str(size),
                    str(svg),
                    "-o",
                    str(png),
                ],
                check=True,
            )
            images.append(png.read_bytes())

    # ICONDIR + ICONDIRENTRY 数组 + 各帧数据；宽高字段 0 表示 256。
    header = struct.pack("<HHH", 0, 1, len(SIZES))
    offset = len(header) + 16 * len(SIZES)
    directory = bytearray()
    payload = bytearray()
    for size, image in zip(SIZES, images):
        directory += struct.pack(
            "<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), offset
        )
        offset += len(image)
        payload += image

    out.write_bytes(header + directory + payload)
    print(f"已生成 {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
