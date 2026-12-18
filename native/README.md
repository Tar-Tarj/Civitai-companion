# Building Civitai Companion 2.0.0

Use Windows x64 with the stable Rust MSVC toolchain, MSVC C++ Build Tools and the Windows SDK. The two installer formats also need Node.js and npm. Run the following commands from the repository root.

## Standalone executable

```powershell
cd native
cargo build --release --locked --manifest-path src-tauri/Cargo.toml
.\src-tauri\target\release\civitai-companion-native.exe --demo
```

The executable runs without WebView2. Keep the repository layout intact. The Rust entry point and Slint UI are in `native/src-tauri/src`. Shared backend modules, sounds and icons are in the root `src-tauri` and `src/assets` directories.

## Windows installers

From the `native` directory, run `npm ci` and then `npm run desktop:build`. The locked Tauri CLI bundles the Rust executable into NSIS and MSI packages in `src-tauri/target/release/bundle`. The MSI uses version 2.0.0.8 to follow the seven development builds.

## Launch options

| Option | Behavior |
| --- | --- |
| No arguments | Open the live app. |
| `--demo` | Show 300 simulated notifications offline. |
| `--local` | Read a compatible local 1.x snapshot without remote thumbnails. |
| `--measure` | Use live data with normal local cache updates. Disable account changes, preference edits, external links and release checks. |
| `--minimized` | Start in the tray. |

Use one data mode per launch. Demo and read-only modes keep list zoom changes in memory only.
