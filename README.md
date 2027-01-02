# rustshot

English | [繁體中文](README.zh-TW.md)

A clean-room Rust screenshot and screen recording tool for KDE Plasma Wayland. Version 0.3.7
uses a floating-panel layout: a centered icon toolbar at the top, a cyan
selection rectangle with eight circular handles, an action bar under the
selection, and a capture bar at the bottom right.

**Unofficial project**: not affiliated with or endorsed by any existing
screenshot tool or desktop environment project. No upstream code, icons,
or assets were copied; the layout only follows common usage habits and
every icon is drawn in code. See `docs/RIGHTS.md` for the rights review.
Project license: GPL-3.0-or-later (see `LICENSE`).

## Features (0.3.7)

- Capture goes straight through KWin's `org.kde.KWin.ScreenShot2`
  (`CaptureActiveScreen` / `CaptureWorkspace` / `CaptureActiveWindow`,
  `native-resolution` physical pixels), bypassing the screenshot portal.
- No daemon, no tray, no autostart: the process exits after
  copy/cancel, and after the post-save preview card (below) closes. While recording, the record process stays resident
  (it has to keep encoding) and exits when the recording stops. (`wl-copy` forks itself to hold the clipboard
  selection; that is the standard Wayland clipboard ownership model,
  not this program staying resident. 0.3.7 fixes a copy freeze: wl-copy's
  stderr must not be piped, because the forked holder inherits the pipe
  and a drain-thread join then blocks forever; the child is also
  setsid-detached so it survives our exit.)
- Performance (0.3.12 audit): capture conversion is in place in
  the pipe buffer (peak RSS down one full frame, ~14.7 MB at
  1440p), unannotated copy/save encodes without cloning the frame,
  and the GStreamer probe runs only when recording is intended.
  Earlier (0.3.11): PNG copy/save encodes at deflate
  level 1 (~20-30x faster than level 6 on noisy frames, ~20%
  larger files) so the overlay never freezes for seconds; the
  CJK font is moved into the UI toolkit instead of copied
  (~19 MB less resident with NotoSansCJK); GStreamer probing is
  one cached `gst-inspect` listing instead of ~25 processes;
  recording logs warnings/errors only unless `GST_DEBUG` is set,
  and software x264 is capped at 4 threads.
- Centered floating icon toolbar at the top: undo/redo, select, pen,
  highlighter, line, arrow, rectangle, ellipse, pixelate, text, delete
  all annotations, annotation settings (color/thickness). Tooltips on
  hover, highlighted selected tool. Shortcuts: V/P/H/L/A/R/E/M/T.
- Selection: cyan border, eight circular handles for resizing, drag
  inside to move, arrow keys to nudge (Shift = 10px), dimmed outside.
- Action bar under the selection: size label (physical pixels), accept
  (copy and exit), cancel, save, save-as (kdialog, zenity fallback),
  copy, extract text (system tesseract, chi_tra+eng with eng fallback
  notice; button disabled when tesseract is not installed), and an
  export menu (copy / save / open in default image editor). The bar
  flips above the selection when there is no room below.
- Post-save preview card: after save / save-as / export-save succeeds,
  the overlay shows a lightweight card at the bottom right instead of
  exiting (no separate window, no system notification): thumbnail,
  file name, full save path, and file size. "Change location" moves
  the saved file via the save-as dialog (a move, no leftover copy;
  an existing target is never overwritten and the error shows on the
  card), plus "Open folder" and "Copy path". Clicking anywhere else
  in the overlay, Esc, the card's X, or the ~8s countdown (paused
  while hovering the card) closes and exits; clicking the card itself
  keeps it up. Copy (accept/Enter) still exits immediately with no
  preview; CLI `full` still prints the path to the terminal.
- Bottom-right bar: new screenshot menu (rectangular region / full
  screen / current screen / active window; the overlay hides itself
  before recapturing so it is not in the shot), new recording menu
  (full screen / window / picker decides), options (include cursor,
  record system audio / microphone / show capsule while recording
  toggles persisted to config.toml, delay seconds, save/recording
  folders, version + check for updates, annotation color/thickness).
