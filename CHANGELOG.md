# Changelog

All notable changes to clipo are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project follows [Semantic Versioning](https://semver.org).

## [Unreleased]

### Added

- **Screenshot upload.** Settings → Upload picks Catbox, 0x0.st, ImgBB or Imgur. Auto upload is off by default; when on, every screenshot is uploaded and its public link is copied. The quick editor has an upload button and recent screenshots have Upload in the right-click menu; uploaded entries keep their link and switch to Copy link. Imgur uploads need an optional Client-ID. Images only for now.
- **Recent menu icons.** Right-click menu entries for recent captures now have icons sized to match the text.
- **Quick editor cancel button.** The toolbar has a cancel X button that closes the overlay like Esc, with hover labels for the confirm and cancel buttons.

### Changed


- **Installer update mode.** Setup detects an existing clipo installation and
  offers Update or Repair, updates it in place, keeps settings and history, and
  keeps the saved Start with Windows choice.
- **Toast contrast.** Notifications are a little more opaque so text stays
  readable over bright windows while keeping the translucent look.
- **Rust and dependency refresh.** Updated the Rust toolchain to 1.101.0 and
  refreshed locked dependencies (including `serde_json` 1.0.158, `flate2`
  1.2.0, and `cc` 1.16.0).
- **Quick editor toolbar.** Added a black color swatch, enlarged the arrow tool
  icon, and made the confirm tick's hover label say Save, Copy, Save & Copy, or
  Done based on settings.
- **Quick editor upload.** The upload button now saves a local copy when Save
  to file is on. It skips the image clipboard copy so the uploaded link can be
  copied instead.

### Fixed

- **Recent list after deleting files.** Removing screenshots or recordings
  outside clipo drops their Recent entries when the panel next opens, even
  when auto retention is off.
- **Quick editor hover labels.** Tool labels now disappear when the pointer
  leaves the toolbar, and ampersands render literally in overlay text.
- **Smoother panel hover animations.** Recent menu and select menu highlights
  now ease smoothly with matching text color transitions, and reopening a
  recent menu starts with a clean hover state.

## [0.6.0] - 2026-12-28

### Added

- **Recording quality setting.** Settings → Video offers Low, Medium and High
  recording quality. Medium is the new default and makes smaller MP4 files.

### Changed

- **Smaller screen recordings.** The default H.264 bitrate target is about half
  of the previous one (4 Mbps for 1080p30 and 8 Mbps for 1080p60 instead of 8
  and 16 Mbps). High uses the previous bitrate formula.
- **Recordings always include the mouse cursor.** The "Include cursor in
  screenshots" setting now only affects screenshots.
- **New default colors.** The default background is the plum preset
  (`#25182A`) and the default accent is the red preset (`#E0564E`).

### Fixed

- **More reliable screen capture startup.** Recording opens its Windows
  Graphics Capture item and session on the UI thread, checks
  `GraphicsCaptureSession.IsSupported()` and logs it. Windows Graphics Capture
  monitor capture needs Windows 10 version 1903 or later; older builds use the
  capture fallbacks. The installer starts clipo at normal user level even when
  setup was run as administrator.
- **Cursor in the Desktop Duplication fallback.** When Windows Graphics
  Capture is refused, recording uses DXGI Desktop Duplication again and draws
  the mouse cursor from the DXGI pointer shape at the output-relative pointer
  position, keeping the GPU recording path instead of dropping to GDI frames.

## [0.5.4] - 2026-12-23

### Fixed

- **Desktop Duplication fallback.** When Windows Graphics Capture cannot
  create its monitor item (for example on some Windows 10 22H2 systems),
  recording now tries DXGI Desktop Duplication for the zero-copy GPU path
  before using CPU GDI frames. A one-time GDI blit seeds the first GPU frame
  when the desktop is static, then changes arrive from Desktop Duplication.
  Screenshots also try Desktop Duplication before GDI when the cursor is not
  requested. Recordings that include the mouse cursor stay on the GDI
  fallback because duplicated desktop images have no pointer.

## [0.5.3] - 2026-12-23

### Changed

- **Clearer trace log.** `%TEMP%\clipo-trace.log` starts each launch with a tidy
  header showing the app version, OS edition/build/architecture, CPU model and
  logical count, total memory, GPU adapters, displays with DPI/work area, and
  remote/elevated session flags. Log lines carry timestamps, worker writes are
  serialized, and noisy tray/command duplicates are gone. The log rotates to
  `clipo-trace.prev.log` when it grows past ~900 KB. Windows Graphics Capture
  failures now log the exact failing step (device setup, `CreateForMonitor`,
  item size, frame pool, capture session, `StartCapture`, first frame, or
  staging copy) before the fallback message.

### Fixed

- **Capture fallback.** When Windows Graphics Capture cannot start (for example
  on older Windows 10 builds, virtual machines or some remote sessions),
  full-screen/area screenshots and recordings fall back to a GDI screen blit
  instead of failing with the capture error toast. Recording bar/veil
  exclusion also retries without the layered style when Windows rejects it
  with `ERROR_NOT_ENOUGH_MEMORY`.

## [0.5.2] - 2026-12-22

### Fixed

- **Key bindings.** F10 and Alt+key combinations now register while recording
  a binding, duplicate combinations are prevented (reassigning a used key
  swaps the two actions), and each bound row has a clear button so an action
  can be left without a hotkey. Older settings with duplicate bindings drop
  the later duplicate on load.

## [0.5.1] - 2026-12-22

### Changed

- **Recording border and floating bars.** The Windows Graphics Capture
  colored border around the monitor is turned off on Windows 11 builds that
  support borderless capture. The F9 ready bar, its select popups, the
  recording timer pill, the screenshot hint bar, and the quick editor
  toolbar now share the warm graphite palette and follow the chosen accent
  and background colors.
- **Compact recording pill.** After recording starts, the bar is now a small
  timer pill with a red dot, a round square-icon Stop button, and the F9
  hint instead of a wide labeled Stop button.

## [0.5.0] - 2026-12-22

### Added

- **Real emoji flags.** The language menu uses Twemoji color flags for
  American English and Turkish, rendered as emoji rather than hand-drawn
  shapes. The selected language also shows its flag inline in the closed
  Language selector.

### Changed

- **Theme setting removed.** The app keeps its warm graphite palette; accent
  color, background color, and language are still configurable in Settings.
  An old saved `theme` value is ignored, and the Settings Theme row and
  light palette are gone.
- **Rust and dependency refresh.** Updated the Rust toolchain to 1.100.1
  and refreshed locked dependencies (including `libc` 0.2.192).
- **Docs refresh.** Redesigned the README with new preview images, the
  emoji wordmark header, a Turkish translation (`README.tr.md`), and a
  Discord link.

### Fixed

- **Language menu flags.** The language select menu now shows real US and
  Turkish flag emoji, and the English copy uses American spelling.

## [0.4.0] - 2026-12-21

### Added

- **Recent capture context menu.** Right-click a recent capture for Open,
  Copy and Delete. Copy puts the image and its saved file on the clipboard
  (recordings copy as a file); Delete removes the file and the history entry.
- **Bar slider.** Sliders draw only slanted round bars, with no track, pill
  or border behind them, using the current text colour for filled bars and a
  muted tone for the rest.
- **Folder shortcuts.** The Home Recent header links straight to the
  screenshots and recordings folders, each with a folder icon. Settings shows
  both folders with an Open button, and the screenshots folder row no longer
  has a folder picker.
- **Accent color.** Settings → General has an Accent color row with eight
  preset swatches and an inline hex field (`#RRGGBB`). The chosen color drives
  switches, selected controls, primary buttons, other accent highlights, and
  the F9 pre-record/recording bar (Start/Stop buttons, switches and selection
  marks).
- **Background color.** Settings → General also has a Background color row
  with eight presets and a hex field. The chosen top color fades to black
  toward the bottom, keeping the panel's gradient look.
- **Disable Windows Snipping Tool.** Settings → Capture has a toggle that
  installs a low-level keyboard hook swallowing Print Screen while enabled,
  so Windows does nothing when the key is pressed. Switching it takes effect
  immediately with no registry change and no Explorer or taskbar restart.
  Turning it off removes the hook and restores native Windows behaviour.
  While recording a key binding, Print Screen is passed to the panel so it
  can be assigned; pressing it afterward runs that binding instead of doing
  nothing.
- **Select menu polish.** Language options now show UK and Turkish flags, and
  clicking outside an open select menu closes it.
- **New record icon.** The panel's Record screen row uses Lucide's
  `tv-minimal-play` icon.
- **Settings button icons.** Reset to defaults, Check for updates, Star on
  GitHub and Reset settings now have leading 16 DIP Lucide icons, lifted to
  center with the text caps.

### Changed

- **New defaults.** Fresh settings start with Windows on, a history limit of
  100, mouse cursor capture off, Gaussian blur and auto-delete on at 7 days.
  Reset settings restores these defaults too.
- **Frosted blur removed.** Blur styles are now Pixelate and Gaussian only;
  an old saved "frosted" value loads as Gaussian. The density control is now
  labeled "Blur strength" instead of "Gaussian density".
- **Key names.** Key bindings enumerate standard keys by name (for example
  ``Ctrl+` ``, numpad keys, media and browser keys), while keys outside the
  list stay as raw hex like `Ctrl+0xE8` instead of being ignored. An old saved
  ``Ctrl+0xC0`` displays as ``Ctrl+` ``.
- **Darkroom panel redesign.** Home and Settings now use a warm graphite (dark)
  and warm paper (light) palette, coral accents, hairline-separated action rows
  (Take screenshot, Record screen and Full screen share one compact row style),
  compact dropdown select menus for language, theme, blur style, image
  format and file name, and a 2-column recent-captures contact sheet showing
  up to six entries. The Home recent header has folder links, and an empty
  history is now a small inline hint instead of a large card.

### Fixed

- **Hint bar descenders.** The area-selector hint bar now reserves the full
  measured line height (and GDI text keeps extra vertical room), so letters
  like g and y no longer lose their bottom edge.
- **Page slide animation.** GDI icons now follow the page slide transform,
  so they move with their text and cards when switching between Home and
  Settings.
- **Quick editor border.** The captured-area outline is now dashed in a
  light-grey tone, and its corner and edge-midpoint resize handles are smaller
  white circles with a dark rim.
- **Window auto-select bounds.** Clicking a window now uses its DWM visible
  frame bounds instead of `GetWindowRect`, so the selected area hugs the
  window without invisible-border gaps.
- **Confirmation overlay.** Page icons no longer draw above the dimmed page
  and confirmation card while a destructive confirmation is open.

## [0.3.0] - 2026-12-20

### Added

- **Saved size summary.** The Home panel footer shows the total disk size of
  saved images and saved videos separately.

### Fixed

- **Recording bar focus.** While the F9 pre-recording bar is open it takes
  focus, so mouse movement (including raw input and captured mouse movement)
  no longer reaches a game or app behind the dim layer. Starting a recording
  or cancelling the bar returns focus to the previous window.
- **Recording bar corners.** The bar border is now drawn inside the rounded
  shape, removing the bright corner ticks around the F9 bar.
- **F9 select menus.** The select boxes are snapped to whole device pixels,
  and their popup option list now draws its border inside the card, so the
  bottom edge stays crisp instead of showing a faint half-pixel line at 125%
  display scaling.

## [0.2.0] - 2026-12-19

### Added

- **Gaussian blur density.** Settings -> Capture shows a Gaussian density
  slider (50% default, matching the previous blur) while the Gaussian blur
  style is selected.
- **Screen recording.** `F9` (or the Record card) opens a pre-recording bar
  in the screenshot hint bar's look at the top of the monitor under the
  cursor. It has microphone and system audio switches, input and output
  device selectors (a popup list of active devices plus System default),
  a Start button, and Enter / Esc key chips. Resolution (native plus lower
  standard heights such as 1080p, 720p, 480p) and frame rate (30 or 60 fps)
  have their own selectors; choices persist. Start (or Enter) records the
  whole monitor immediately to an H.264 MP4 at the chosen resolution and
  frame rate; Esc (or `F9`) closes the bar without recording. Once recording
  starts the bar shows a red dot, elapsed timer, Stop button and `F9` chip.
  While the bar is open the monitor under the cursor gets a live dark veil
  (not a frozen screenshot); it is removed as soon as recording starts.
  The device list refreshes while the bar stays open, so plugging in
  headphones updates it without reopening. The bar fades in, switch knobs
  slide, hovers fade and the device popup fades and slides into place.
  Microphone (WASAPI shared mode) and system audio (speaker loopback) are
  mixed into one stereo AAC track at 48 kHz; both switches can be on
  together or turned off for video only. Resolution, frame rate, device
  choices and switches are remembered. The bar is excluded from the capture on Windows 10 2004 and
  later. Recordings save in `Videos\clipo` using the same name pattern,
  appear in the Recent list with duration and size, and show a toast when
  saved or if recording or audio fails.

### Changed

- **Video thumbnails.** Recent recordings in the panel history now show a
  thumbnail from the video's first frame (decoded through Media Foundation)
  instead of an MP4 placeholder.
- **Recording folder.** Recordings now save to `%USERPROFILE%\Videos\clipo`
  instead of the screenshot folder. Auto-delete covers both old screenshots
  and old MP4 recordings, and its toggle stays visible even when screenshot
  saving is off. The uninstaller's optional delete step also removes clipo
  recordings from `Videos\clipo`.
- **Fuller silent updates.** When the installed app updates itself, it also
  runs the release's setup asset in silent mode to refresh `uninstall.exe`
  and the Apps & features version.
- **Cleanup.** Removed leftover debug hooks, console output, and unused dev
  scripts.
- **Recording performance.** Frames stay in GPU memory: Windows Graphics
  Capture feeds a Media Foundation hardware H.264 encoder through
  `IMFSinkWriter` with a Direct3D 11 device manager, and resolution changes
  use a small fullscreen shader on the GPU instead of CPU scaling. If the
  GPU path cannot start it falls back to hardware transforms on CPU frames,
  then to the software H.264 encoder. WASAPI capture is event-driven rather
  than polling every few milliseconds, with automatic fallback to polling.

## [0.1.1] - 2026-12-17

Maintenance release.

### Changed

- Updated dependencies: `jpeg-encoder` 0.6 to 0.7.1 and `embed-resource` 2
  to 3.0.12 (build scripts updated for the new API).
- Removed the unused WebP and BMP values from the image format setting; only
  PNG and JPEG exist in the app, so nothing changes for users.
- Added a unit test for PNG and JPEG output signatures.
- Developer and repository work: GitHub issue forms, pull request template,
  security policy with private vulnerability reporting, labels, Windows CI
  workflow, and portable temp paths in the dev scripts.

## [0.1.0] - 2026-12-16

First public release: fast area and full-screen screenshots with a quick editor.

### Added

- **Area selector (`F10`).** Frozen, dimmed desktop with clear drag selection,
  window capture by click, whole-monitor capture by right click, direct full
  screen capture (`Ctrl+F10`), `Esc` to cancel, a live size pill and an icon
  hint bar that hides once a drag starts.
- **Quick editor.** Pen, arrow, rectangle, text and blur tools (`1`–`5`), five
  colours, right-click undo, `Enter` / tick to save, `Esc` to cancel. Rounded
  pill toolbar placed outside the crop (horizontal above or below, vertical on
  the sides); editing is skipped if no side fits. Move the crop with `Space` +
  drag and resize from eight handles while annotations stay pinned to the
  screen content.
- **Blur styles.** Pixelate, smooth Blur and Frosted, chosen in
  Settings → Capture.
- **Output.** Copy to clipboard and/or save to `Pictures\clipo`, PNG or JPEG
  with quality slider, filename presets, local-time file names and an optional
  auto-delete for old clipo screenshots (1–365 days).
- **Panel.** Native Direct2D tray flyout with recent history thumbnails,
  click to open, reveal in Explorer, settings page, Outfit typeface, Lucide
  icons, rounded corners, theme-aware palettes and small animations. Settings
  cover language, theme, history limit, Start with Windows, cursor, output,
  blur style, shutter sound with volume, notifications, hotkeys, update check
  and reset actions with confirmations.
- **Feedback.** Embedded shutter sound with adjustable volume (default 25%),
  and custom translucent success / error / info toasts reporting capture
  results.
- **First-run guide and hints.** Welcome guide with key chips, quick editor
  controls hint, and hover labels on editor tools.
- **Languages.** English and Turkish UI, embedded at build time.
- **Tray integration.** Left click opens the panel; right-click menu for
  capture, open panel, settings and quit.
- **Silent auto-update.** Background check of GitHub Releases with in-place
  exe swap and restart; manual **Check for updates** with last-check status in
  Settings → About.
- **Installer and uninstaller.** Small native per-user setup with Start Menu
  shortcut, Apps & Features entry, Start with Windows and launch options,
  custom artwork icons and animated UI. Uninstaller can optionally remove
  settings/history and saved screenshots.
- **Windows support.** Windows 10 version 1803 or later (tested on 2004) and
  Windows 11, per-monitor DPI aware, multi-monitor stitching.
- **Project.** MIT licence, custom About/Star links, README, contributor and
  third-party asset credits.
