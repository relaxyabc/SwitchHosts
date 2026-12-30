"""Generate app icon (PNG + ICO). Run: python assets/icon_gen.py"""
from PIL import Image, ImageDraw

S = 4  # supersample factor
W = 1024 * S

def lerp(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(len(a)))

def r(v):
    return v * S

img = Image.new("RGBA", (W, W), (0, 0, 0, 0))
draw = ImageDraw.Draw(img)

# blue vertical gradient tile with rounded corners
top, bottom = (91, 155, 255, 255), (45, 107, 227, 255)
gradient = Image.new("RGBA", (W, W))
gdraw = ImageDraw.Draw(gradient)
for y in range(r(64), r(960) + 1):
    t = (y - r(64)) / (r(896))
    gdraw.line([(0, y), (W, y)], fill=lerp(top, bottom, t))
mask = Image.new("L", (W, W), 0)
mdraw = ImageDraw.Draw(mask)
mdraw.rounded_rectangle([r(64), r(64), r(960), r(960)], radius=r(224), fill=255)
img.paste(gradient, (0, 0), mask)

# host list bars, fading opacity
for (x1, x2, y, alpha) in [
    (256, 768, 240, 245),
    (256, 640, 352, 195),
    (256, 704, 464, 150),
]:
    draw.rounded_rectangle(
        [r(x1), r(y), r(x2), r(y + 64)], radius=r(32), fill=(255, 255, 255, alpha)
    )

# green toggle (checked)
draw.rounded_rectangle(
    [r(256), r(600), r(768), r(776)], radius=r(88), fill=(34, 197, 94, 255)
)
knob_cx, knob_cy, knob_r = 664, 688, 62
draw.ellipse(
    [r(knob_cx - knob_r), r(knob_cy - knob_r), r(knob_cx + knob_r), r(knob_cy + knob_r)],
    fill=(255, 255, 255, 255),
)

final = img.resize((1024, 1024), Image.LANCZOS)
final.save("assets/app-icon.png")
final.save(
    "assets/app-icon.ico",
    sizes=[(256, 256), (48, 48), (32, 32), (16, 16)],
)
print("written assets/app-icon.png and assets/app-icon.ico")