- Screen recording **with audio**: the xdg-desktop-portal
  ScreenCast picker selects the source, PipeWire feeds a system
  GStreamer pipeline, frame rate selectable 30/60/120 in options, cursor embedded.
  System sound (default sink monitor via pulsesrc) is on by default,
  microphone off; both can be toggled in the options panel
  (persisted to `~/.config/rustshot/config.toml`) or overridden with
  `record --no-audio` / `record --mic`. Both on mixes through
  audiomixer; AAC goes into MP4 (avenc_aac preferred), Opus into
  WebM. Missing audio components (pactl, pulsesrc, encoder) degrade
  to silent video with the reason shown in the capsule/terminal/
  notification instead of failing the recording; `rustshot check`
  diagnoses each audio part. Encoder auto-selected by availability:
  vaapih264enc / x264enc / openh264enc (MP4), then vp9enc / vp8enc
  (WebM). The floating control capsule (dot, timer, stop/hide
  buttons, save path) **auto-hides 1s after recording starts** so it
  is not in the recording; stop from the system-tray icon, bring the
  capsule back from the tray right-click menu, or keep it visible
  with the options toggle / `record --capsule`. Note the tray icon
  itself is part of the panel, so it still appears in full-screen
  recordings (window recordings never include the capsule).
  Stopping sends EOS so the container finalizes cleanly. Files land in
  a screencasts subfolder of the XDG Videos directory (existing
  `螢幕錄影` wins, then `Screencasts`), named `rustshot-<time>.mp4/.webm`.
  Missing gst-launch/pipewiresrc/encoder disables the button with a
  tooltip naming what is missing; `rustshot check` diagnoses each part.
- Self-update (GitHub Releases): `rustshot update --check` compares
  versions; `rustshot update` downloads the `.deb` plus its `.sha256`,
  verifies the hash, and installs via `pkexec apt-get install -y`,
  keeping the old version on any failure. Default source is
  `NoahKuowithme/rustshot-kde`, overridable via the
  `RUSTSHOT_UPDATE_REPO` environment variable or `update_repo =
  "owner/repo"` in `~/.config/rustshot/config.toml`. The options panel
  shows the current version and a check button; the gui checks in the
  background at most once per 24h and shows a banner when a newer
  version exists (never forced). Note: the source has not been pushed
  and the first release has not been published yet, so checks fail
  with a clear error until then.
- Default save folder: a screenshots subfolder of the XDG Pictures
  directory (`XDG_PICTURES_DIR` from `user-dirs.dirs`, falling back to
  `xdg-user-dir PICTURES`, then `~/Pictures`). An existing `螢幕截圖`
  folder wins, then an existing `Screenshots`; if neither exists one is
  created on save, named by locale (`螢幕截圖` for zh, else
  `Screenshots`). Save, Ctrl+S, export-save, and the save-as starting
  folder all use it; `rustshot check` prints the resolved path and the
  options panel shows it.
- Text annotation: click to place, Enter to confirm; rasterized at
  export with the system CJK font. Without a system CJK font the text
  tool is disabled and labels fall back to English (no tofu boxes).

## Known limitations

- `gui` captures the monitor under the pointer by default; continuous
  cross-monitor selection is not implemented (full-screen mode captures
  the whole workspace, then you select on the image).
- No pinning or upload. The tray icon appears in full-screen recordings (panel area); the capsule auto-hides by default.
- Pixelate preview is a translucent gray box; the mosaic is applied at
  export (copy/save).
- No portal fallback for non-KDE desktops; it fails with a clear error.
- CJK IME composition in the text tool is not verified on real hardware.

## Install

Requirements: KDE Plasma Wayland session, `wl-clipboard` (copy).
Recording needs `gstreamer1.0-tools`, `gstreamer1.0-pipewire`,
`gstreamer1.0-plugins-base`, `gstreamer1.0-plugins-good` (encoders:
`gstreamer1.0-vaapi` / `gstreamer1.0-plugins-ugly`); recording audio
needs `gstreamer1.0-pulseaudio` (pulsesrc), `pulseaudio-utils`
(pactl), and `gstreamer1.0-libav` (avenc_aac) — the deb lists these
as Recommends, so apt pulls them by default but recording still
works (silent) without them; update needs `curl`. Optional:
`tesseract-ocr` + `tesseract-ocr-chi-tra` (extract text), `kdialog`
or `zenity` (save-as).

### Install the .deb (recommended; self-update uses it)

```sh
sudo apt install ./rustshot_0.3.7_amd64.deb
rustshot check
```

