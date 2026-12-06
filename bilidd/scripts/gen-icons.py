from PIL import Image
import os, shutil
root = r"D:\Projects\BiliDDown\bilidd\crates\gui\icons"
src = Image.open(os.path.join(root, "source-bilibili-pc-master.png")).convert("RGBA")
print("source", src.size)
# 所有既有 PNG 按原尺寸重绘（保留模板文件名/尺寸约定）
for name in os.listdir(root):
    if not name.endswith(".png") or name == "source-bilibili-512.png":
        continue
    p = os.path.join(root, name)
    w, h = Image.open(p).size
    src.resize((w, h), Image.LANCZOS).save(p)
    print("png", name, (w, h))
# Windows ico / macOS icns：Pillow 只产出 <= 源尺寸的帧，
# 故先 LANCZOS 放大到 256 作中间源（官方 PC favicon 仅 32px，大尺寸均为放大）。
big = src.resize((256, 256), Image.LANCZOS)
big.save(os.path.join(root, "icon.ico"), sizes=[(16,16),(24,24),(32,32),(48,48),(64,64),(128,128),(256,256)])
print("ico ok")
try:
    big.save(os.path.join(root, "icon.icns"))
    print("icns ok")
except Exception as e:
    print("icns skipped:", e)
# 前端品牌图 + favicon（public 单源）
pub = r"D:\Projects\BiliDDown\bilidd\crates\gui\frontend\public"
os.makedirs(pub, exist_ok=True)
src.resize((64, 64), Image.LANCZOS).save(os.path.join(pub, "brand.png"))
print("public/brand.png ok")
