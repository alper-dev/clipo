<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo.png">
    <img src="assets/logo-black.png" alt="clipo" width="230">
  </picture>
</h1>

<p align="center">
  <b>English</b> · <a href="README.tr.md">Türkçe</a>
</p>

<p align="center">
  <b>Fast, tiny screenshots and screen recording for Windows 10 and 11.</b><br>
  <sub>Native Rust. No Electron, no web view, no runtime. About 1.5&nbsp;MB.</sub>
</p>

<p align="center">
  <a href="https://github.com/alper-dev/clipo/releases"><img src="https://img.shields.io/badge/version-0.6.0-black?style=flat-square" alt="Version 0.6.0"></a>
  <a href="https://github.com/alper-dev/clipo"><img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4?style=flat-square" alt="Windows 10 and 11"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green?style=flat-square" alt="MIT license"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square" alt="Built with Rust"></a>
</p>

<p align="center">
  <a href="https://github.com/alper-dev/clipo/releases/latest/download/clipo-setup-0.6.0.exe"><img src="https://img.shields.io/badge/Download%20for%20Windows-v0.6.0-111111?style=for-the-badge" alt="Download for Windows"></a>
</p>

<p align="center">
  <img src="docs/screenshots/editor.jpg" alt="clipo quick editor" width="860">
  <br>
  <sub>Backdrop image: <a href="https://pinterest.com/pin/1127940669218508601/">Pinterest pin 1127940669218508601</a> (screenshot backdrop only).</sub>
</p>

## Features

- **Screenshots with `F10`.** Freeze the screen, drag an area, click a window, or right-click for full screen.
- **Screen recording with `F9`.** Pick audio, resolution, and 30/60 fps; record to H.264 + AAC MP4.
- **Quick editor.** Pen, arrow, rectangle, text, blur; move and resize the crop.
- **Saves locally.** Clipboard or PNG/JPEG, recent captures with thumbnails, size totals, optional auto-delete.
- **Share screenshots.** Upload to Catbox, 0x0.st, ImgBB or Imgur and copy the link. Auto upload is off by default.
- **Manual upload.** Use the upload button in the quick editor (also saves a file if Save to file is on) or right-click a recent screenshot.
- **Tiny and quiet.** Direct2D panel, ~12 MB idle, 0% CPU. English (US) and Turkish with flag emoji.
- **Simple setup.** Small per-user installer, no admin, silent GitHub updates.

<p align="center">
  <img src="docs/screenshots/panel.png" alt="clipo panel" width="215">
  &nbsp;&nbsp;
  <img src="docs/screenshots/settings.png" alt="clipo settings" width="215">
</p>

<p align="center">
  <b>Quick keys</b><br>
  <code>F10</code> screenshot &nbsp;·&nbsp; <code>Ctrl+F10</code> full screen &nbsp;·&nbsp; <code>F9</code> record &nbsp;·&nbsp; <code>Enter</code> start / save &nbsp;·&nbsp; <code>Esc</code> cancel &nbsp;·&nbsp; <code>1</code>–<code>5</code> editor tools
</p>

<details>
<summary><b>Hotkeys and defaults</b></summary>

**Requirements:** Windows 10 version 1803 or later (tested on Windows 10 2004) and Windows 11. Windows Graphics Capture monitor capture needs version 1903 or later; older builds use the capture fallbacks.

**Hotkeys**

| Action | Default | Where |
|---|---|---|
| Area screenshot | `F10` | Global |
| Full screen, straight away | `Ctrl+F10` | Global |
| Open panel | not set | Global; tray left-click also opens it |
| Open recording bar / cancel or stop | `F9` | Global; pressing again cancels before Start or stops a recording |
| Start recording | `Enter` | Recording bar (or click Start) |
| Cancel / close recording popup | `Esc` | Recording bar |
| Capture whole monitor | Right-click | Area selector |
| Capture window under cursor | Click | Area selector |
| Cancel screenshot | `Esc` | Area selector |
| Switch tool (pen, arrow, rectangle, text, blur) | `1`–`5` | Quick editor |
| Save the crop | `Enter` or ✓ | Quick editor |
| Remove newest shape | Right-click | Quick editor |
| Move the crop | `Space` + drag | Quick editor |
| Resize the crop | Drag the 8 handles | Quick editor |

Global hotkeys can be changed or cleared in **Settings → Hotkeys**; assigning a key already in use swaps the two actions.

**Defaults**

| Thing | Default |
|---|---|
| Screenshot folder | `%USERPROFILE%\Pictures\clipo` |
| Recordings folder | `%USERPROFILE%\Videos\clipo` |
| File name | `clipo_YYYY-MM-DD_HH-MM-SS.png` (recordings: `.mp4`) |
| Image format | PNG (JPEG quality 92%) |
| Recording output | Native resolution, 30 fps, H.264 + AAC MP4 |
| Recording quality | Medium (Low and High also available) |
| Recording audio | System audio on, microphone off |
| Blur style | Gaussian (also pixelate; blur strength 50%) |
| Shutter sound volume | 25% |
| Auto-delete | on (7 days) |
| History limit | 100 |
| Auto upload | off (Catbox selected) |
| Upload site | Catbox (0x0.st, ImgBB, Imgur also available) |
| Settings | `%APPDATA%\clipo\settings.json` |
| History | `%APPDATA%\clipo\history.json` |

