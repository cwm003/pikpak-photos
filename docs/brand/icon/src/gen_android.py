"""Writes the Android adaptive icon layers from the same geometry. Run: python3 gen_android.py"""
import math, os
HERE = os.path.dirname(os.path.abspath(__file__))
exec(open(os.path.join(HERE, "gen_icon.py")).read().split("def grads")[0])  # geometry + palette
RES = os.path.join(HERE, "..", "..", "..", "..", "android", "app", "src", "main", "res")
# farthest point from mark centre (128,128): bottom box corners
far = math.hypot(bx1 - br - 128, by1 - br - 128) + br
f = round(33 / far, 4)            # fit 66dp safe circle in 108dp layer
t = round(54 - 128 * f, 3)
print("scale", f, "translate", t, "far", round(far, 1))
HDR = ('<?xml version="1.0" encoding="utf-8"?>\n'
       '<!-- Generated from docs/brand/icon masters (256 grid). Do not hand-edit paths. -->\n')
def grad(cin, cout):
    return (f'<aapt:attr name="android:fillColor"><gradient android:type="radial" '
            f'android:centerX="{cx}" android:centerY="{cy}" android:gradientRadius="{2*r}">'
            f'<item android:offset="0.05" android:color="{cin}"/>'
            f'<item android:offset="0.85" android:color="{cout}"/></gradient></aapt:attr>')
def vec(body, aapt=False):
    ns = ' xmlns:aapt="http://schemas.android.com/aapt"' if aapt else ""
    return (HDR + f'<vector xmlns:android="http://schemas.android.com/apk/res/android"{ns}\n'
            '    android:width="108dp" android:height="108dp"\n'
            '    android:viewportWidth="108" android:viewportHeight="108">\n'
            f'    <group android:scaleX="{f}" android:scaleY="{f}" android:translateX="{t}" android:translateY="{t}">\n'
            f'{body}    </group>\n</vector>\n')
fg = (f'        <path android:pathData="{yellow()}">{grad(YEL_IN, YEL_OUT)}</path>\n'
      f'        <path android:pathData="{red()}">{grad(RED_IN, RED_OUT)}</path>\n'
      f'        <path android:fillColor="{BOX}" android:pathData="{box()}"/>\n'
      f'        <path android:fillColor="{FACE}" android:pathData="{face()}"/>\n')
mono = (f'        <path android:fillColor="#FFFFFFFF" android:pathData="{yellow()}"/>\n'
        f'        <path android:fillColor="#FFFFFFFF" android:pathData="{red()}"/>\n'
        f'        <path android:fillColor="#FFFFFFFF" android:fillType="evenOdd" android:pathData="{box()}{face()}"/>\n')
open(f"{RES}/drawable/ic_launcher_foreground.xml", "w").write(vec(fg, aapt=True))
open(f"{RES}/drawable/ic_launcher_monochrome.xml", "w").write(vec(mono))
os.makedirs(f"{RES}/mipmap-anydpi-v26", exist_ok=True)
open(f"{RES}/mipmap-anydpi-v26/ic_launcher.xml", "w").write(
    '<?xml version="1.0" encoding="utf-8"?>\n'
    '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
    '    <background android:drawable="@color/ic_launcher_background" />\n'
    '    <foreground android:drawable="@drawable/ic_launcher_foreground" />\n'
    '    <monochrome android:drawable="@drawable/ic_launcher_monochrome" />\n'
    '</adaptive-icon>\n')
open(f"{RES}/values/ic_launcher_background.xml", "w").write(
    '<?xml version="1.0" encoding="utf-8"?>\n<resources>\n'
    f'    <color name="ic_launcher_background">{TILE}</color>\n</resources>\n')
