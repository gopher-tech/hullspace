# Hullspace brand

- `hullspace.svg`: app icon, H with storage blocks (the dashed one is space freed). Use at 64 px and up.
- `hullspace-small.svg`: same with a faint solid block, for 32 px and below where dashes don't render
  (favicon, sidebar, the 16/32 px slots in the macOS icon).
- `tray-template.svg`: monochrome menu-bar icon (macOS tints it).
- `og.html`: source of `site/img/og.png` (1200×630 social preview).
- Colors: blue `#5b97f8 → #2f6be0` tile, accent `#4f8ff7`, ink `#0b0c0f`. Type: system font, semibold.

Regenerate app icons: `cd app && pnpm tauri icon ../brand/hullspace-1024.png`, then rebuild `icon.icns` with
`iconutil` using `hullspace-small-1024.png` for the 16 and 32 px slots.
