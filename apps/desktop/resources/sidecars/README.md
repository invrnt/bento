# Native sidecars

`npm run build:sidecar` builds the Rust engine's `bento-sidecar` binary for this platform/architecture
(`scripts/build-engine.sh --sidecar-only`) into `<platform>-<arch>/bento-sidecar/`, with the native libraries it links
next to it. Generated binaries are ignored and the `bento-sidecar` directory is copied outside `app.asar` as a
read-only Electron `extraResource`.