**Other settings**

- Language (English US / Turkish) with flags; accent color and background color (presets or `#RRGGBB`)
- Start with Windows, mouse cursor in screenshots (recordings always include it)
- Disable Windows Snipping Tool while clipo runs
- Copy to clipboard, save to file, screenshots folder (read-only), filename presets
- Recording quality (Low / Medium / High) in Settings → Video
- Auto upload screenshots (off by default), upload site (Catbox, 0x0.st, ImgBB, Imgur), optional Imgur Client-ID
- Notifications, sound volume, history limit, auto-delete
- Folder shortcuts on Home and Open buttons in Settings; recording devices, resolution and frame rate are picked in the `F9` bar and remembered
- Update check and last-check status; reset with confirmation

</details>

<details>
<summary><b>Download, build and installer</b></summary>

Download `clipo-setup-0.6.0.exe` from [Releases](https://github.com/alper-dev/clipo/releases). It installs per user to `%LOCALAPPDATA%\Programs\clipo`, creates a Start Menu shortcut and an Apps & Features entry. Start with Windows and launch-after-install are on by default. Running setup on an existing install offers Update or Repair and keeps your settings. No admin prompt.

<p align="center">
  <img src="docs/screenshots/installer.png" alt="clipo installer" width="330">
</p>

Build from source (Rust edition 2024, MSVC build tools, Windows SDK with `rc.exe`, PowerShell):

```powershell
cargo build --release --locked                 # target\release\clipo.exe
cargo test --release --locked
powershell -File scripts\build-installer.ps1   # dist\clipo-setup-<version>.exe
```

The installer copies itself as `uninstall.exe`. It removes the app, shortcut, autostart entry and registry entry. Two optional checkboxes (off by default) also delete settings/history and screenshots/recordings saved by clipo. Unrelated files are never touched.

Dev helpers in `scripts\` launch the release build and capture UI screenshots into `%TEMP%\clipo-dev`: `dev.ps1 -Action panel|settings|fullscreen|capture` and `dev-overlay.ps1`. Generators for the Outfit and Twemoji fonts, Lucide icons, and app/installer icons live there too; see their header comments.

</details>

<details>
<summary><b>Technical notes and credits</b></summary>

- **Capture:** Windows Graphics Capture + Direct3D 11 (Windows 10 version 1903 or later), stitched into one desktop frame for multi-monitor crops. If Windows Graphics Capture cannot start, DXGI Desktop Duplication is tried next (screenshots when the cursor is not requested), then a GDI screen blit.
- **Recording:** full monitor under the cursor to H.264 + AAC MP4. The live dim veil and top bar on `F9` are excluded from the capture; the system capture border is turned off on Windows 11 builds that support borderless capture. Frames stay on the GPU through Media Foundation, with hardware CPU-frame and software fallbacks. Recordings always include the mouse cursor. If Windows Graphics Capture cannot start, recording falls back to DXGI Desktop Duplication with the cursor drawn from its pointer data, then GDI frames with the same CPU encoding fallbacks. WASAPI microphone and system loopback mix into one 48 kHz stereo AAC track.
- **Quick editor:** Win32 + GDI on an offscreen back buffer, with anti-aliased per-pixel strokes.
- **Panel and recording bar:** Direct2D on a per-pixel alpha layered window; DirectWrite text with bundled Outfit and a small Twemoji flag subset for the language menu.
- **Upload:** WinHTTP multipart uploads run on worker threads and copy the direct link to the clipboard. Catbox and 0x0.st use keyless APIs; ImgBB uses its anonymous web form; Imgur needs a Client-ID from Settings. Uploads are public, and 0x0.st links expire by file size. Images only for now.
- **Installer and updates:** a separate small Rust exe that installs per user and copies itself as the uninstaller. WinHTTP checks GitHub Releases at startup and every 6 hours; installed copies also refresh the uninstaller and Apps & Features version.
- **Diagnostics:** the release build writes a timestamped trace to `%TEMP%\clipo-trace.log`, starting with the app version, OS, CPU, memory, GPU, and display details.

Embedded third-party assets:

| Asset | Source | License |
|---|---|---|
| Outfit typeface | google/fonts | SIL Open Font License 1.1 |
| Lucide icons | lucide.dev | ISC |
| Twemoji Mozilla flag glyphs (US/TR subset) | mozilla/twemoji-colr, Twemoji | CC BY 4.0 (art), Apache-2.0 (font code) |
| Shutter sound (camera-shutter-1-shot) | Woven SFX, assets.sfx.woven.video | CC0 1.0 |

clipo is MIT licensed. See [LICENSE](LICENSE). `assets/icon.png` is clipo's own icon; the `.ico` files are generated from it or the installer artwork by scripts in `scripts\`.

</details>

<p align="center">
  <a href="https://discord.gg/vvUypX7QF7">Discord</a> · <a href="CONTRIBUTING.md">Contributing</a> · <a href="SECURITY.md">Security</a> · <a href="CHANGELOG.md">Changelog</a> · <a href="LICENSE">MIT License</a>
</p>