The deb installs `/usr/bin/rustshot` and the authorization desktop
entry at `/usr/share/applications/rustshot.desktop`
(`X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`,
`Exec=/usr/bin/rustshot gui`); apt pulls the dependencies. If `check`
reports unauthorized, run `kbuildsycoca6` or log out and back in, then
re-run `check`. Global shortcuts are registered by the desktop entry
itself (see "Global shortcuts" below).

Coexisting with an old `~/.local/bin/rustshot`: PATH usually prefers
`~/.local/bin`, so a bare `rustshot` runs the old copy, while the
Print binding runs whichever path it names. After installing the deb,
remove the ~/.local copy with the old tarball's `./uninstall.sh`
(the deb registers its own shortcuts).

### Install the tarball (source package)

```sh
tar xzf rustshot-0.3.7.tar.gz
cd rustshot-0.3.7
./install.sh
~/.local/bin/rustshot check
```

Upgrading from 0.1.0-0.2.1: just install over it; the authorization
desktop file is unchanged.

`install.sh`:

1. **Copies** (never symlinks) the binary to `~/.local/bin/rustshot`.
   KWin authorizes by matching `/proc/<pid>/exe`, so a symlink breaks it.
2. Writes `~/.local/share/applications/rustshot.desktop` containing
   `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`
   (KConfig comma-list syntax: no trailing semicolon), with `Exec=`
   expanded to the absolute install path.
3. Installs its own icon to
   `~/.local/share/icons/hicolor/scalable/apps/` and refreshes the
   icon cache when `gtk-update-icon-cache` is present.
4. Runs `kbuildsycoca6` to refresh the KDE service cache.

If `check` reports unauthorized, log out and back in, then re-run `check`.

The source tarball ships no prebuilt binary; `install.sh` builds
from source with cargo (`cargo build --release -j2`, Rust toolchain
required). Install the .deb instead if you do not want to build.

## Global shortcuts

rustshot registers global shortcuts the Plasma way: the desktop entry
declares `X-KDE-Shortcuts` and is linked under `share/kglobalaccel/`
(`/usr/share/kglobalaccel/` for the deb, `~/.local/share/kglobalaccel/`
for the tarball), so it appears in System Settings → Shortcuts —
search "rustshot" to rebind:

- `Print` — region screenshot (overlay); **while recording, Print stops the recording** (no overlay)
- Recording quality: options panel or `record_quality = "high"` in config (low 6000 / balanced 12000 / high 20000 default / ultra 35000 kbps, doubled at 120 fps; `record_bitrate_kbps` overrides), `record_fps = 30|60|120`, `record_max_height = 0|1080|720`, `record_encoder = "auto"|"nvenc"|"vaapi"|"x264"`; CLI `--fps/--quality/--max-height/--encoder` override. 120 fps needs display refresh, compositor and encoder to sustain it (a 60 Hz display records 60 fps); the pipeline requests pacing via max-framerate instead of receiving every refresh and dropping frames. Ctrl+C copies the selection (with annotations) like the Copy button. The recording capsule is hidden by default and never enters the recording (Wayland monitor capture has no per-window exclusion; showing it from the tray puts it in frame). VBR, 2s GOP
- `Shift+Print` — full screen screenshot
- `Meta+Shift+R` — screen recording

**Conflict with Spectacle**: its defaults also use Print/Shift+Print.
Remove Spectacle's Print bindings in System Settings → Shortcuts first
(or rebind rustshot to other keys), otherwise both fire. After
installing or changing bindings, run `kbuildsycoca6` or log out and
back in for the registration to take effect. `rustshot check` reports
whether the declaration and the kglobalaccel link are in place.

Recordings land in the screencasts subfolder of the XDG Videos
directory (「螢幕錄影」on a Traditional Chinese system, not
「螢幕錄製」), e.g. `~/影片/螢幕錄影/rustshot-<time>.mp4`. The
recording capsule and the finished notification both show the full
path, and the notification carries open-folder / play actions, so
While recording, a system-tray icon also appears (left click stops;
right-click menu stops, opens the save folder, or shows the control
capsule again; it disappears when recording ends). The capsule
auto-hides 1s after the start by default so it is not recorded; the
tray icon itself is panel area and still shows in full-screen
recordings. Stopping escalates SIGINT (gst-launch -e forces EOS
so mp4mux finalizes the file) -> SIGTERM after 3s -> SIGKILL after
5s, from the capsule, tray, window close, or `record --stop` alike;
a forced stop notifies honestly that the file may be damaged. MP4 output is fragmented (1s fragments) so an abnormally terminated recording still plays up to the last complete fragment; the tradeoff is weaker support in some editors, while mpv/VLC/ffmpeg handle it fine. Process liveness checks read /proc state, so an exited-but-unreaped (zombie) gst-launch counts as stopped and the capsule closes immediately instead of escalating against a corpse (0.3.5 fix).
there is no hunting for the file. A failed recording (no output
file) raises a critical notification and prints the log tail instead
of pretending it saved.

