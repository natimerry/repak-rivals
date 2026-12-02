# Repak Rivals — identity kit v1.1

All logo artwork is pure vector, with no fonts needed to open the SVGs.

[View the brand sheet](brand-sheet.png).

**v1.1 changes**
- **The mark is the R.** The first R of REPAK is the mark itself, redrawn at text weight in Rival Red with its fold. No lockup sets the standalone mark beside the name any more.
- **Custom-cut wordmark.** R, P and S are redrawn on the mark's construction (verticals, horizontals, 45° cuts, 55.5° kick). E A K I V L stay Montserrat ExtraBold, which is already straight-cut. Montserrat's kerning and side-bearings are kept, so the rhythm doesn't change.
- **Two weights of the same R.** The standalone mark keeps its own proportions (stem 50, bars 35 on a 200 grid). The R inside the wordmark is weight-matched to Montserrat (stem 56, bars 43), so it doesn't look thin next to the E.

## Folders

| Folder | What's in it |
|---|---|
| `logo/` | **horizontal** (primary, one line), **compact** (two lines, left-aligned), **stacked** (two lines, centred). Each comes as `light-text` (for dark grounds), `dark-text` (for light grounds), `mono-white`, `mono-black`, plus `on-ink` / `on-bone` presentation files with clear space and a background. |
| `mark/` | The R on its own: full colour, single-colour red, white, black. `png/` holds 16–512 px renders. |
| `icon/` | `favicon.svg` (chamfered tile), `favicon_16.svg`, `favicon.ico` (16/32/48/64), `app-icon.svg`, `app-icon_maskable.svg` (PWA/Android safe zone), `png/` incl. `apple-touch-icon.png`. |
| `social/` | Header 2172×724 (the original format, rebuilt), X banner 1500×500, OG 1200×630, 16:9 cover, GitHub social preview 960×540, avatar 800. SVG + PNG. |
| `pattern/` | `hud-corner.svg` bracket (mirror it for the other corners) and `panel-frame.svg` UI panel. |
| `tokens/` | `tokens.css` (custom properties + `.rr-panel` chamfer clip + `.rr-display`) and `tokens.json`. |
| `brand-sheet.svg/.png` | One-page guide. |

## Core rules

- **Clear space:** ½ cap height around any lockup; ¼ mark height around the standalone mark.
- **Minimum size:** mark 16 px; horizontal lockup 160 px wide. Use the single-colour cut below 24 px.
- **Never retype the logo** in live Montserrat — its R, P and S are custom. Montserrat is for headings only.
- **Never set the mark beside the wordmark.** Use the mark alone (icons, avatars) *or* a lockup.
- **Colour:** Rival Red `#FD2A1D`, Fold Red `#A80407`, Ink `#101010`, Panel `#181818`, HUD Line `#42423F`, Bone `#FDF2E6`.
- **Geometry:** 45° for cuts and chamfers, 55.5° (the leg's "drive angle") for diagonals in the HUD brackets.
- **Single colour:** keep the whole silhouette and cut a 6-unit gap along the crease. Never just drop the fold.

## HTML head snippet

```html
<link rel="icon" href="/favicon.ico" sizes="any">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="/apple-touch-icon.png">
<meta property="og:image" content="/og-image_1200x630.png">
<meta name="theme-color" content="#101010">
```
