# Contributing to clipo

Thanks for wanting to help. clipo is a small native Windows tool, so the best
contributions are focused, tested and kind to the size and speed of the app.

## Ground rules

- Keep it native and small. No Electron, no web view, no background service,
  no extra runtime. The app is a single Win32 process in Rust.
- Keep it fast and quiet. The overlay must open instantly, the idle process
  should stay around 12 MB of RAM and near 0% CPU, and the release exe should
  stay around 1–2 MB.
- Local by default. The app sends nothing unless the user enables uploads or clicks Upload; uploaded screenshots go directly to the selected public host. No clipo account, server or telemetry.
- Support Windows 10 version 1803 and later and Windows 11. Windows Graphics
  Capture monitor capture needs Windows 10 version 1903 or later; older builds
  use the capture fallbacks.
- Be respectful in issues, reviews and discussions.

## Development setup

You need:

- Rust stable with edition 2024 support and the MSVC toolchain
- Windows SDK (`rc.exe`, used to embed the app icon)
- PowerShell, and `uv` for the optional asset generator scripts

```powershell
cargo build --release --locked      # app -> target\release\clipo.exe
cargo test --release --locked   # unit tests
powershell -File scripts\build-installer.ps1   # dist\clipo-setup-<version>.exe
```

The release build has no console; runtime diagnostics go to
`%TEMP%\clipo-trace.log`. Each launch opens a session header with app version,
OS build, CPU, memory, GPU adapters, displays/DPI and remote/elevated flags,
followed by timestamped event lines.

