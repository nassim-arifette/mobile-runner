# Mobile Runner brand mark

The mark is called **Tandem**. Two device slabs stand side by side, and one rounded "run" triangle is cut through both of them and the gap between them. The triangle only exists when both devices are there, so the mark says "one run across Android and iPhone, in parallel", with the run started by you or by your agent. It is built from a few simple shapes, so it reads at 16 px and holds up at 512 px. Use the colour versions, or the mono version anywhere only one colour is possible.

## Files

| File | Use |
| --- | --- |
| `mark.svg` | Colour mark, 64 × 64 canvas (5-unit padding included). One file for light **and** dark surfaces: each colour is at least 3.2:1 on white and on `#0c0c0e`. |
| `mark-mono.svg` | One-colour mark, `fill="currentColor"`. Inline it and set the CSS `color`. If you use it as an `<img>`, it renders black. |
| `favicon.svg` | Drawn on the 16 px grid (2 px walls, 2 px gap, crisp edges), so it is not a scaled-down copy of the mark. Violet 600 by default and Violet 300 under `prefers-color-scheme: dark`. One line, single quotes, no `#` or `%`, so you can paste it into a `data:` URL as-is. |
| `app-icon.svg` | Rounded-square app icon (graphite tile, r = 14/64) with the dark-tuned mark at 62 %. |
| `app-icon-512.png` | PNG export of the app icon with transparent corners. |
| `lockup-light.svg` | Mark and wordmark for **light** backgrounds. The wordmark is outlined, the background is transparent, and the viewBox fits the artwork tightly (385.81 × 54). |
| `lockup-dark.svg` | The same lockup for **dark** backgrounds. |
| `banner-light.svg`, `banner-dark.svg` | 1280 × 320 README header: lockup, tagline (outlined) and the "device wall" texture. |
| `banner-light.png`, `banner-dark.png` | The banners exported at 2× (2560 × 640) for places that do not accept SVG. |
| `social-preview.png` | GitHub social preview, 1280 × 640, dark. |

Every SVG is hand-built and plain: absolute paths, no transforms, no editor metadata and no embedded raster images. The text is outlined from Geist (SIL Open Font License 1.1, see `studio/fonts/OFL.txt`), so no font is needed to render them. The geometry is described under Construction below.

## Construction

The mark sits on a 54 × 54 grid (the area inside the 64-unit canvas of `mark.svg`):

- **Slabs.** Two 25 × 54 rectangles with corner radius 8 and a 4-unit gap.
- **Run triangle.** The sharp triangle (11.5, 13) → (42.5, 27) → (11.5, 41) grown by a 3.5 corner radius. It is centred on the gap, so the left wall and the space right of the tip are both 8 units.
- **Corners.** The corners where the triangle meets the gap stay sharp on purpose: one cut goes through two objects.

The lockup is built from the cap height of the wordmark:

- The mark is 1.6 × the cap height.
- The gap between mark and wordmark is 0.6 × the cap height.
- The cap band is centred on the mark.
- The wordmark is Geist SemiBold (600) at −0.02 em tracking. In the banners, the tagline is Geist Regular (400) at −0.005 em.

## Colour

| Token | Hex | Where |
| --- | --- | --- |
| Violet 500 | `#7c6cf6` | The **trailing** (left) device, in every version. The core brand violet. |
| Violet 600 | `#5b4ee8` | The **lead** (right) device on light surfaces, and in `mark.svg`. The favicon on light. |
| Violet 300 | `#a594ff` | The **lead** device on dark surfaces: `lockup-dark`, `app-icon`, `banner-dark`, `social-preview`. The favicon on dark. Same value as the Studio dark accent. |
| Ink | `#18181b` | Wordmark on light. |
| Paper ink | `#ececf0` | Wordmark on dark. |
| Muted | `#55555f` / `#a3a3ad` | Tagline on light / dark. |
| Paper | `#fafafa` | Light banner surface. |
| Night | `#0c0c0e` | Dark banner and social surface. |
| Graphite tile | `#27272e` → `#121215` | App icon background (vertical gradient, 16 % → 4 % white hairline). |

The rule: the trailing device is always Violet 500, and the lead device takes whichever violet gives the most contrast on the background behind it.

Contrast for the colour versions:

