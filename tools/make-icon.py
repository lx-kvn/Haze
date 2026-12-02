"""把 assets/icon/haze-1024.png 縮成各種尺寸，包成 assets/icon/haze.ico。

用法（在專案根目錄）：
    python -I tools/make-icon.py

需要 Pillow（pip install pillow）。換了原圖就重跑一次，把產生的 haze.ico 一起 commit。

- 256 px 存成 PNG（.ico 允許，檔案小）；其他尺寸存成未壓縮的 32 位元 BMP，
  因為程式執行時（src/win/system/icon.rs）要自己讀出像素來畫系統匣的提示版本，BMP 好讀。
- 20、28、40 是 125%、175%、250% 螢幕縮放時系統匣、工作列會用到的尺寸，放進去才不會被 Windows 再縮一次變糊。
"""

import io
import struct
import sys
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "assets" / "icon" / "haze-1024.png"
DST = ROOT / "assets" / "icon" / "haze.ico"
SIZES = [16, 20, 24, 28, 32, 40, 48, 64, 256]


def bmp_entry(img: Image.Image) -> bytes:
    """.ico 裡的 BMP：BITMAPINFOHEADER（高度寫兩倍）+ 由下往上的 BGRA + 全 0 的 AND 遮罩。"""
    w, h = img.size
    header = struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    px = img.tobytes()  # RGBA，由上往下
    rows = []
    for y in range(h - 1, -1, -1):
        row = bytearray(px[y * w * 4:(y + 1) * w * 4])
        row[0::4], row[2::4] = row[2::4], row[0::4]  # RGBA → BGRA
        rows.append(bytes(row))
    mask_stride = ((w + 31) // 32) * 4
    return header + b"".join(rows) + b"\0" * (mask_stride * h)


def main() -> int:
    src = Image.open(SRC).convert("RGBA")
    entries = []
    for s in SIZES:
        img = src.resize((s, s), Image.LANCZOS)
        if s >= 256:
            buf = io.BytesIO()
            img.save(buf, "PNG", optimize=True)
            data = buf.getvalue()
        else:
            data = bmp_entry(img)
        entries.append((s, data))

    out = bytearray(struct.pack("<HHH", 0, 1, len(entries)))
    offset = 6 + 16 * len(entries)
    for s, data in entries:
        dim = 0 if s >= 256 else s
        out += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    for _, data in entries:
        out += data
    DST.write_bytes(out)
    print(f"{DST.relative_to(ROOT)}：{len(entries)} 種尺寸，{len(out) // 1024} KB")
    return 0


if __name__ == "__main__":
    sys.exit(main())
