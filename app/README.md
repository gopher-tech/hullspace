# Hullspace desktop app

Tauri 2 + React + TypeScript. The Rust side (`src-tauri/`) is a thin layer over `hullspace-core`: every
change to the disk goes through the core's consent gate (propose, review, typed confirmation, execute).

```sh
pnpm install
pnpm tauri dev     # the real app against your disk (scans are read-only)
pnpm dev           # browser-only preview with sample data (src/lib/mock.ts)
pnpm build         # web UI → dist/, needed before any cargo build of the workspace
```

See the main [README](../README.md) for the safety model and [RELEASING.md](../RELEASING.md) for signed builds.