| Colour | on `#ffffff` | on `#0c0c0e` | on GitHub dark `#0d1117` |
| --- | --- | --- | --- |
| `#7c6cf6` | 3.9:1 | 5.0:1 | 4.8:1 |
| `#5b4ee8` | 5.7:1 | 3.4:1 | 3.3:1 |
| `#a594ff` | 2.5:1 (do not use on light) | 7.7:1 | 7.5:1 |

## Clear space and minimum size

- **Clear space.** Keep at least **¼ of the mark height** free on every side of the mark and the lockups. This is 13.5 units on the 54 grid. The 5-unit padding inside `mark.svg` counts towards it, but the lockups have none.
- **Mark.** At least **20 px**. For 16 to 24 px (tabs, tree views, status bars), use `favicon.svg`.
- **Lockup.** At least **20 px** of mark height, which makes the lockup about 143 px wide. Below that, use the mark alone.
- **App icon.** At least **24 px**. Below that, use `favicon.svg`.

## Usage snippets

README header (GitHub picks the banner that matches the theme):

```html
<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banner-dark.svg">
    <img alt="Mobile Runner: Run Android and iPhone side by side. Test with your AI agent." src="assets/brand/banner-light.svg" width="100%">
  </picture>
</p>
```

Inline favicon. Paste the file content after `data:image/svg+xml,`; no encoding is needed:

```html
<link rel="icon" type="image/svg+xml" href="data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'><style>@media (prefers-color-scheme:dark){path{fill:rgb(165,148,255)}}</style><path fill='rgb(91,78,232)' d='M2.5 1H4.5A2.5 2.5 0 0 1 7 3.5V4.84L3.33 3.56A1 1 0 0 0 2 4.5V11.5A1 1 0 0 0 3.33 12.44L7 11.16V12.5A2.5 2.5 0 0 1 4.5 15H2.5A2.5 2.5 0 0 1 0 12.5V3.5A2.5 2.5 0 0 1 2.5 1ZM11.5 1H13.5A2.5 2.5 0 0 1 16 3.5V12.5A2.5 2.5 0 0 1 13.5 15H11.5A2.5 2.5 0 0 1 9 12.5V10.46L13.33 8.94A1 1 0 0 0 13.33 7.06L9 5.54V3.5A2.5 2.5 0 0 1 11.5 1Z'/></svg>">
```

Studio brand mark, inline, with theme-aware colours. Studio's global `svg` rule strokes every icon, so the mark turns that off:

```html
<svg class="brand-mark" viewBox="5 5 54 54" role="img" aria-label="Mobile Runner">
  <path class="t" d="M13 5H22A8 8 0 0 1 30 13V20.26L17.94 14.81A3.5 3.5 0 0 0 13 18V46A3.5 3.5 0 0 0 17.94 49.19L30 43.74V51A8 8 0 0 1 22 59H13A8 8 0 0 1 5 51V13A8 8 0 0 1 13 5Z"/>
  <path class="l" d="M42 5H51A8 8 0 0 1 59 13V51A8 8 0 0 1 51 59H42A8 8 0 0 1 34 51V41.94L48.94 35.19A3.5 3.5 0 0 0 48.94 28.81L34 22.06V13A8 8 0 0 1 42 5Z"/>
</svg>
```

```css
.brand-mark { width: 20px; height: 20px; stroke: none; }
.brand-mark .t { fill: #7c6cf6; }
.brand-mark .l { fill: light-dark(#5b4ee8, #a594ff); }
```

## Do

- Use `mark.svg` on any plain light or dark surface. Use `lockup-light` on light surfaces and `lockup-dark` on dark ones.
- Leave the triangle as negative space, so the background shows through it.
- Use `mark-mono.svg` wherever only one colour is possible: on the violet accent, on photos, in print or in terminal UIs. In mono, white on violet and ink on paper both work.
- Point the triangle right, keep the trailing device on the left, and keep the two slabs on the same baseline.
- Keep the clear space, and switch to `favicon.svg` below 20 px.

## Don't

- Fill, outline or recolour the triangle. Do not add a stroke to the mark either.
- Swap the two violets, use any other violet, or add gradients, glows or shadows to the mark.
- Skew, rotate, mirror or stagger the slabs, change their radius, or change the gap.
- Add phone details (notches, camera dots, buttons) or a third slab to the mark. The fleet belongs in the banner texture, not in the logo.
- Put the colour mark on mid-tone or violet backgrounds. Use mono white instead.
- Retype the wordmark in a live font, change its weight, or rearrange the lockup (no stacked versions, no wordmark on the left).
- Use any Apple, Android or other platform logo next to the mark as part of the brand.