## KDE Plasma app integration

Once installed (deb or tarball), rustshot is a proper Plasma app:

- **Kickoff / KRunner**: searchable as "rustshot", "screenshot", or
  the Traditional Chinese keywords (the desktop entry carries
  bilingual Name/GenericName/Keywords/Categories) with its own icon
  (cyan selection frame with a recording dot, original artwork).
- **Right-click actions**: Region Screenshot, Full Screen Screenshot,
  Screen Recording, and Check for Updates (the last opens a terminal
  so the output is visible). Actions run the same binary as the main
  entry, and KWin authorizes by executable path, so they should be
  authorized the same way; not yet verified on hardware.
- **Task manager pinning**: the window app_id matches the desktop
  file (`rustshot`), so Plasma groups it, shows the right icon/name,
  and can pin it; the overlay and recording control window share
  that identity.
- **Discover**: the deb ships AppStream metainfo
  (`/usr/share/metainfo/rustshot.metainfo.xml`), so Discover can show
  its name, description, and release history and manage (remove) it.
  The tarball install does not install metainfo; Discover only sees
  the deb install.
- **Global shortcuts**: declared in the desktop entry and registered
  via the kglobalaccel link, as in the previous section; they show up
  in System Settings → Shortcuts like Spectacle's do.

## Usage

```sh
rustshot            # capture monitor under pointer, open overlay (gui)
rustshot gui
rustshot full       # whole workspace to <default screenshots folder>/rustshot-<time>.png
rustshot full -o /path/to/out.png
rustshot full --active --cursor
rustshot record     # record via portal picker (system audio on)
rustshot record --no-audio   # silent; --mic adds microphone; --capsule keeps capsule visible
rustshot record --monitor   # monitors only; --window windows only
rustshot record --stop      # stop the recording in progress
rustshot update --check     # check GitHub Releases for a newer version
rustshot update             # download, verify SHA256, install the .deb
rustshot check      # diagnose authorization, recording, folders, update source
rustshot --help
rustshot --version
```

Overlay keys: Enter/Ctrl+C accept-copy, Ctrl+S save, Ctrl+Shift+S
save-as, Ctrl+Z undo, Ctrl+Shift+Z redo, Esc closes menus or cancels,
arrow keys nudge the selection. Copy/save without a selection exports
the full frame.

## Verification checklist (on real hardware)

- [ ] `rustshot check` capture lines are `[ok]` (missing tesseract or
      dialog tools only affect those features), and its default save
      folder line points into the XDG Pictures screenshots folder.
- [ ] Top toolbar is centered, icons are recognizable, tooltips show,
      the selected tool is highlighted.
- [ ] Selection has a cyan border and 8 handles; handle resize, inner
      drag move, and arrow-key nudge all work; coordinates are accurate
      on both monitors (1.1/1.3 scaling).
- [ ] Action bar sits below the selection and flips above near the
      bottom edge; size label shows physical pixels.
- [ ] Accept/copy paste correctly; save lands in the default
      screenshots folder and save-as (kdialog) starts there; all three
      export items work.
- [ ] After saving, the preview card appears (thumbnail / name / full
      path / size); click-elsewhere, Esc, X, and the 8s countdown
      (hover pauses) all close and exit; change-location really moves
      the file and updates the path, existing target errors without
      overwriting; open-folder and copy-path work.
- [ ] Pen, highlighter (translucent), line, arrow, rectangle, ellipse,
      pixelate, and text each once; exported annotations are correct;
      undo/redo/delete-all work.
- [ ] Text tool accepts CJK IME input and exports without missing glyphs.
- [ ] Extract text shows the OCR panel and copies the text; the button
      is disabled when tesseract is absent.
- [ ] All four new-screenshot modes work and never include the overlay
      itself; include-cursor and delay options take effect.