Dev helpers in `scripts\` launch the build, drive real UI and save screenshots
into `%TEMP%\clipo-dev`:

```powershell
powershell -File scripts\dev.ps1 -Action panel
powershell -File scripts\dev.ps1 -Action settings
powershell -File scripts\dev.ps1 -Action fullscreen
powershell -File scripts\dev.ps1 -Action capture
powershell -File scripts\dev-overlay.ps1
```

There is no dev helper for the `F9` recording bar yet; drive it with the global
`F9`/`Enter`/`Esc` keys or messages to the `clipo.recordbar` / `clipo.recorddim`
windows.

## How the app is put together

- One process, one UI thread, one message loop (`src\controller.rs`). The
  overlay, panel, recording bar/veil and toast are windows on that thread. The
  installer is a separate small exe.
- Cross-window actions are posted as `Command` values (`src\app.rs`, custom
  message `WM_CLIPO`).
- Settings and history are plain JSON in `%APPDATA%\clipo`; screenshots go to
  `Pictures\clipo` and recordings to `Videos\clipo`.
- Capture uses Windows Graphics Capture + Direct3D 11 (`src\capture.rs`);
  frames are stitched for multi-monitor screenshots. Recording opens the WGC
  item/session on the UI thread (STA with a message loop) and hands the
  free-threaded frame pool to the worker. If WGC cannot start (older Windows
  10, VMs, some remote sessions), recording tries DXGI Desktop Duplication for
  the GPU path and screenshots try it when the cursor is off, then a GDI
  screen blit is used for screenshots and CPU recording frames. Desktop
  Duplication has no pointer, so the DDA stream composites the cursor from
  the DXGI pointer shape when the cursor is requested.
- Screen recording (`src\record.rs`, `src\audio.rs`) records the full monitor
  under the cursor to an H.264 + AAC MP4. `F9` opens a live dim veil and a bar
  with microphone/system audio devices, output resolution and frame rate;
  Start/Enter records immediately, Esc cancels, F9 stops. The bar and veil are
  excluded with `WDA_EXCLUDEFROMCAPTURE`. Frames stay on the GPU through a ring
  and Media Foundation hardware encoder (with CPU and software fallbacks);
  WASAPI mic/system audio is event-driven and mixed into stereo AAC.
- The overlay and quick editor are raw GDI (`src\overlay\`) on an offscreen
  back buffer. Strokes are anti-aliased per pixel, and the editor keeps one
  desktop copy so moving/resizing stays cheap.
- The panel and recording bar are Direct2D on per-pixel alpha layered windows,
  with text through DirectWrite and the bundled Outfit font (`src\panel\`,
  `src\fonts.rs`). The language menu uses a tiny Twemoji Mozilla color subset
  for the US and Turkish flag emoji.
- Toasts draw with the panel's renderer (`src\toast.rs`).
- Screenshot uploads live in `src\upload.rs`: WinHTTP multipart calls run on worker threads and return through `Command::UploadDone`. Catbox and 0x0.st are keyless APIs, ImgBB uses its anonymous web form, and Imgur uses an optional Client-ID. Only images are uploaded.
- The installer crate (`installer\`) is one binary that installs and copies
  itself as the uninstaller. It embeds `target\release\clipo.exe` at build time.

When changing UI, follow the existing interaction rules:

- Controls that close the screenshot overlay or accept the crop act on mouse
  release over the control, never on press, so the release never lands on the
  window behind.
- The recording ready bar takes foreground focus so games and other apps do not
  receive mouse or raw input behind the dim layer; Start and Cancel restore the
  previous window. Keep the bar and dim excluded from capture and remove the
  dim before recording starts.
- Hotkey rows record F10 and Alt+key combinations too (Windows sends them as
  `WM_SYSKEYDOWN`). Assigning a combination already used by another action
  swaps the two bindings; each bound row has a clear button to unassign it, and
  duplicate saved bindings drop the later one on load.
- Settings switches toggle on click only; sliders are press-and-drag.
- In-progress animation timers stop when everything settles.

## Code style

- Run `cargo fmt` and `cargo test --release --locked`. Build both the app and
  the installer with zero compiler warnings.
- Prefer small functions and the existing module boundaries; comment the
  non-obvious Win32 or animation decisions, not the obvious lines.
- Keep user-facing strings in `locales\en.json` and `locales\tr.json` and load
  them through `i18n::t`. Every key should exist in both files; English is the
  fallback for other languages.
- Use Conventional Commits for commit messages (`feat(scope): ...`,
  `fix(scope): ...`, `docs: ...`, `chore: ...`). One logical change per commit,
  no generated or ignored files, no tool attribution lines.
- Do not commit `target\`, `dist\`, downloaded full font files or scratch
  screenshots.

## Translating

The UI language list is built into `src\i18n.rs`. To add a language, add an
entry there and a matching `locales\<code>.json` with the same keys (copy
`en.json` as a base). Missing keys automatically fall back to English. Please
keep placeholders like `{hotkey}`, `{version}` and `{n}` exactly as they are.

## Icons and assets

- Lucide icons are a subset embedded as a font. To add one, put its Lucide name
  in `ICONS` in `scripts\gen_icons.py`, then run:

  ```powershell
  uv run --with "fonttools==4.47.2" python scripts\gen_icons.py
  ```

  Newer fonttools versions can fail on the Lucide table. The generated
  `src\icons.rs` and `assets\fonts\lucide-subset.ttf` are committed.
- The Outfit font subsets in `assets\fonts\` are generated by
  `scripts\gen_font.py`.
- The US/Turkish flag emoji subset in `assets\fonts\twemoji-flags.ttf` is
  generated by `scripts\gen_flags.py` from Twemoji Mozilla.
- App and installer icons come from `scripts\gen_icon.py` and
  `scripts\gen_setup_icons.py` (Pillow via `uv run --with pillow`).
- The recording scaler shader source is `assets\shaders\scale.hlsl` and the
  Desktop Duplication cursor compositor is
  `assets\shaders\cursor_ps.hlsl`. If you edit them, rebuild the committed
  `.cso` files with the Windows SDK `fxc.exe` (for example
  `fxc /nologo /T vs_5_0 /E VSMain /Fo assets\shaders\scale_vs.cso assets\shaders\scale.hlsl`).
  `cursor_ps.hlsl` reuses `scale_vs.cso`.

All bundled third-party assets are credited with their license in the README.
Add a row there for any new asset.

## Reporting issues

Open an issue with:

- Windows version (for example Windows 11 24H2 or Windows 10 2004)
- display scaling and monitor setup if relevant
- what you did, what you expected, and what happened
- a screenshot or recording that shows the problem, if possible

For bugs in the screenshot, screen recording or editor flow,
`%TEMP%\clipo-trace.log` often has the last steps clipo took.

For security problems, do not open a public issue. Use
[private vulnerability reporting](https://github.com/alper-dev/clipo/security/advisories/new);
see [SECURITY.md](SECURITY.md).

## Pull requests

1. Open an issue or comment first for larger changes, so the approach can be
   agreed before you write a lot of code.
2. Fork, create a focused branch, and keep commits scoped.
3. Add or update tests where logic allows (`cargo test --release --locked`), and check the change in the real release build for UI or recording work.
4. Add a line in `CHANGELOG.md` for behavior changes (under `[Unreleased]` or the next version heading).
5. Update the README files (`README.md` and `README.tr.md`), preview images or translations if the change affects them.
6. Open the pull request with a short summary and how you verified it.

By contributing, you agree that your contribution is licensed under the MIT
License, the same as the rest of the project.
