# The README is a bento tray

The repository README is built, not written by hand. `scripts/readme/build.ts` (Bun) draws every scene as a
self-contained SVG and arranges them in `README.md` (English) and `README.es.md` (Spanish). Edit the builder,
never the generated files.

```sh
bun install --cwd scripts/readme --frozen-lockfile  # once: harfbuzzjs and wawoff2 (font subsetting)
bun scripts/readme/build.ts                         # scenes + both READMEs
bun scripts/readme/build.ts --only how --png /tmp/readme-preview --no-write   # preview one module as PNG
bun scripts/readme/build.ts --check                 # fail when the committed output is stale
bun test scripts/readme                             # kit and page tests
```

## Concept

**Todo en su lugar.** The page is a tray: every section is a row of compartments separated by one gap (*ma*,
8 px), drawn straight on GitHub's canvas, so the page itself becomes the table. The hero opens as the plain README
this could have been, in GitHub's own typography at native size, and then every line goes to its place.

Brand rules come from `docs/design-system/brand.md` and apply here as they do in the app: Geist and Geist Mono,
sentence case, compartments never nested, indigo (`accent`) means "you can act here", and at most one vermilion
*ume* per scene. Motion is short and calm, and nothing depends on it: with motion off every scene rests in its
complete, legible state.

## Page

| Order | Scene files | What it is |
| --- | --- | --- |
| 1 | `hero` | A plain README tidies itself into the tray. |
| 2 | `nav-brand`, `nav-install`, `nav-how`, `nav-privacy`, `nav-agents`, `nav-lang` | A navigation bar made of real links sharing one line. |
| 3 | `demo.webp`, `demo-still.webp`, `key-demo` | A silent loop from the demo video and a button; both open the player at `bentocloud.app/#demo`. |
| 4 | `install`, `pick-linux`, `pick-macos`, `pick-windows`, `pick-android`, `pick-terminal` | Section header with a hint, then five platform buttons on one line. Each one opens its platform's drawer. |
| 5 | `drawer-linux`, `drawer-macos`, `drawer-windows`, `drawer-android`, `drawer-terminal` | Fronts of five native `<details name="platform">` drawers: opening one closes the others. |
| 6 | `panel-linux`, `panel-macos`, `panel-windows`, `panel-android`, `panel-terminal` | Inside each drawer, above the copyable command. |
| 7 | `how`, `privacy`, `features`, `agents`, `limits`, `contribute` | Sections. |
| 8 | `key-*` | Buttons that are real links. |
| 9 | `drawer-source`, `drawer-text` | Fronts of the "build from source" and "text edition" drawers (native Markdown inside). |

`demo.webp` and `demo-still.webp` are the only raster images and the builder does not draw them. GitHub does not play
an MP4 kept in the repository, so the loop is seconds 3.95 to 10.7 of `apps/site/src/assets/video/bento-demo.mp4`
(960 px, 15 fps, rounded transparent corners), and people who ask for reduced motion get the still. To cut them again:

```sh
magick -size 960x540 xc:black -fill white -draw "roundrectangle 0,0 959,539 18,18" /tmp/mask.png
ffmpeg -ss 3.95 -t 6.75 -i apps/site/src/assets/video/bento-demo.mp4 -loop 1 -i /tmp/mask.png -filter_complex \
  "[0:v]fps=15,scale=960:540:flags=lanczos,format=rgba[v];[1:v]format=gray[m];[v][m]alphamerge=shortest=1" \
  -an -c:v libwebp_anim -q:v 75 -compression_level 6 -loop 0 docs/assets/readme/demo.webp
ffmpeg -ss 10.2 -i apps/site/src/assets/video/bento-demo.mp4 -i /tmp/mask.png -filter_complex \
  "[0:v]scale=960:540:flags=lanczos,format=rgba[v];[1:v]format=gray[m];[v][m]alphamerge" \
  -frames:v 1 -c:v libwebp -q:v 80 docs/assets/readme/demo-still.webp
```

## Scene contract

A scene module lives in `scripts/readme/scenes/<module>.ts`, is listed in `MODULES` in `build.ts`, and exports:

```ts
export const THEMED = true;                  // false: theme-neutral controls
export const SCENES = { how: build };        // file prefix -> build(ctx: Ctx) -> Scene
```

Kit methods keep positional parameters in a fixed order; optional ones can go in a trailing object
(`s.text(x, y, "Hi", 12, { font: "mono" })`). Number formatting (`n`, `pyRound`, `pyFixed`, `pySum` from
`scripts/lib/pyformat.ts`) rounds exact ties to even, so the output stays byte-identical across rebuilds.

`build` is called once per variant: language (`en`, `es`) x theme (`light`, `dark`, or only `neutral`) x width
(desktop 838 px, mobile 324 px). Files are named `<name>-<lang>[-<theme>][-m].svg` in `docs/assets/readme/`.

- Draw in CSS pixels at native size: the desktop viewBox is 838 wide and the mobile one 324, exactly the README
  column, so sizes here are sizes on the page. Minimum text size: 12 px (11 px on mobile, 11 px for mono).
- Keep `PAD` (4 px) free above and below; compartments (`Scene.comp`) are `GAP` (8 px) apart and span the full
  width. Sections start with `Scene.heading`.
- All copy lives in a per-module `T = { en: {...}, es: {...} }`; Spanish uses *tuteo*, accents and sentence case.
- The embedded fonts carry Latin text only: arrows, check marks and the like are drawn (`Scene.arrow`,
  `Scene.check`, `Scene.icon`).
- Motion goes through `Scene.track` / `show` / `loop` / `typed` / `draw` on one looping timeline per scene. The
  drawn state is the resting state; only things that exist in passing use `still=False`.
- No scripts, links, external resources, `foreignObject` or raster images: GitHub shows scenes as `<img>`.
- Facts (commands, file names, limits) are copied from the docs and installers, never invented.

## GitHub constraints

Measured on the live repository page with the README rendered by GitHub's Markdown API.

- **Column.** 838 px at 1280 px and wider, 324 px on a 390 px phone.
- **Seamless joins.** Images in one `<p>` with `align="top"` stack with no gap. Scenes are transparent.
- **Themes.** A link whose `href` ends in `#gh-light-mode-only` / `#gh-dark-mode-only` is hidden in the other
  theme; each themed scene is two such links. `<picture>` sources only switch on width, because GitHub rewrites
  any media condition that mentions `prefers-color-scheme` and drops the width part.
- **Neutral controls.** A link inside `<summary>` would navigate instead of toggling, and an in-page anchor
  cannot carry a second fragment, so drawer fronts, navigation and keys are drawn once in dark lacquer or indigo,
  which read on both canvases.
- **Drawers.** `<details name="…">` survives sanitizing, so drawers that share a name are an exclusive
  accordion. The front is a `<picture>` at `width="94%"` with `align="middle"`, which leaves room for the native
  disclosure triangle on the same line down to a 283 px column.
- **Links that open a drawer.** A `<details>` that holds the target of a navigation opens itself (Chrome checked;
  other browsers at least scroll there). GitHub catches same-page `#links` and only scrolls, so the platform
  buttons link to the page's own absolute URL (`…/bento#user-content-macos`, or `…/blob/main/README.es.md#…`)
  and each drawer body starts with `<a id="…">`. The target sits under GitHub's sticky header, so the drawer
  front is scrolled just out of view and its first panel is what shows.
- **Several links in one line.** Images whose widths add up to 100% share a line; this is how the navigation
  bar and the key rows get separate targets.
- **Reduced motion** is handled inside each SVG with a media query, so there are no separate still files.

## Fonts and icons

Geist and Geist Mono are subset per scene at build time from `apps/site/src/assets/fonts` (OFL), with HarfBuzz's
subsetter (`harfbuzzjs`) and Google's WOFF2 encoder (`wawoff2`). The hero also carries a subset of Mona Sans
(`scripts/readme/fonts`, OFL), GitHub's typeface, only where GitHub's interface is imitated. Text is measured with
the fonts' own advance widths: Geist and Geist Mono are read with HarfBuzz at weights 400, 500 and 600, and Mona Sans
from `fonts/mona-sans-widths.json`. Icons are Lucide
(ISC), extracted to `scripts/readme/icons.json`.