- [ ] Recording: portal picker appears; record a monitor and a window;
      the small capsule (dot + timer + stop/hide + save path) drags,
      auto-hides after 1s and is absent from the recording; system
      audio is audible in playback, microphone toggle works, both-on
      mixes; files land in the Videos screencasts folder and play
      back with sound; the finished notification shows
      the full path and its open-folder / play actions work;
      `rustshot record --stop` works; the process exits afterwards.
- [ ] After deb install, `rustshot check` authorization passes (after
      kbuildsycoca6 / re-login if needed).
- [ ] `rustshot update --check` behaves (clear error before the first
      release; correct version comparison after it); options-panel
      check button works.
- [ ] Esc cancels; after capture `pgrep -a rustshot` prints nothing.
- [ ] Kickoff/KRunner find rustshot with the right icon; all four
      right-click actions launch (region/full capture authorized);
      task manager pinning and grouping work; Discover shows
      rustshot's name, description, and version.
- [ ] System Settings → Shortcuts search finds rustshot; with
      Spectacle's Print unbound, Print opens the overlay,
      Shift+Print saves a full screenshot, Meta+Shift+R starts
      recording; rebinding there takes effect.

## Untested areas

0.3.7 was developed on a VM without KDE/Wayland; the following are
**not verified on real hardware**: overlay layout and feel,
dual-monitor fractional-scaling coordinates, overlay hide/show around
recapture, CJK IME, clipboard paste, OCR and save-as dialogs,
prebuilt-binary glibc compatibility (build from source if needed);
**the whole recording flow** (portal picker, PipeWire stream, encoder
availability on the target, control-window always-on-top, playable
output after EOS); **KWin authorization for the deb-installed desktop
entry** in /usr/share/applications; and **the whole self-update flow**
(the source has not been pushed and the first release has not been
published yet, so download/verify/pkexec install has never run);
**app-integration display** (Kickoff/KRunner search and icon
rendering, right-click action launch and authorization, Discover
listing, task-manager pinning and grouping), and **global-shortcut
registration** (whether rustshot appears in System Settings →
Shortcuts and Print/Shift+Print/Meta+Shift+R actually fire), and
**the post-save preview card** (appearance, click-outside feel,
hover-paused countdown, change-location move), and **recording
audio + capsule auto-hide** (device resolution via pactl, A/V sync,
mixing, capsule hide/show from the tray). ScreenShot2 authorized capture was
verified on real hardware with 0.1.0; the capture backend is unchanged,
and the `CaptureActiveWindow` signature was verified against the
interface documentation but not yet run on hardware.

Verified on the VM: 81 unit tests (coordinate/selection geometry,
annotation model and rasterization, pixel formats, PNG, save/recording
path resolution, recording pipeline assembly and state file, update
version comparison and release-asset selection fixtures,
authorization desktop-file XDG search and Exec matching, desktop
template X-KDE-Shortcuts declarations and kglobalaccel link
diagnostics, preview-card state machine and file move, thumbnail),
clippy with
no warnings, release build, CLI error paths, deb structure
(dpkg-deb --info/--contents, fake-root extraction paths and modes).

## Release process (maintainers)

Bump the version in `Cargo.toml` and push to `main` (or dispatch the
workflow manually). `.github/workflows/release.yml` then runs
`cargo test`, builds the release binary, builds the .deb via
`packaging/build-deb.sh`, computes its SHA256, and — when no
tag/release exists for that version yet — creates GitHub Release
`v<version>` with `rustshot_<version>_amd64.deb` and its `.deb.sha256`
asset via `gh`. Existing releases are skipped, never overwritten.
Self-update reads exactly those assets, so publishing is just a
version bump plus a push.

Note: the CI-built .deb (ubuntu runner) may link a different glibc
version than a locally built package; on a target with an older glibc
the CI build may not run — build locally or adjust the runner then.

## Rollback

Tarball install: `./uninstall.sh` removes the binary, the
authorization desktop file, the icon, and the kglobalaccel link. Deb
install: `sudo apt remove rustshot`. Restore the Print binding to
your previous screenshot tool manually in System Settings → Shortcuts.
- Discord low recording mode: options toggle or `record_low_mode = true` / CLI `record --discord`; 5s auto-stop, 1080p30, 10Mbps H.264+AAC (~6.4MB, 20MB cap with size watchdog), live countdown/size in capsule.
