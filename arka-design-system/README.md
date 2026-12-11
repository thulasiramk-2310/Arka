# Arka Design System v1.1

Version 1.1 (2026-12-07): matches the shipped theme.

This is the spec for how ArkaOS looks. Where it and the code differ, the code is what
ships. The GTK app tokens are in `arka-shell/arka-shell-common/src/theme.rs`, the Plasma
colours in `ArkaOS.colors` and `ArkaOSLight.colors`.

---

## 1. Colors

ArkaOS has a Light and a Dark look. The user picks one at first login or in Settings.
The table is the GTK palettes (`PALETTE_LIGHT` and `PALETTE_DARK` in `theme.rs`).

| Token | Light | Dark | Use |
|---|---|---|---|
| `bg.base` | `#ffffff` | `#17191d` | App background |
| `bg.raised` | `#f6f7f9` | `#1b1d22` | Raised surfaces |
| `bg.overlay` | `#f2f4f7` | `#202329` | Popovers, inputs, cards |
| `bg.sunken` | `#eceff3` | `#121418` | Scrollbar tracks, sidebars |
| `border.sub` | `#eceff3` | `#22252b` | Row separators |
| `border.ui` | `#e3e6ea` | `#2a2d34` | Card and input borders |
| `border.emph` | `#c9d0d9` | `#3b3e45` | Hover borders, scrollbar thumbs |
| `text.hi` | `#111111` | `#f1f1f1` | Primary text |
| `text.lo` | `#5c5c5c` | `#a6a6a6` | Secondary text |
| `text.muted` | `#737373` | `#8c8c8c` | Placeholders, disabled |
| `accent` | `#0e8a5f` | `#4db491` | Brand green: focus, toggles on, status dots |
| `accent.dim` | `#0b6e4b` | `#0e8f5d` | Pressed accent |
| `secondary` / `info` | `#0f6cbd` | `#60a5fa` | Information, links |
| `danger` | `#b42318` | `#ff8074` | Errors, destructive actions |
| `warn` | `#b45309` | `#fbbf5c` | Attention |

The Light accent is darker than the brand green so text in it stays readable on white.

Plasma (`ArkaOS.colors`, `ArkaOSLight.colors`): the view background is `#1b1d22` in Dark and
`#ffffff` in Light, the window background `#17191d` and `#f6f7f9`, and the focus colour is
`77,180,145` (`#4db491`) in both. A blue accent variant exists (`ArkaOSBlue.colors`,
`ArkaOSLightBlue.colors`, focus `79,134,255`). New accounts start with the green accent
(`AccentColor=77,180,145` in the Containerfile).

**Rules:** the accent is for small marks, not large fills. The primary button in the GTK
apps is ink-coloured (`text.hi` background, `bg.base` text), not green. Status dots use
`accent` for in place, `warn` for attention and `text.muted` for off.

## 2. Typography

- **Desktop and Plasma apps:** Inter, 10 pt (`font=` in the kdeglobals the Containerfile
  writes). Small text 8 pt, window titles bold.
- **GTK app text scale** (`theme.rs`): body 13px, secondary 12px, meta 10px/600, row title
  15px/600, heading 20px/600.
- **Page titles in the GTK apps:** Noto Serif, 30px, weight 500 (`.arka-title`).
- **Code and technical values:** JetBrains Mono (`fixed=` in kdeglobals, `.mono` in `theme.rs`).

## 3. Spacing & Grid

4px grid (`theme.rs` header comment). Larger gaps are multiples of 4.

## 4. Corner Radius

| Radius | Use in `theme.rs` |
|---|---|
| 4 | Badges, scrollbars |
| 10 | Cards |
| 999 | Pills, toggles, dots, primary buttons |

The comment at the top of `theme.rs` also lists 6 and 14. The CSS in `TOKENS` does not use them.

## 5. Shadows

The shared GTK CSS sets no shadows. Boxed lists and buttons have `box-shadow: none`.
Flat surfaces get borders.

## 6. Animation

Durations and easing are set in each app, not in the shared tokens. The rule: nothing moves
without a reason.

KWin effects in the default account (`/etc/skel/.config/kwinrc`): wobbly windows off,
magic lamp off, scale on open and close on. Users can change this in Plasma Desktop Effects.

## 7. Iconography

The Arka icon theme is in `arka-icons/` (`index.theme`: app icons, one family with a
distinct colour per app, plus a few action icons). It inherits breeze-dark for every icon it
does not draw. Never mix styles in one row.

## 8. Cursor

`ArkaCursor`: white pointer (`#f5f7fa`) with a green outline (`#4db491`). Other shapes
inherit from breeze_cursors.

## 9. Sound

`Arka` freedesktop sound theme, generated at build with sox. Each sound is 0.35 s or shorter.
Events: login, new message, error, camera shutter, device added and removed, battery low,
volume change.


## 10. Wallpaper

Rendered at build by `wallpapers/make-default.sh`, 3840×2160, one per look: Light and Dark,
each in green and blue. A quiet, nearly flat field with the Arka triangle drawn as three
hairlines, cropped off the right edge. Only the inner line is in the brand colour. No text.
A dynamic wallpaper (Peaks: Morning, Day, Evening, Night) is installed as well.

## 11. Logo Usage

- The Arka mark is the same on the boot splash, the login screen and the desktop.
- Never stretch it.

## 12. Components

- **Toggles:** 32×18 pill, accent when on.
- **Cards:** `bg.overlay`, `border.ui`, radius 10.
- **Badges:** 10px/600, tinted `alpha(accent, 0.10)` with accent text, radius 4.
- **Lists:** flat rows split by hairlines (`border.sub`), no card around each row.
- **Top bar:** 36px (`arka-layout.js`).
- **Dock:** Crystal Dock, a separate window started at login (`crystal-dock/`).

## 13. Boot & Login

- **Plymouth** (`plymouth-theme-arkaos/arkaos.script`): a "prism of light" sweeps across and
  lights ARKA letter by letter (3.6 s), then the glow breathes. A normal boot shows no
  progress bar. A system update shows a real one.
- **SDDM** (`sddm-theme-arkaos/Main.qml`): two stages. The lock stage shows the wallpaper and
  a large clock. After a key or click the wallpaper blurs, the clock moves up, and the account
  picture, name and password field appear. Controls show a 2 px accent focus ring. The accent
  follows the desktop accent (`theme.conf`, `accent=auto`).

## Implementation map

| Layer | File |
|---|---|
| GTK shell tokens | `arka-shell/arka-shell-common/src/theme.rs` |
| Plasma/Qt scheme | `ArkaOS.colors`, `ArkaOSLight.colors` + `/etc/skel/.config/kdeglobals` |
| Icons | `arka-icons/` → `/usr/share/icons/Arka` |
| Cursor | built in Containerfile → `/usr/share/icons/ArkaCursor` |
| Sounds | built in Containerfile → `/usr/share/sounds/Arka` |
| Boot splash | `plymouth-theme-arkaos/` |
| Login | `sddm-theme-arkaos/` |
| Wallpaper | `wallpapers/make-default.sh`, run in the Containerfile |

A change to a token happens here first, then in the layers above.
