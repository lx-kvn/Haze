"""把畫面控制台拍的截圖整理成 README 用的圖：裁掉四周純黑的縮放邊框，四角切成 Win11 的圓角。

python tools/trim-shot.py <輸入.png> <輸出.png> [圓角半徑，預設 10]
畫面控制台（examples/gallery.rs --script ... shot:名字）用 PrintWindow 拍，會把視窗四周看不見的縮放邊框（約 9 px）拍成黑色。
"""
import sys
from PIL import Image, ImageDraw

src, dst = sys.argv[1], sys.argv[2]
radius = int(sys.argv[3]) if len(sys.argv) > 3 else 10
im = Image.open(src).convert("RGBA")
px = im.load()
w, h = im.size

def black(x, y):
    r, g, b, a = px[x, y]
    return a == 0 or (r + g + b) <= 3

def col_black(x): return all(black(x, y) for y in range(0, h, 2))
def row_black(y): return all(black(x, y) for x in range(0, w, 2))

l, r, t, b = 0, w - 1, 0, h - 1
while l < r and col_black(l): l += 1
while r > l and col_black(r): r -= 1
while t < b and row_black(t): t += 1
while b > t and row_black(b): b -= 1
im = im.crop((l, t, r + 1, b + 1))
mask = Image.new("L", im.size, 0)
ImageDraw.Draw(mask).rounded_rectangle((0, 0, im.size[0] - 1, im.size[1] - 1), radius=radius, fill=255)
im.putalpha(mask)
im.save(dst, optimize=True)
print(f"{dst}: 裁掉 左{l} 右{w-1-r} 上{t} 下{h-1-b} → {im.size[0]}x{im.size[1]}")
