# Render the selected Stitch shooting star for Windows at each native size.
#   python -m pip install Pillow resvg-py
#   python scripts/make-icon.py
import os
from io import BytesIO
from shutil import copyfile

from PIL import Image
from resvg_py import svg_to_bytes

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
ARTWORK = os.path.join(ROOT, "res", "spark.svg")


def draw(size):
    # Supersample the rounded corners and trails at each Windows icon size.
    png = svg_to_bytes(svg_path=ARTWORK, width=size * 4, height=size * 4)
    with Image.open(BytesIO(png)) as image:
        return image.resize((size, size), Image.Resampling.LANCZOS)


def main():
    frames = [draw(s) for s in ICO_SIZES]
    big = frames[-1]
    big.save(os.path.join(ROOT, "res", "pixelperch.ico"), sizes=[(s, s) for s in ICO_SIZES], append_images=frames[:-1])
    copyfile(os.path.join(ROOT, "res", "pixelperch.ico"), os.path.join(ROOT, "spark", "assets", "pane.ico"))
    assets = os.path.join(ROOT, "package", "content", "Assets")
    draw(150).save(os.path.join(assets, "logo.png"))
    draw(256).save(os.path.join(assets, "logo44.png"))
    store()
    print("icon written:", ICO_SIZES)


def store():
    """The Microsoft Store package's logos, each at the sizes Windows asks for."""
    to = os.path.join(ROOT, "package", "store", "Assets")
    os.makedirs(to, exist_ok=True)
    for name, size in [("StoreLogo", 50), ("Square44x44Logo", 44), ("Square150x150Logo", 150)]:
        for scale in (100, 200):
            draw(size * scale // 100).save(os.path.join(to, f"{name}.scale-{scale}.png"))
    for size in (16, 20, 24, 32, 40, 48, 64, 256):
        for kind in ("", "_altform-unplated", "_altform-lightunplated"):
            draw(size).save(os.path.join(to, f"Square44x44Logo.targetsize-{size}{kind}.png"))


if __name__ == "__main__":
    main()
