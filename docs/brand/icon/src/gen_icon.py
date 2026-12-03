"""PikPak Photos icon masters. Run: python3 gen_icon.py  (writes ../svg/*.svg)

Pinwheel half (yellow dome left, red D right, centre glow) packed into a smiling box."""
import os
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "svg")

# Palette (own values, Google-adjacent hues)
TILE = "#306EFF"   # PikPak blue
BOX = "#FFFFFF"
FACE = "#306EFF"
RED_OUT, RED_IN = "#F2413A", "#FF77B4"
YEL_OUT, YEL_IN = "#FFB300", "#FFEC6E"

# Geometry on 256 grid
cx, cy = 128, 120          # pinwheel centre (sits on box rim)
r = 40                     # blade radius
s = round(0.09 * r, 2)     # strip under flat edge (as in a real pinwheel blade)
k = s                      # outer-corner rounding
g = 8                      # gap blade->box
bx0, bx1 = 40, 216         # box
by0, by1 = cy + g, cy + g + 88
br, tr = 22, 6             # bottom / top corner radii

def yellow():  # lies on left radius, dome up
    # disc centre (cx-r, cy-s); flat edge on y=cy
    x0 = cx - 2*r
    return (f"M{cx-r:g} {cy-s-r:g}A{r} {r} 0 0 1 {cx:g} {cy-s:g}V{cy:g}H{x0+k:g}"
            f"A{k} {k} 0 0 1 {x0:g} {cy-k:g}V{cy-s:g}A{r} {r} 0 0 1 {cx-r:g} {cy-s-r:g}Z")
def red():     # stands on top radius, curve to the right
    y0 = cy - 2*r
    return (f"M{cx+s+r:g} {cy-r:g}A{r} {r} 0 0 1 {cx+s:g} {cy:g}H{cx:g}V{y0+k:g}"
            f"A{k} {k} 0 0 1 {cx+k:g} {y0:g}H{cx+s:g}A{r} {r} 0 0 1 {cx+s+r:g} {cy-r:g}Z")
def box():
    return (f"M{bx0+tr} {by0}H{bx1-tr}A{tr} {tr} 0 0 1 {bx1} {by0+tr}V{by1-br}"
            f"A{br} {br} 0 0 1 {bx1-br} {by1}H{bx0+br}A{br} {br} 0 0 1 {bx0} {by1-br}"
            f"V{by0+tr}A{tr} {tr} 0 0 1 {bx0+tr} {by0}Z")
mx = (bx0 + bx1) / 2
def face(small=False):
    if small:  # eyes only, bigger
        return "".join(f"M{x-8:g} {by0+22}h16v32h-16Z" for x in (mx-32, mx+32))
    eyes = "".join(f"M{x-6:g} {by0+20}a6 6 0 0 1 12 0v16a6 6 0 0 1 -12 0Z" for x in (mx-30, mx+30))
    sy = by0 + 54
    smile = (f"M{mx-24:g} {sy}A26 26 0 0 0 {mx+24:g} {sy}"
             f"A4 4 0 0 0 {mx+16.5:g} {sy-3.5}A18 18 0 0 1 {mx-16.5:g} {sy-3.5}"
             f"A4 4 0 0 0 {mx-24:g} {sy}Z")
    return eyes + smile

def grads():
    R = 2 * r
    return ("<defs>"
            f'<radialGradient id="gy" gradientUnits="userSpaceOnUse" cx="{cx}" cy="{cy}" r="{R}">'
            f'<stop offset=".05" stop-color="{YEL_IN}"/><stop offset=".85" stop-color="{YEL_OUT}"/></radialGradient>'
            f'<radialGradient id="gr" gradientUnits="userSpaceOnUse" cx="{cx}" cy="{cy}" r="{R}">'
            f'<stop offset=".05" stop-color="{RED_IN}"/><stop offset=".85" stop-color="{RED_OUT}"/></radialGradient>'
            "</defs>")

def mark(fy, fr, fbox, fface, small=False, face_holes=False):
    if face_holes:
        return (f'<path fill="{fy}" d="{yellow()}"/><path fill="{fr}" d="{red()}"/>'
                f'<path fill="{fbox}" fill-rule="evenodd" d="{box()}{face(small)}"/>')
    return (f'<path fill="{fy}" d="{yellow()}"/><path fill="{fr}" d="{red()}"/>'
            f'<path fill="{fbox}" d="{box()}"/><path fill="{fface}" d="{face(small)}"/>')

def write(name, inner, bg=None, scale=None, title="PikPak Photos"):
    body = inner
    if scale:
        body = f'<g transform="translate(128 128) scale({scale}) translate(-128 -128)">{inner}</g>'
    bgr = f'<rect width="256" height="256" fill="{bg}"/>' if bg else ""
    svg = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><title>{title}</title>'
           f'{grads() if "url(#" in inner else ""}{bgr}{body}</svg>\n')
    open(f"{OUT}/{name}.svg", "w").write(svg)

col = mark("url(#gy)", "url(#gr)", BOX, FACE)
flat = mark(YEL_OUT, RED_OUT, BOX, FACE)
write("symbol-colour", col)                       # transparent, for light bg
write("symbol-flat", flat)                        # no gradient fallback
write("symbol-black", mark("#000", "#000", "#000", None, face_holes=True))
write("symbol-white", mark("#fff", "#fff", "#fff", None, face_holes=True))
write("symbol-small", mark(YEL_OUT, RED_OUT, BOX, FACE, small=True))
write("app-icon", col, bg=TILE, scale=0.8)        # full-bleed square (iOS masks)
write("app-icon-small", mark(YEL_OUT, RED_OUT, BOX, FACE, small=True), bg=TILE, scale=0.84)
