# PikPak Photos app icon

**Idea:** the top half of a photo pinwheel, packed into PikPak's smiling box. The yellow blade lies flat on the left with its dome up. The red blade stands on the right with its curve facing right, as in the 2025 Google Photos icon. The blue and green blades are hidden inside the box. Each blade glows lighter at the centre, like the late-2025 gradient update.

This icon is a parody. It sits close to two real marks: the Google Photos pinwheel and the PikPak box mascot. Before publishing to the App Store or Play Store, get a trademark check. Both stores reject icons that look like another company's app (App Store guideline 4.1; Google Play's impersonation policy).

## Files

| File | Use |
|---|---|
| `svg/app-icon.svg` | Master app icon: full-bleed square on PikPak blue. iOS and the stores round the corners themselves. |
| `svg/app-icon-small.svg` | Small cut for 32 px and below: flat colours, bigger eyes, no smile. |
| `svg/symbol-colour.svg` | Mark on a transparent background, with the gradient glow. For light backgrounds. |
| `svg/symbol-flat.svg` | Same mark in flat colours, for print and anywhere gradients can't render. |
| `svg/symbol-small.svg` | Small cut of the mark, transparent. |
| `svg/symbol-black.svg`, `svg/symbol-white.svg` | One-colour versions. The face is a real cut-out. |
| `png/app-icon-1024.png` | App Store size: 1024 px, no alpha channel. |
| `png/play-store-512.png` | Play Store listing icon. |
| `png/*-on-white.png` | 1024 px previews on white. They are not transparent, because the renderer used here (Quick Look) can't output transparency. Use the SVGs when you need transparency. |
| `web/` | `favicon.svg`, `favicon-32.png`, `apple-touch-icon.png` (180), `icon-192.png`, `icon-512.png`. There is no `.ico` or webmanifest, because the repo has no web app. |
| `src/gen_icon.py` | Builds every SVG master from one geometry file. |
| `src/gen_android.py` | Builds the Android adaptive-icon layers from the same geometry. |

To change the icon, edit `src/gen_icon.py` and run both scripts. Then re-render the PNGs. Don't hand-edit the generated Android XML.

## Where it is wired in

- **Android:** `res/mipmap-anydpi-v26/ic_launcher.xml` is an adaptive icon with three layers:
  - background: `@color/ic_launcher_background`
  - foreground: `drawable/ic_launcher_foreground.xml`, a vector with radial gradients
  - monochrome: `drawable/ic_launcher_monochrome.xml`, used for Android 13+ themed icons

  The foreground is scaled to 0.2861, so its farthest point (the bottom corners of the box) sits on the 66 dp safe circle. The manifest uses `@mipmap/ic_launcher` for both `icon` and `roundIcon`.
- **iOS:** `PikPakPhotos/Assets.xcassets/AppIcon.appiconset` holds a single 1024 px universal icon. `project.yml` sets `ASSETCATALOG_COMPILER_APPICON_NAME: AppIcon`. Run `xcodegen` again after pulling these changes.

## Colours

| Role | HEX | RGB |
|---|---|---|
| Tile / face (PikPak blue) | `#306EFF` | 48 110 255 |
| Box | `#FFFFFF` | 255 255 255 |
| Red blade, outer → centre | `#F2413A` → `#FF77B4` | 242 65 58 → 255 119 180 |
| Yellow blade, outer → centre | `#FFB300` → `#FFEC6E` | 255 179 0 → 255 236 110 |

These hues are our own values, chosen to sit near Google's colours without copying them. The flat versions use the outer colours.

## Rules

- **Clear space:** keep at least half the box height empty on every side.
- **Minimum size:** use the full icon at 40 px and above. Below 40 px, use the small cut.
- **Backgrounds:** use the colour mark on white or on PikPak blue. On photos or busy backgrounds, use the white one-colour version.
- **Don't:**
  - recolour the blades
  - add the blue and green blades back in (that becomes Google's full pinwheel)
  - flip or mirror the mark (the blade order matters)
  - add outlines or shadows
  - stretch the mark
