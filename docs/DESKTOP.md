# Desktop app (`kakudai-desktop`)

Date: 2026-12-03. Tags as in RESEARCH.md.

One executable that embeds the web app (`web/`, built WASM included), serves it on
`127.0.0.1` (random port) and opens it in the default browser. The page gets a random per-launch
token in its URL; with it, the worker sends loads and splits to the native pipeline instead of
WebAssembly: all CPU threads (`parallel` feature) and no 4 GB WebAssembly memory limit, so big scans
work. Without the token (the GitHub Pages site) the page uses WebAssembly as before.

Why not a webview (Tauri) or egui (as revit2print)? A webview needs system packages on Linux
(webkit2gtk) and egui would mean rebuilding the 3D view, cut editor and brush. The browser already
has all of it.

```
./build_web.sh                                      # web assets first (embedded at build time)
cargo build --release -p kakudai-desktop
./target/release/kakudai-desktop                    # opens the browser; close the console to quit
```

API (all need header `X-Kakudai-Token`): see the top of `crates/desktop/src/main.rs`.

Tested (headless Chrome against the running app): Spot split natively in 3.4 s (threaded WASM
5.3 s, single thread 11 s), live log streamed (polled every 300 ms), ZIP download 3.0 MB, API call
without the token refused (403). Release workflow (`.github/workflows/release.yml`) builds the CLI
and the desktop app for Linux and Windows on a `v*` tag.

Windows: cross-compiled from Fedora (`cargo build --release --target x86_64-pc-windows-gnu -p kakudai-desktop -p kakudai`, mingw): builds, not run on Windows yet. The console window stays on purpose (address shown, closing it quits).

Not done: a real installer, an app icon, saving outputs straight to a folder (the browser download
is used).
