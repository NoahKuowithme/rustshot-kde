//! Screen recording via the xdg-desktop-portal ScreenCast interface
//! plus PipeWire and a system GStreamer pipeline.
//!
//! Interface shape verified against the official portal documentation
//! (org.freedesktop.portal.ScreenCast, version 6 doc):
//!
//!   dest org.freedesktop.portal.Desktop, path /org/freedesktop/portal/desktop
//!   CreateSession(options a{sv}) -> handle o
//!     results (Request::Response): session_handle s
//!   SelectSources(session_handle o, options a{sv}) -> handle o
//!     options: types u (1=monitor, 2=window, 4=virtual), multiple b,
//!              cursor_mode u (1=hidden, 2=embedded, 4=metadata)
//!   Start(session_handle o, parent_window s, options a{sv}) -> handle o
//!     results: streams a(ua{sv})  (PipeWire node id + properties)
//!   OpenPipeWireRemote(session_handle o, options a{sv}) -> fd h
//!   Request::Response(response u, results a{sv})
//!     response: 0=success, 1=cancelled, 2=ended otherwise
//!
//! Encoding shells out to `gst-launch-1.0` with `pipewiresrc` fed the
//! portal fd + node id. Stopping sends SIGINT to gst-launch (with -e EOS-on-shutdown) so it
//! pushes EOS and finalizes the container (never SIGKILL). Audio is
//! optional: system sound from the default sink's monitor source
//! and/or the microphone, both via `pulsesrc` (PipeWire's PulseAudio
//! compatibility layer), AAC into MP4 / Opus into WebM; missing audio
//! components degrade to silent video with an honest notice instead
//! of failing the recording. While recording, this process stays
//! resident (necessary); it exits when the recording stops.

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{ObjectPath, OwnedFd, OwnedValue, Value};

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";

pub const SOURCE_MONITOR: u32 = 1;
pub const SOURCE_WINDOW: u32 = 2;

// ---------------------------------------------------------------------------
// Encoder detection and pipeline construction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    NvH264,
    VaapiH264,
    X264,
    OpenH264,
    Vp9,
    Vp8,
}

impl Encoder {
    pub fn element(self) -> &'static str {
        match self {
            Encoder::NvH264 => "nvh264enc",
            Encoder::VaapiH264 => "vaapih264enc",
            Encoder::X264 => "x264enc",
            Encoder::OpenH264 => "openh264enc",
            Encoder::Vp9 => "vp9enc",
            Encoder::Vp8 => "vp8enc",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Encoder::NvH264 | Encoder::VaapiH264 | Encoder::X264 | Encoder::OpenH264 => "mp4",
            Encoder::Vp9 | Encoder::Vp8 => "webm",
        }
    }
    /// Elements that must exist for this encoder choice to work.
    fn required_elements(self) -> &'static [&'static str] {
        match self {
            Encoder::NvH264 => &["nvh264enc", "h264parse", "mp4mux"],
            Encoder::VaapiH264 => &["vaapipostproc", "vaapih264enc", "h264parse", "mp4mux"],
            Encoder::X264 => &["x264enc", "h264parse", "mp4mux"],
            Encoder::OpenH264 => &["openh264enc", "h264parse", "mp4mux"],
            Encoder::Vp9 => &["vp9enc", "webmmux"],
            Encoder::Vp8 => &["vp8enc", "webmmux"],
        }
    }
    /// Video encoder segment (ends at the parser; the caller links
    /// it into the named muxer so an audio branch can join too).
    fn video_segment(self, bitrate_kbps: u32, fps: u32, quality: &str, target: Option<(u32, u32)>) -> Vec<String> {
        // Downscale target (even dims) or native. VAAPI scales on
        // the GPU inside vaapipostproc; NVENC/x264 get a videoscale
        // in the caller before colour conversion.
        let scale_w = target.map(|t| t.0.to_string()).unwrap_or_default();
        let scale_h = target.map(|t| t.1.to_string()).unwrap_or_default();
        let vaapi_scale: Vec<String> = match target {
            Some(_) => vec![format!("width={scale_w}"), format!("height={scale_h}")],
            None => Vec::new(),
        };
        let parts: &[&str] = match self {
            Encoder::NvH264 => &[
                "nvh264enc",
                "preset=low-latency-hq",
                "rc-mode=vbr",
                "bitrate={bitrate_bps}",
                "gop-size={gop}",
                "bframes=0",
                "!",
                "h264parse",
            ],
            Encoder::VaapiH264 => &[
                "vaapipostproc",
                "format=nv12",
                "!",
                "vaapih264enc",
                "rate-control=vbr",
                "bitrate={bitrate_kbps}",
                "keyframe-period={gop}",
                // No B-frame reorder delay / extra reference
                // surfaces: encoder output tracks capture instead
                // of lagging it and holding PipeWire buffers.
                "max-bframes=0",
                "refs=1",
                "!",
                "h264parse",
            ],
            Encoder::X264 => &[
                "x264enc",
                "tune=zerolatency",
                // Cap encoder threads: x264 auto uses ~1.5x cores,
                // which competes with the game on many-core CPUs.
                // 4 threads keeps 1440p30 veryfast ahead of realtime
                // with far less scheduler/cache pressure.
                "threads=4",
                "speed-preset={x264_preset}",
                "bitrate={bitrate_kbps}",
                "key-int-max={gop}",
                "!",
                "h264parse",
            ],
            Encoder::OpenH264 => &[
                "openh264enc",
                "bitrate={bitrate_bps}",
                "gop-size={gop}",
                "!",
                "h264parse",
            ],
            Encoder::Vp9 => &[
                "vp9enc",
                "deadline=1",
                "cpu-used=5",
                "target-bitrate={bitrate_bps}",
                "keyframe-max-dist={gop}",
            ],
            Encoder::Vp8 => &[
                "vp8enc",
                "deadline=1",
                "cpu-used=5",
                "target-bitrate={bitrate_bps}",
                "keyframe-max-dist={gop}",
            ],
        };
        let bitrate_bps = bitrate_kbps.saturating_mul(1000);
        // 2-second GOP: better quality distribution and seeking
        // than the old fixed 120 frames (4 s at 30 fps).
        let gop = (fps.saturating_mul(2)).max(1);
        // Software x264: slower preset = better quality per bit,
        // more CPU. low stays ultrafast (gaming fallback), high
        // veryfast is still cheap next to the game itself.
        let x264_preset = match quality {
            "low" => "ultrafast",
            "balanced" => "superfast",
            "ultra" => "faster",
            _ => "veryfast",
        };
        let mut out: Vec<String> = parts
            .iter()
            .map(|s| {
                s.replace("{bitrate_kbps}", &bitrate_kbps.to_string())
                    .replace("{bitrate_bps}", &bitrate_bps.to_string())
                    .replace("{gop}", &gop.to_string())
                    .replace("{x264_preset}", x264_preset)
            })
            .collect();
        if self == Encoder::VaapiH264 && !vaapi_scale.is_empty() {
            // vaapipostproc format=nv12 width=W height=H (GPU scale)
            let pos = out.iter().position(|a| a == "format=nv12").map(|i| i + 1).unwrap_or(1);
            for (i, prop) in vaapi_scale.into_iter().enumerate() {
                out.insert(pos + i, prop);
            }
        }
        out
    }
    /// Named muxer segment, defined first in the pipeline so the
    /// video (and optional audio) branches can link into `mux.`.
    fn mux_segment(self) -> Vec<String> {
        let parts: &[&str] = match self {
            Encoder::NvH264 | Encoder::VaapiH264 | Encoder::X264 | Encoder::OpenH264 => {
                &["mp4mux", "name=mux", "fragment-duration=1000"]
            }
            Encoder::Vp9 | Encoder::Vp8 => &["webmmux", "name=mux"],
        };
        parts.iter().map(|s| s.to_string()).collect()
    }
    pub fn is_mp4(self) -> bool {
        self.extension() == "mp4"
    }
}

/// Resolved audio branch for one recording: PulseAudio device
/// names to capture (already validated) plus the encoder/parser
/// pair for the container. Empty `devices` means silent video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPlan {
    pub devices: Vec<String>,
    pub encoder_element: &'static str,
    pub parser_element: &'static str,
}

impl AudioPlan {
    pub fn silent() -> Self {
        AudioPlan {
            devices: Vec::new(),
            encoder_element: "",
            parser_element: "",
        }
    }
    pub fn has_audio(&self) -> bool {
        !self.devices.is_empty()
    }
}

/// PulseAudio device names are interpolated into the gst-launch
/// argv as `device=<name>`; restrict them to the character set real
/// device names use (alsa_output.pci-0000_00_1f.3.analog-stereo,
/// bluez_output.AA_BB..., *.monitor) so a hostile or corrupted
/// pactl answer can never inject pipeline syntax (`!`, `=`, spaces).
pub fn valid_device_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn audio_source_chain(device: &str) -> Vec<String> {
    vec![
        "pulsesrc".into(),
        format!("device={device}"),
        "do-timestamp=true".into(),
        // Audio must never provide the pipeline clock: a suspended
        // monitor/mic clock stalls the muxer and kills video too.
        "provide-clock=false".into(),
        "!".into(),
        "queue".into(),
        "leaky=downstream".into(),
        "max-size-time=2000000000".into(),
        "!".into(),
        "audioconvert".into(),
        "!".into(),
        "audioresample".into(),
        "!".into(),
        "audio/x-raw,rate=48000,channels=2".into(),
        "!".into(),
        "queue".into(),
    ]
}

/// Downscale target for a height cap: aspect preserved, even
/// dimensions (H.264), never upscale. None = native / unknown size.
pub fn scaled_dims(stream: Option<(u32, u32)>, max_height: u32) -> Option<(u32, u32)> {
    let (w, h) = stream?;
    if max_height == 0 || h <= max_height || w == 0 || h == 0 {
        return None;
    }
    let tw = (w as u64 * max_height as u64 / h as u64) as u32;
    Some((tw & !1, max_height & !1))
}

/// Full gst-launch argv (without the program name) for one stream.
/// Frame rate is requested from the compositor itself (source
/// caps max-framerate, see below) and capped again by videorate;
/// the cursor is embedded
/// by the portal stream itself (cursor_mode=2). The named muxer is
/// defined first so video and audio branches link into `mux.`;
/// two audio devices mix through a named audiomixer.
pub fn pipeline_args(
    encoder: Encoder,
    fd: i32,
    node_id: u32,
    output: &std::path::Path,
    audio: &AudioPlan,
    fps: u32,
    bitrate_kbps: u32,
    quality: &str,
) -> Vec<String> {
    pipeline_args_scaled(encoder, fd, node_id, output, audio, fps, bitrate_kbps, quality, None)
}

#[allow(clippy::too_many_arguments)]
pub fn pipeline_args_scaled(
    encoder: Encoder,
    fd: i32,
    node_id: u32,
    output: &std::path::Path,
    audio: &AudioPlan,
    fps: u32,
    bitrate_kbps: u32,
    quality: &str,
    target: Option<(u32, u32)>,
) -> Vec<String> {
    // -e/--eos-on-shutdown is REQUIRED: without it SIGINT stops the
    // pipeline without EOS and mp4mux never writes the moov atom,
    // leaving an unreadable (or missing-looking) file.
    let mut args: Vec<String> = vec!["-e".into()];
    args.extend(encoder.mux_segment());
    args.push("!".into());
    args.push("filesink".into());
    args.push(format!("location={}", output.display()));
    args.push("sync=false".into());
    if audio.devices.len() > 1 {
        // Mixer chain defined before the sources that link into it.
        args.extend([
            "audiomixer".into(),
            "name=amix".into(),
            "latency=200000000".into(),
            "!".into(),
            "queue".into(),
            "!".into(),
            audio.encoder_element.into(),
            "bitrate=160000".into(),
            "!".into(),
            audio.parser_element.into(),
            "!".into(),
            "queue".into(),
            "!".into(),
            "mux.".into(),
        ]);
    }
    args.extend([
        "pipewiresrc".into(),
        format!("fd={fd}"),
        format!("path={node_id}"),
        "do-timestamp=true".into(),
        // Static/fullscreen game frames: keepalive + resend-last
        // stops the stream looking dead to downstream elements.
        "keepalive-time=1000".into(),
        "resend-last=true".into(),
        "always-copy=false".into(),
        // Bound PipeWire-side queueing: when the encoder falls
        // behind, frames drop at the source instead of holding
        // compositor buffers hostage (visible as game stutter).
        "max-buffers=4".into(),
        "!".into(),
        // THE anti-stutter fix: ask the compositor to pace the
        // screencast at the recording fps. Without max-framerate
        // in the source caps, KWin advertises framerate=0/1 with
        // max = display refresh (e.g. 180 Hz) and renders/copies
        // EVERY refresh into the stream; videorate then drops
        // most of them after the copy already cost GPU/CPU time.
        // The bare second structure keeps slower/non-honouring
        // sources negotiable (a range would fixate at its minimum).
        "capsfilter".into(),
        format!("caps=video/x-raw,max-framerate={fps}/1;video/x-raw"),
        "!".into(),
        "videorate".into(),
        "drop-only=true".into(),
        "!".into(),
        format!("video/x-raw,framerate={fps}/1"),
        "!".into(),
        "queue".into(),
        // Drop oldest, never block the source. max-size-bytes/time
        // MUST be 0: the defaults (10 MiB / 2 s) are below ONE
        // 1440p BGRx frame (~14.7 MiB), so the queue was
        // permanently "full" and dropped/blocked unpredictably.
        "leaky=downstream".into(),
        "max-size-buffers=3".into(),
        "max-size-bytes=0".into(),
        "max-size-time=0".into(),
        "!".into(),
    ]);
    // VAAPI uploads raw frames itself (vaapipostproc); a CPU
    // videoconvert at full game resolution/framerate before it
    // steals cores from the game for nothing. Software encoders
    // still need the convert to I420.
    if encoder != Encoder::VaapiH264 {
        if let Some((tw, th)) = target {
            // Scale before colour conversion so videoconvert runs
            // on the smaller frame. (CPU scale; VAAPI scales on GPU.)
            args.extend([
                "videoscale".into(),
                "!".into(),
                format!("video/x-raw,width={tw},height={th}"),
                "!".into(),
            ]);
        }
        args.extend([
            "videoconvert".into(),
            "!".into(),
            "queue".into(),
            "leaky=downstream".into(),
            "max-size-buffers=3".into(),
            "max-size-bytes=0".into(),
            "max-size-time=0".into(),
            "!".into(),
        ]);
    }
    args.extend(encoder.video_segment(bitrate_kbps, fps, quality, target));
    // Bounded, non-leaky: encoded frames waiting on a stalled
    // mux/filesink apply backpressure instead of growing RAM
    // without limit (was max-size-*=0 = unlimited). Dropping
    // encoded frames (leaky) would corrupt the GOP, so cap by
    // bytes/buffers only: 64 MiB is minutes of encoded video.
    args.extend(["!".into(), "queue".into(), "max-size-buffers=240".into(), "max-size-bytes=67108864".into(), "max-size-time=0".into(), "!".into(), "mux.".into()]);
    match audio.devices.len() {
        0 => {}
        1 => {
            args.extend(audio_source_chain(&audio.devices[0]));
            args.extend([
                "!".into(),
                audio.encoder_element.into(),
                "bitrate=160000".into(),
                "!".into(),
                audio.parser_element.into(),
                "!".into(),
                "queue".into(),
                "!".into(),
                "mux.".into(),
            ]);
        }
        _ => {
            for device in &audio.devices {
                args.extend(audio_source_chain(device));
                args.extend(["!".into(), "amix.".into()]);
            }
        }
    }
    args
}

/// Parse `gst-inspect-1.0` (no arguments) element listing:
/// lines look like `pluginname:  elementname:  Description`.
/// Pure function, unit-tested; the caller falls back to
/// per-element probes when the listing looks unusable.
pub fn parse_gst_inspect_list(text: &str) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(_plugin), Some(element), Some(_desc)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let element = element.trim();
        if !element.is_empty()
            && element
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            out.insert(element.to_string());
        }
    }
    out
}

/// All installed GStreamer element names from ONE gst-inspect
/// process, cached for the process lifetime. The old probe forked
/// gst-inspect per element (~25 processes before a recording could
/// start, each reloading the registry). None = listing failed or
/// looked truncated; callers then probe per element as before.
fn gst_element_set() -> Option<&'static std::collections::HashSet<String>> {
    static SET: std::sync::OnceLock<Option<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let out = std::process::Command::new("gst-inspect-1.0")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let set = parse_gst_inspect_list(&String::from_utf8_lossy(&out.stdout));
        // A real install lists hundreds of elements; a handful
        // means the format changed under us — do not trust it.
        (set.len() >= 50).then_some(set)
    })
    .as_ref()
}

fn gst_element_available(element: &str) -> bool {
    if let Some(set) = gst_element_set() {
        return set.contains(element);
    }
    std::process::Command::new("gst-inspect-1.0")
        .arg(element)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// PATH lookup without forking the command: `--version` probes on
/// the startup path cost a process spawn (and, for gst-launch, a
/// full GStreamer registry load) just to answer "is it installed".
pub(crate) fn command_available(cmd: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if cmd.contains('/') {
        return std::fs::metadata(cmd)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        std::fs::metadata(dir.join(cmd))
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    })
}

#[derive(Debug, Clone)]
pub struct RecordAvailability {
    pub gst_launch: bool,
    pub pipewire_src: bool,
    pub encoder: Option<Encoder>,
    /// Human-readable list of what is missing (empty when usable).
    pub missing: Vec<String>,
}

impl RecordAvailability {
    pub fn usable(&self) -> bool {
        self.missing.is_empty()
    }
}

/// True when an NVIDIA GPU device node exists. nvh264enc can be
/// installed (plugins-bad) on machines with no NVIDIA GPU, where
/// it only fails at pipeline start; never prefer it blindly.
pub fn nvidia_gpu_present() -> bool {
    std::path::Path::new("/dev/nvidiactl").exists()
        || std::path::Path::new("/proc/driver/nvidia/version").exists()
}

/// All encoders whose elements exist, in auto preference order:
/// NVENC (dedicated encoder block on the gaming GPU; only when an
/// NVIDIA device is actually present) > VAAPI > x264 > openh264 >
/// vp9 > vp8.
pub fn available_encoders() -> Vec<Encoder> {
    let mut order = Vec::new();
    if nvidia_gpu_present() {
        order.push(Encoder::NvH264);
    }
    order.extend([
        Encoder::VaapiH264,
        Encoder::X264,
        Encoder::OpenH264,
        Encoder::Vp9,
        Encoder::Vp8,
    ]);
    order
        .into_iter()
        .filter(|enc| enc.required_elements().iter().all(|e| gst_element_available(e)))
        .collect()
}

/// Pick the encoder for a preference name (auto|nvenc|vaapi|x264).
/// A named preference that is unavailable falls back to auto order
/// rather than failing the recording.
pub fn pick_encoder(pref: &str, available: &[Encoder]) -> Option<Encoder> {
    let wanted = match pref {
        "nvenc" => Some(Encoder::NvH264),
        "vaapi" => Some(Encoder::VaapiH264),
        "x264" => Some(Encoder::X264),
        _ => None,
    };
    wanted
        .filter(|w| available.contains(w))
        .or_else(|| available.first().copied())
}

/// Probe gst-launch/pipewiresrc/encoders (auto preference).
pub fn detect_availability() -> RecordAvailability {
    detect_availability_pref("auto")
}

pub fn detect_availability_pref(pref: &str) -> RecordAvailability {
    let gst_launch = command_available("gst-launch-1.0");
    let mut missing = Vec::new();
    if !gst_launch {
        missing.push("gst-launch-1.0（gstreamer1.0-tools）".to_string());
        return RecordAvailability {
            gst_launch,
            pipewire_src: false,
            encoder: None,
            missing,
        };
    }
    let pipewire_src = gst_element_available("pipewiresrc");
    if !pipewire_src {
        missing.push("pipewiresrc（gstreamer1.0-pipewire）".to_string());
    }
    for element in ["videorate", "videoconvert", "queue", "filesink"] {
        if !gst_element_available(element) {
            missing.push(format!("{element}（gstreamer1.0-plugins-base）"));
        }
    }
    let encoder = pick_encoder(pref, &available_encoders());
    if encoder.is_none() {
        missing.push(
            "可用的影像編碼器（nvh264enc/vaapih264enc/x264enc/openh264enc/vp9enc/vp8enc，\
             見 gstreamer1.0-plugins-good / -bad / -ugly / vaapi）"
                .to_string(),
        );
    }
    RecordAvailability {
        gst_launch,
        pipewire_src,
        encoder,
        missing,
    }
}

// ---------------------------------------------------------------------------
// Audio source detection (system monitor + microphone via pulsesrc)
// ---------------------------------------------------------------------------

/// What the audio side of the system offers right now. Probed with
/// pactl (default sink/source names) and gst-inspect (elements).
#[derive(Debug, Clone)]
pub struct AudioAvailability {
    pub pactl: bool,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub pulsesrc: bool,
    /// First available AAC encoder for MP4 (avenc_aac preferred).
    pub aac_encoder: Option<&'static str>,
    pub opus_encoder: bool,
}

fn pactl_default(kind: &str) -> Option<String> {
    let out = std::process::Command::new("pactl")
        .arg(kind)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if valid_device_name(&name) {
        Some(name)
    } else {
        None
    }
}

pub fn detect_audio() -> AudioAvailability {
    let pactl = command_available("pactl");
    let (default_sink, default_source) = if pactl {
        (
            pactl_default("get-default-sink"),
            pactl_default("get-default-source"),
        )
    } else {
        (None, None)
    };
    let aac_encoder = ["avenc_aac", "fdkaacenc", "voaacenc"]
        .into_iter()
        .find(|e| gst_element_available(e));
    AudioAvailability {
        pactl,
        default_sink,
        default_source,
        pulsesrc: gst_element_available("pulsesrc"),
        aac_encoder,
        opus_encoder: gst_element_available("opusenc"),
    }
}

/// Resolve the requested audio sources into a concrete plan.
/// Anything missing (pactl, device, pulsesrc, encoder, mixer)
/// degrades that source away and reports why, so recording never
/// fails just because audio is unavailable; the caller surfaces
/// the reason in the capsule/terminal/notification.
pub fn resolve_audio_plan(
    want_system: bool,
    want_mic: bool,
    encoder: Encoder,
    avail: &AudioAvailability,
) -> (AudioPlan, Option<String>) {
    if !want_system && !want_mic {
        return (AudioPlan::silent(), None);
    }
    let mut problems: Vec<String> = Vec::new();
    if !avail.pactl {
        problems.push("找不到 pactl（pulseaudio-utils）".to_string());
    }
    if !avail.pulsesrc {
        problems.push("pulsesrc 不可用（gstreamer1.0-pulseaudio）".to_string());
    }
    for element in ["audioconvert", "audioresample"] {
        if !gst_element_available(element) {
            problems.push(format!("{element} 不可用（gstreamer1.0-plugins-base）"));
        }
    }
    let (encoder_element, parser_element) = if encoder.is_mp4() {
        match avail.aac_encoder {
            Some(enc) if gst_element_available("aacparse") => (enc, "aacparse"),
            _ => {
                problems.push("沒有 AAC 編碼器（gstreamer1.0-libav 提供 avenc_aac）".to_string());
                ("", "")
            }
        }
    } else if avail.opus_encoder && gst_element_available("opusparse") {
        ("opusenc", "opusparse")
    } else {
        problems.push("沒有 Opus 編碼器（gstreamer1.0-plugins-base）".to_string());
        ("", "")
    };
    let mut devices: Vec<String> = Vec::new();
    if want_system {
        match &avail.default_sink {
            Some(sink) => devices.push(format!("{sink}.monitor")),
            None => problems.push("讀不到預設輸出裝置（pactl get-default-sink）".to_string()),
        }
    }
    if want_mic {
        match &avail.default_source {
            Some(source) => devices.push(source.clone()),
            None => problems.push("讀不到預設麥克風（pactl get-default-source）".to_string()),
        }
    }
    if devices.len() > 1 && !gst_element_available("audiomixer") {
        problems.push("audiomixer 不可用，無法混音（gstreamer1.0-plugins-base）".to_string());
        devices.truncate(1);
    }
    if devices.is_empty() || encoder_element.is_empty() || !avail.pulsesrc {
        let reason = if problems.is_empty() {
            "音訊來源不可用".to_string()
        } else {
            problems.join("、")
        };
        return (AudioPlan::silent(), Some(reason));
    }
    let note = if problems.is_empty() {
        None
    } else {
        Some(problems.join("、"))
    };
    (
        AudioPlan {
            devices,
            encoder_element,
            parser_element,
        },
        note,
    )
}

// ---------------------------------------------------------------------------
// State file coordination (`rustshot record --stop`)
// ---------------------------------------------------------------------------

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
}

pub fn state_path() -> PathBuf {
    runtime_dir().join("rustshot-record.state")
}

/// Persistent recording log directory: ~/.local/state/rustshot/logs
/// (XDG_STATE_HOME aware). The old runtime-dir log vanished on
/// reboot and was overwritten every recording, so an 11 s cutoff
/// left nothing to diagnose from.
pub fn record_log_dir() -> PathBuf {
    if let Some(state) = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return state.join("rustshot").join("logs");
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return home.join(".local").join("state").join("rustshot").join("logs");
    }
    runtime_dir().join("rustshot-logs")
}

pub fn record_log_path(started_unix: u64) -> PathBuf {
    record_log_dir().join(format!("record-{started_unix}.log"))
}

/// Segment output name for supervisor restarts: part 1 is the
/// original file, later parts get -part2, -part3, ...
pub fn segment_output(base: &Path, part: u32) -> PathBuf {
    if part <= 1 {
        return base.to_path_buf();
    }
    let stem = base.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = base.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    base.with_file_name(format!("{stem}-part{part}.{ext}"))
}

/// Degradation ladder for supervisor restarts after an unexpected
/// gst exit: full plan, then silent (audio branch is the prime
/// suspect for killing the whole pipeline), then software x264
/// silent (VAAPI renegotiation is the next suspect).
pub fn restart_plans(encoder: Encoder, audio: &AudioPlan, x264_available: bool) -> Vec<(Encoder, AudioPlan)> {
    let fallbacks: &[Encoder] = if x264_available { &[Encoder::X264] } else { &[] };
    restart_plans_with(encoder, audio, fallbacks)
}

/// Degradation ladder: full plan -> silent same encoder -> each
/// fallback encoder silent. A hardware encoder that exists but
/// fails at runtime (NVENC without a usable CUDA context, VAAPI
/// renegotiation) must not end the recording.
pub fn restart_plans_with(
    encoder: Encoder,
    audio: &AudioPlan,
    fallbacks: &[Encoder],
) -> Vec<(Encoder, AudioPlan)> {
    let mut plans = vec![(encoder, audio.clone())];
    if audio.has_audio() {
        plans.push((encoder, AudioPlan::silent()));
    }
    for fb in fallbacks {
        if *fb != encoder && fb.is_mp4() == encoder.is_mp4() {
            plans.push((*fb, AudioPlan::silent()));
        }
    }
    plans
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordState {
    pub recorder_pid: u32,
    pub gst_pid: u32,
    pub output: PathBuf,
    pub started_unix: u64,
}

pub fn format_state(state: &RecordState) -> String {
    format!(
        "recorder_pid={}\ngst_pid={}\noutput={}\nstarted_unix={}\n",
        state.recorder_pid,
        state.gst_pid,
        state.output.display(),
        state.started_unix
    )
}

pub fn parse_state(content: &str) -> Option<RecordState> {
    let mut recorder_pid = None;
    let mut gst_pid = None;
    let mut output = None;
    let mut started_unix = 0;
    for line in content.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "recorder_pid" => recorder_pid = value.trim().parse().ok(),
            "gst_pid" => gst_pid = value.trim().parse().ok(),
            "output" => output = Some(PathBuf::from(value.trim())),
            "started_unix" => started_unix = value.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    Some(RecordState {
        recorder_pid: recorder_pid?,
        gst_pid: gst_pid?,
        output: output?,
        started_unix,
    })
}

/// Extract the process state character from /proc/<pid>/stat
/// content. The comm field (field 2) is parenthesized and may
/// itself contain spaces and parentheses, so the state is the
/// first token after the LAST ')'. None if unparsable.
fn proc_stat_state(content: &str) -> Option<char> {
    let close = content.rfind(')')?;
    content[close + 1..]
        .split_whitespace()
        .next()?
        .chars()
        .next()
}

/// True only if the process exists and is not a zombie. A zombie
/// (state Z) has already exited: it just has not been reaped by
/// its parent yet. kill(pid, 0) still succeeds for zombies, which
/// deadlocked 0.3.4: gst exited on SIGINT, became a zombie child
/// of the recorder (reaped only after the capsule window closes),
/// and every pid_alive check kept reporting it alive, so the
/// capsule never closed and the stop monitor escalated signals
/// against a corpse. /proc is therefore authoritative; kill(pid, 0)
/// remains only as a fallback when /proc is unreadable for a
/// reason other than the process being gone.
fn pid_alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(content) => match proc_stat_state(&content) {
            // Z = zombie (exited, unreaped); X/x = dead.
            Some('Z') | Some('X') | Some('x') => false,
            Some(_) => true,
            None => unsafe { libc::kill(pid as libc::pid_t, 0) == 0 },
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => unsafe { libc::kill(pid as libc::pid_t, 0) == 0 },
    }
}

/// Shared stop request between capsule button, tray icon, window
/// close, and the escalation monitor thread.
pub struct StopControl {
    requested: std::sync::atomic::AtomicBool,
    /// Signals sent so far: 0 none, 1 SIGINT, 2 SIGTERM, 3 SIGKILL.
    stage: std::sync::atomic::AtomicU8,
}

impl StopControl {
    pub fn new() -> Self {
        Self {
            requested: std::sync::atomic::AtomicBool::new(false),
            stage: std::sync::atomic::AtomicU8::new(0),
        }
    }
    pub fn request(&self) {
        self.requested
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn requested(&self) -> bool {
        self.requested.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn stage(&self) -> u8 {
        self.stage.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// True once SIGTERM/SIGKILL was needed: EOS finalization was
    /// not guaranteed, the file may be damaged.
    pub fn forced(&self) -> bool {
        self.stage() >= 2
    }
}

/// Shared capsule-visibility request: the tray menu asks for the
/// capsule back while it is auto-hidden (so it is not recorded).
pub struct CapsuleControl {
    show_requested: std::sync::atomic::AtomicBool,
}

impl CapsuleControl {
    pub fn new() -> Self {
        CapsuleControl {
            show_requested: std::sync::atomic::AtomicBool::new(false),
        }
    }
    pub fn request_show(&self) {
        self.show_requested
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn take_show_request(&self) -> bool {
        self.show_requested
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }
}

/// Pure escalation schedule: SIGINT at once (EOS flush with -e),
/// SIGTERM after 3 s, SIGKILL after 5 s total. Returns the signal
/// to send now and the new sent-count, or None.
pub fn signal_due(elapsed_secs: f64, sent: u8) -> Option<(i32, u8)> {
    const SCHEDULE: [(f64, i32); 3] = [
        (0.0, libc::SIGINT),
        (3.0, libc::SIGTERM),
        (5.0, libc::SIGKILL),
    ];
    let (at, sig) = *SCHEDULE.get(sent as usize)?;
    if elapsed_secs >= at {
        Some((sig, sent + 1))
    } else {
        None
    }
}

/// Monitor thread: once stop is requested, escalate signals until
/// gst exits. Guarantees the recorder never waits forever.
fn spawn_stop_monitor(
    current_pid: std::sync::Arc<std::sync::atomic::AtomicU32>,
    active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<StopControl>,
) {
    std::thread::spawn(move || {
        let mut stop_started: Option<Instant> = None;
        loop {
            if !active.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let gst_pid = current_pid.load(std::sync::atomic::Ordering::SeqCst);
            if stop.requested() {
                let started = *stop_started.get_or_insert_with(Instant::now);
                if let Some((sig, sent)) = signal_due(started.elapsed().as_secs_f64(), stop.stage())
                {
                    unsafe {
                        libc::kill(gst_pid as libc::pid_t, sig);
                    }
                    stop.stage.store(sent, std::sync::atomic::Ordering::SeqCst);
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// True when a recording is actually in progress (state file
/// present and its gst process alive). PrintScreen (bound to
/// `rustshot gui`) uses this to stop instead of screenshotting.
pub fn recording_active() -> bool {
    let Ok(content) = std::fs::read_to_string(state_path()) else {
        return false;
    };
    match parse_state(&content) {
        Some(state) => pid_alive(state.gst_pid),
        None => false,
    }
}

/// Stop a recording started elsewhere: SIGINT the gst-launch process so
/// it flushes EOS and finalizes the file; the recorder process then
/// cleans up and reports the saved path.
pub fn stop_recording() -> Result<String, String> {
    let content = std::fs::read_to_string(state_path())
        .map_err(|_| "目前沒有進行中的錄影（找不到狀態檔）".to_string())?;
    let state = parse_state(&content).ok_or("錄影狀態檔內容不正確")?;
    if !pid_alive(state.gst_pid) {
        let _ = std::fs::remove_file(state_path());
        return Err("錄影程序已不在執行，狀態檔已清除".to_string());
    }
    // Same escalation as the in-process monitor: SIGINT (EOS with
    // -e), SIGTERM at 3 s, SIGKILL at 5 s; report what it took.
    let started = Instant::now();
    let mut sent = 0u8;
    loop {
        if !pid_alive(state.gst_pid) {
            let how = match sent {
                0 | 1 => "已正常停止（EOS 收尾）",
                2 => "已停止（SIGTERM，檔案可能損壞）",
                _ => "已強制停止（SIGKILL，檔案可能損壞）",
            };
            return Ok(format!("{how}，檔案在 {}", state.output.display()));
        }
        if started.elapsed() > Duration::from_secs(8) {
            return Err(format!(
                "停止失敗：gst 程序 {} 仍在執行，請手動 kill {}",
                state.gst_pid, state.gst_pid
            ));
        }
        if let Some((sig, next)) = signal_due(started.elapsed().as_secs_f64(), sent) {
            let rc = unsafe { libc::kill(state.gst_pid as libc::pid_t, sig) };
            if rc != 0 && pid_alive(state.gst_pid) {
                return Err(format!(
                    "送出停止訊號失敗：{}",
                    std::io::Error::last_os_error()
                ));
            }
            sent = next;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------
// Portal ScreenCast session
// ---------------------------------------------------------------------------

struct PortalSession {
    conn: Connection,
    session_handle: String,
    node_id: u32,
    fd: OwnedFd,
    stream_size: Option<(u32, u32)>,
}

fn unique_token(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("rustshot_{tag}_{}_{nanos}", std::process::id())
}

/// Predicted Request object path for a handle_token, per the portal
/// spec: /org/freedesktop/portal/desktop/request/<sender>/<token>
/// where <sender> is the unique bus name without ':' and '.' -> '_'.
fn request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

/// Call a portal method that answers via Request::Response and wait
/// for the signal. Subscribes before calling so the response cannot
/// race past us.
fn portal_request<B>(
    conn: &Connection,
    method: &str,
    body: &B,
    token: &str,
) -> Result<HashMap<String, OwnedValue>, String>
where
    B: zbus::export::serde::ser::Serialize + zbus::zvariant::DynamicType,
{
    let unique = conn
        .unique_name()
        .ok_or("session D-Bus 沒有 unique name")?
        .to_string();
    let path = request_path(&unique, token);
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(REQUEST_IFACE)
        .map_err(|e| e.to_string())?
        .member("Response")
        .map_err(|e| e.to_string())?
        .path(path.as_str())
        .map_err(|e| e.to_string())?
        .build();
    let mut iter = MessageIterator::for_match_rule(rule, conn, Some(4))
        .map_err(|e| format!("訂閱 portal 回應失敗：{e}"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let msg = iter.next();
        let _ = tx.send(msg);
    });

    conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(SCREENCAST_IFACE),
        method,
        body,
    )
    .map_err(|e| format!("portal {method} 呼叫失敗：{e}"))?;

    let msg = rx
        .recv_timeout(Duration::from_secs(180))
        .map_err(|_| format!("等待 portal {method} 回應逾時"))?
        .ok_or_else(|| format!("portal {method} 回應串流結束"))?
        .map_err(|e| format!("portal {method} 回應錯誤：{e}"))?;
    let (response, results): (u32, HashMap<String, OwnedValue>) = msg
        .body()
        .deserialize()
        .map_err(|e| format!("portal {method} 回應解析失敗：{e}"))?;
    match response {
        0 => Ok(results),
        1 => Err("使用者取消了來源選擇".to_string()),
        _ => Err(format!("portal {method} 未成功（response={response}）")),
    }
}

fn available_cursor_modes(conn: &Connection) -> u32 {
    let Ok(reply) = conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(SCREENCAST_IFACE, "AvailableCursorModes"),
    ) else {
        return 0;
    };
    reply
        .body()
        .deserialize::<OwnedValue>()
        .ok()
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

/// Saved portal restore token: with persist_mode the KDE picker
/// appears once; later recordings restore the same source silently
/// instead of stealing focus from a fullscreen game every time.
fn restore_token_path() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("rustshot").join("screencast-restore-token")
}

fn load_restore_token() -> Option<String> {
    let token = std::fs::read_to_string(restore_token_path()).ok()?;
    let token = token.trim().to_string();
    (!token.is_empty()).then_some(token)
}

fn save_restore_token(token: &str) {
    let path = restore_token_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
}

fn open_portal_session(types: u32) -> Result<PortalSession, String> {
    let conn = Connection::session()
        .map_err(|e| format!("連不上 session D-Bus：{e}。請在圖形桌面登入後再執行。"))?;

    // CreateSession
    let token = unique_token("create");
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    let session_token = unique_token("session");
    options.insert("session_handle_token", Value::from(session_token.as_str()));
    let results = portal_request(&conn, "CreateSession", &(options,), &token)?;
    let session_handle: String = results
        .get("session_handle")
        .ok_or("CreateSession 回應缺 session_handle")?
        .clone()
        .try_into()
        .map_err(|_| "session_handle 型別不是字串".to_string())?;
    let session_path = ObjectPath::try_from(session_handle.as_str())
        .map_err(|e| format!("session_handle 不是有效 object path：{e}"))?;

    // SelectSources: embedded cursor when the backend offers it.
    let cursor_mode = if available_cursor_modes(&conn) & 2 != 0 {
        2
    } else {
        1
    };
    let token_select = unique_token("select");
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", Value::from(token_select.as_str()));
    options.insert("types", Value::U32(types));
    options.insert("multiple", Value::Bool(false));
    options.insert("cursor_mode", Value::U32(cursor_mode));
    // persist_mode=2: remember the source across sessions; the
    // restore_token from a previous Start skips the picker (and
    // its focus steal) entirely on later recordings.
    options.insert("persist_mode", Value::U32(2));
    if let Some(token) = load_restore_token() {
        options.insert("restore_token", Value::from(token.as_str()));
        portal_request(
            &conn,
            "SelectSources",
            &(session_path.clone(), options),
            &token_select,
        )?;
    } else {
        portal_request(
            &conn,
            "SelectSources",
            &(session_path.clone(), options),
            &token_select,
        )?;
    }
    // Start: picker appears only without a valid restore token.
    let token = unique_token("start");
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    let results = portal_request(&conn, "Start", &(session_path.clone(), "", options), &token)?;
    if let Some(token) = results
        .get("restore_token")
        .and_then(|v| String::try_from(v.clone()).ok())
    {
        save_restore_token(&token);
    }
    let streams_value = results
        .get("streams")
        .ok_or("Start 回應缺 streams")?
        .clone();
    let streams: Vec<(u32, HashMap<String, OwnedValue>)> = streams_value
        .try_into()
        .map_err(|_| "streams 型別不是 a(ua{sv})".to_string())?;
    let node_id = streams
        .first()
        .map(|(id, _)| *id)
        .ok_or("portal 沒有回傳任何串流")?;
    // Stream size (logical pixels) for the downscale cap; absent
    // on some backends, then recording stays native.
    let stream_size = streams.first().and_then(|(_, props)| {
        let v = props.get("size")?.clone();
        let (w, h): (i32, i32) = v.try_into().ok()?;
        (w > 0 && h > 0).then_some((w as u32, h as u32))
    });

    // OpenPipeWireRemote: direct reply with the fd.
    let empty: HashMap<&str, Value> = HashMap::new();
    let reply = conn
        .call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(SCREENCAST_IFACE),
            "OpenPipeWireRemote",
            &(session_path, empty),
        )
        .map_err(|e| format!("OpenPipeWireRemote 失敗：{e}"))?;
    let fd: OwnedFd = reply
        .body()
        .deserialize()
        .map_err(|e| format!("OpenPipeWireRemote 回應解析失敗：{e}"))?;

    Ok(PortalSession {
        conn,
        session_handle,
        node_id,
        fd,
        stream_size,
    })
}

impl PortalSession {
    fn close(&self) {
        if let Ok(path) = ObjectPath::try_from(self.session_handle.as_str()) {
            let _ = self.conn.call_method(
                Some(PORTAL_DEST),
                path,
                Some("org.freedesktop.portal.Session"),
                "Close",
                &(),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Recording driver + floating control window
// ---------------------------------------------------------------------------

struct ControlApp {
    active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    output: PathBuf,
    started: Instant,
    stopping: bool,
    stop: std::sync::Arc<StopControl>,
    gst_exited: bool,
    positioned: bool,
    has_audio: bool,
    /// Why audio degraded to silent, if it did (hover text).
    audio_note: Option<String>,
    capsule: std::sync::Arc<CapsuleControl>,
    visible: bool,
    /// Auto-hide deadline (default: 1s after start so the user sees
    /// recording began, then the capsule leaves the recording).
    hide_at: Option<Instant>,
    low_mode: bool,
}

impl eframe::App for ControlApp {
    fn update(&mut self, ctx: &eframe::egui::Context, _frame: &mut eframe::Frame) {
        use eframe::egui;
        if !self.active.load(std::sync::atomic::Ordering::SeqCst) {
            self.gst_exited = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // Tray menu can call the auto-hidden capsule back; it then
        // stays until the hide button is pressed.
        if self.capsule.take_show_request() {
            self.visible = true;
            self.hide_at = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        if self.visible && !self.stopping {
            if let Some(at) = self.hide_at {
                if Instant::now() >= at {
                    self.visible = false;
                    self.hide_at = None;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
            }
        }
        // Closing the control window means stop, not abandon.
        if ctx.input(|i| i.viewport().close_requested()) && !self.stopping {
            self.stop();
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        // Best-effort corner placement: ask for the bottom-right corner
        // once the monitor size is known. Wayland compositors may ignore
        // client position requests; the capsule is draggable either way.
        if !self.positioned {
            if let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) {
                let size = egui::vec2(CAPSULE_W, CAPSULE_H);
                let pos = egui::pos2(
                    (monitor.x - size.x - 16.0).max(0.0),
                    (monitor.y - size.y - 16.0).max(0.0),
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
                self.positioned = true;
            }
        }
        let elapsed = self.started.elapsed().as_secs();
        // Small translucent capsule: red dot + timer + stop on the first
        // row, full save path (small, hover for the whole string) below.
        let frame = egui::Frame::new()
            .fill(egui::Color32::from_rgba_unmultiplied(16, 19, 27, 222))
            .stroke(egui::Stroke::new(
                1.0_f32,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 36),
            ))
            .corner_radius(18.0)
            .inner_margin(egui::Margin::symmetric(12, 7));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(egui::Color32::TRANSPARENT))
            .show(ctx, |ui| {
                // Register the drag area FIRST: egui hit-tests the
                // last-added widget on top, so the stop button added
                // below wins its own clicks. (Registering drag after
                // the button covered it and swallowed stop clicks.)
                let drag = ui.interact(
                    ui.max_rect(),
                    egui::Id::new("record-capsule-drag"),
                    egui::Sense::drag(),
                );
                if drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                let _inner = frame.show(ui, |ui| {
                    ui.set_width(CAPSULE_W - 24.0);
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                        let blink = (elapsed % 2) == 0;
                        let color = if blink {
                            egui::Color32::from_rgb(255, 59, 48)
                        } else {
                            egui::Color32::from_rgb(120, 30, 26)
                        };
                        ui.painter().circle_filled(rect.center(), 5.0, color);
                        ui.label(
                            egui::RichText::new(format!("{:02}:{:02}", elapsed / 60, elapsed % 60))
                                .size(14.0)
                                .monospace()
                                .color(egui::Color32::WHITE),
                        );
                        let label = if self.low_mode {
                            // Live size + countdown for Discord cap.
                            let size = std::fs::metadata(&self.output).map(|m| m.len()).unwrap_or(0);
                            let left = crate::config::LOW_MODE_SECONDS.saturating_sub(elapsed);
                            if self.has_audio { format!("Discord 低錄影 {left}s · {:.1}/20 MB", size as f64/1e6) } else { format!("Discord 低錄影（無聲）{left}s · {:.1}/20 MB", size as f64/1e6) }
                        } else if self.has_audio {
                            "錄影中".to_string()
                        } else {
                            "錄影中（無聲）".to_string()
                        };
                        let resp = ui.label(
                            egui::RichText::new(&label)
                                .size(11.0)
                                .color(egui::Color32::from_rgb(170, 178, 192)),
                        );
                        if let Some(note) = &self.audio_note {
                            resp.on_hover_text(format!("聲音降級為無聲：{note}"));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = if self.stopping {
                                match self.stop.stage() {
                                    0 | 1 => "停止中…",
                                    _ => "強制停止中…",
                                }
                            } else {
                                "■ 停止"
                            };
                            let btn = egui::Button::new(
                                egui::RichText::new(label)
                                    .size(12.0)
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(egui::Color32::from_rgb(198, 40, 49))
                            .corner_radius(10.0);
                            if ui.add_enabled(!self.stopping, btn).clicked() {
                                self.stop();
                            }
                            // Hide so the capsule is not recorded;
                            // tray menu brings it back.
                            let hide = egui::Button::new(
                                egui::RichText::new("隱藏")
                                    .size(12.0)
                                    .color(egui::Color32::from_rgb(200, 208, 220)),
                            )
                            .fill(egui::Color32::from_rgba_unmultiplied(255, 255, 255, 24))
                            .corner_radius(10.0);
                            if ui.add_enabled(!self.stopping, hide).clicked() {
                                self.visible = false;
                                self.hide_at = None;
                                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                            }
                        });
                    });
                    let path = self.output.display().to_string();
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&path)
                                .size(10.5)
                                .color(egui::Color32::from_rgb(150, 160, 176)),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&path);
                });
            });
        // Timer/blink granularity is 1 s: repaint on the second
        // boundary instead of a fixed 250 ms poll (4x fewer
        // wakeups/GPU frames while the capsule is visible; hidden
        // stays 1 s so show/stop state is still picked up).
        let repaint_ms = if self.visible {
            1000 - (self.started.elapsed().as_millis() % 1000) as u64 + 20
        } else {
            1000
        };
        ctx.request_repaint_after(Duration::from_millis(repaint_ms));
    }
}

const CAPSULE_W: f32 = 372.0;
const CAPSULE_H: f32 = 58.0;

impl ControlApp {
    fn stop(&mut self) {
        self.stopping = true;
        self.stop.request();
    }
}

/// Arguments for the "recording finished" notification. With actions,
/// notify-send waits and prints the chosen action id to stdout; the
/// detached helper below handles the click so the recorder can exit.
fn notify_args(output: &Path, size: u64, with_actions: bool, has_audio: bool) -> Vec<String> {
    let body = format!(
        "{}\n{:.1} MB・{}",
        output.display(),
        size as f64 / 1_000_000.0,
        if has_audio {
            "含聲音"
        } else {
            "只有影像，沒有聲音"
        }
    );
    let mut args = vec![
        "--app-name=rustshot".to_string(),
        "--icon=rustshot".to_string(),
        "--expire-time=30000".to_string(),
    ];
    if with_actions {
        args.push("--action=open-folder=開啟資料夾".to_string());
        args.push("--action=play=播放影片".to_string());
    }
    args.push("rustshot 錄影完成".to_string());
    args.push(body);
    args
}

/// Does this notify-send build support --action? (libnotify >= 0.7.10
/// does; older builds would error out and show nothing.)
fn notify_send_supports_actions() -> bool {
    std::process::Command::new("notify-send")
        .arg("--help")
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout).contains("--action")
                || String::from_utf8_lossy(&o.stderr).contains("--action")
        })
        .unwrap_or(false)
}

/// Detached helper (`rustshot __notify-recording <path> <bytes>`):
/// shows the finished notification and opens the folder or the video
/// when the user clicks an action. Runs detached so the recorder
/// process itself exits right after EOS.
pub fn run_notify_helper(output: &Path, size: u64, has_audio: bool) {
    let with_actions = notify_send_supports_actions();
    let result = std::process::Command::new("notify-send")
        .args(notify_args(output, size, with_actions, has_audio))
        .output();
    if let Ok(out) = result {
        match String::from_utf8_lossy(&out.stdout).trim() {
            "open-folder" => {
                if let Some(dir) = output.parent() {
                    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
                }
            }
            "play" => {
                let _ = std::process::Command::new("xdg-open").arg(output).spawn();
            }
            _ => {}
        }
    }
}

/// Spawn the detached notification helper; fall back to a plain
/// notification with the full path if re-exec fails.
fn notify_recording_done(output: &Path, size: u64, has_audio: bool) {
    let spawned = std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe)
            .arg("__notify-recording")
            .arg(output)
            .arg(size.to_string())
            .arg(if has_audio { "1" } else { "0" })
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    });
    if spawned.is_err() {
        let _ = std::process::Command::new("notify-send")
            .args(notify_args(output, size, false, has_audio))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Per-recording options resolved from config + CLI overrides.
#[derive(Debug, Clone, Copy)]
pub struct RecordOptions {
    pub types: u32,
    pub system_audio: bool,
    pub microphone: bool,
    /// Keep the control capsule visible for the whole recording.
    /// Default off: it auto-hides after 1s so it is not recorded;
    /// the tray icon remains for stopping.
    pub show_capsule: bool,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Quality preset name (low|balanced|high|ultra).
    pub quality: &'static str,
    /// 0 = native; 1080/720 = recorded-height cap.
    pub max_height: u32,
    /// Encoder preference: auto|nvenc|vaapi|x264.
    pub encoder_pref: &'static str,
    /// Discord low mode: auto-stop at 5 s / 20 MB (see config).
    pub low_mode: bool,
}

/// Record one portal-selected source until stopped (capsule button,
/// tray icon, window close, or `rustshot record --stop`).

/// Spawn one gst-launch attempt, appending to the persistent log
/// with a header naming the encoder actually chosen (VAAPI vs
/// software fallback is the first perf question) and audio plan.
fn spawn_gst(
    encoder: Encoder,
    fd: i32,
    node_id: u32,
    output: &Path,
    audio: &AudioPlan,
    log_path: &Path,
    part: u32,
    fps: u32,
    bitrate_kbps: u32,
    quality: &str,
    target: Option<(u32, u32)>,
) -> Result<std::process::Child, String> {
    use std::io::Write;
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| format!("無法開啟錄影 log {}：{e}", log_path.display()))?;
    let _ = writeln!(
        log,
        "=== rustshot record part={part} encoder={} fps={fps} bitrate_kbps={bitrate_kbps} quality={quality} target={target:?} audio={:?} output={} unix={} ===",
        encoder.element(),
        audio.devices,
        output.display(),
        crate::update::now_unix()
    );
    let log_err = log.try_clone().map_err(|e| e.to_string())?;
    let args = pipeline_args_scaled(encoder, fd, node_id, output, audio, fps, bitrate_kbps, quality, target);
    let mut cmd = std::process::Command::new("gst-launch-1.0");
    // Encoding must yield to the game: nice +10 in the child.
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            // Idle IO class: recording writes yield to game loads.
            libc::syscall(libc::SYS_ioprio_set, 1i64, 0i64, (3i64 << 13) | 7);
            Ok(())
        });
    }
    cmd.args(&args)
        // Warnings/errors only by default: the old INFO-level
        // pipewiresrc/pulsesrc debug wrote continuously to the log
        // file during gameplay (CPU + IO for diagnostics nobody
        // reads unless recording broke). Set GST_DEBUG in the
        // environment to get the verbose log back.
        .env(
            "GST_DEBUG",
            std::env::var("GST_DEBUG").unwrap_or_else(|_| "default:2".to_string()),
        )
        .stdout(log)
        .stderr(log_err)
        .spawn()
        .map_err(|e| format!("啟動 gst-launch-1.0 失敗：{e}"))
}

pub fn run_record(opts: RecordOptions) -> Result<PathBuf, String> {
    let types = opts.types;
    let availability = detect_availability_pref(opts.encoder_pref);
    if !availability.usable() {
        return Err(format!(
            "錄影缺少必要元件：{}。請安裝後再試（deb 版會自動拉入相依套件）。",
            availability.missing.join("、")
        ));
    }
    let encoder = availability.encoder.unwrap();
    let audio_avail = detect_audio();
    let (audio_plan, audio_note) =
        resolve_audio_plan(opts.system_audio, opts.microphone, encoder, &audio_avail);
    let has_audio = audio_plan.has_audio();
    if let Some(note) = &audio_note {
        eprintln!("rustshot: 聲音部分降級（{note}），錄影繼續。");
    }
    if let Ok(content) = std::fs::read_to_string(state_path()) {
        if let Some(state) = parse_state(&content) {
            if pid_alive(state.gst_pid) {
                return Err(format!(
                    "已經在錄影中（{}），先用 rustshot record --stop 停止",
                    state.output.display()
                ));
            }
        }
    }

    let session = open_portal_session(types)?;

    let dir = crate::savepath::default_record_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("無法建立錄影目錄 {}：{e}", dir.display()))?;
    let output = dir.join(crate::savepath::default_record_filename(
        encoder.extension(),
    ));

    // gst-launch must inherit the PipeWire remote fd: clear CLOEXEC.
    let raw_fd = session.fd.as_raw_fd();
    unsafe {
        let flags = libc::fcntl(raw_fd, libc::F_GETFD);
        if flags >= 0 {
            libc::fcntl(raw_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
        }
    }

    let started_unix = crate::update::now_unix();
    let log_dir = record_log_dir();
    std::fs::create_dir_all(&log_dir)
        .map_err(|e| format!("無法建立 log 目錄 {}：{e}", log_dir.display()))?;
    let log_path = record_log_path(started_unix);
    let fallbacks = available_encoders();
    let plans = restart_plans_with(encoder, &audio_plan, &fallbacks);
    let target = scaled_dims(session.stream_size, opts.max_height);
    if opts.fps > 60 {
        eprintln!(
            "rustshot: 錄影 {} fps 已向 compositor 請求（max-framerate）；實際幀率上限取決於螢幕更新率、compositor 與編碼器，螢幕只有 60Hz 時檔案就是 60fps。",
            opts.fps
        );
    }
    let child = spawn_gst(encoder, raw_fd, session.node_id, &output, &audio_plan, &log_path, 1, opts.fps, opts.bitrate_kbps, opts.quality, target)?;
    let gst_pid = child.id();
    let stop = std::sync::Arc::new(StopControl::new());
    let current_pid = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(gst_pid));
    let active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    spawn_stop_monitor(current_pid.clone(), active.clone(), stop.clone());
    if opts.low_mode {
        // Discord low mode watchdog: stop at 5 s, or earlier if the
        // file somehow approaches 20 MB (encoder VBR overshoot) so
        // the finalized file stays uploadable. Bitrate is already
        // capped at 10 Mbps, so this is a safety net, not the norm.
        let stop = stop.clone();
        let active = active.clone();
        let out = output.clone();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(200));
                if !active.load(std::sync::atomic::Ordering::SeqCst) || stop.requested() { break; }
                let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                if t0.elapsed() >= Duration::from_secs(crate::config::LOW_MODE_SECONDS)
                    || size >= crate::config::LOW_MODE_MAX_BYTES - 1_000_000 {
                    eprintln!("rustshot: Discord 低錄影模式自動停止（{:.1}s，{:.1} MB）", t0.elapsed().as_secs_f64(), size as f64 / 1e6);
                    stop.request();
                    break;
                }
            }
        });
    }
    // Supervisor: gst exiting without a stop request (audio branch
    // error, VAAPI renegotiation, PipeWire stream death — the 11 s
    // cutoff) restarts degraded into a new segment instead of
    // ending the recording. Portal session/fd stay valid.
    let outputs = std::sync::Arc::new(std::sync::Mutex::new(vec![output.clone()]));
    let (done_tx, done_rx) = std::sync::mpsc::channel::<i32>();
    {
        let stop = stop.clone();
        let current_pid = current_pid.clone();
        let active = active.clone();
        let outputs = outputs.clone();
        let log_path = log_path.clone();
        let base_output = output.clone();
        let node_id = session.node_id;
        let fps = opts.fps;
        let bitrate_kbps = opts.bitrate_kbps;
        let quality = opts.quality;
        std::thread::spawn(move || {
            let mut child = child;
            let mut part = 1u32;
            let code = loop {
                let status = child.wait();
                let code = status.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
                if stop.requested() || part as usize >= plans.len() {
                    break code;
                }
                part += 1;
                let (enc, audio) = &plans[(part - 1) as usize];
                let seg = segment_output(&base_output, part);
                eprintln!(
                    "rustshot: gst 意外退出（exit {code}），降級續錄 part{part}（{}，audio={}）：{}",
                    enc.element(),
                    audio.has_audio(),
                    seg.display()
                );
                let _ = std::process::Command::new("notify-send")
                    .args([
                        "--app-name=rustshot",
                        "--icon=rustshot",
                        "rustshot 錄影中斷，已自動續錄",
                        &format!("第 {part} 段：{}\nlog：{}", seg.display(), log_path.display()),
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
                std::thread::sleep(Duration::from_millis(500));
                if stop.requested() {
                    break code;
                }
                match spawn_gst(*enc, raw_fd, node_id, &seg, audio, &log_path, part, fps, bitrate_kbps, quality, target) {
                    Ok(next) => {
                        current_pid.store(next.id(), std::sync::atomic::Ordering::SeqCst);
                        if let Ok(mut list) = outputs.lock() {
                            list.push(seg.clone());
                        }
                        let state = RecordState {
                            recorder_pid: std::process::id(),
                            gst_pid: next.id(),
                            output: seg,
                            started_unix,
                        };
                        let _ = std::fs::write(state_path(), format_state(&state));
                        child = next;
                    }
                    Err(e) => {
                        eprintln!("rustshot: 續錄啟動失敗：{e}");
                        break code;
                    }
                }
            };
            active.store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = done_tx.send(code);
        });
    }
    // Confirm gst opened the output (filesink creates it on first
    // buffer); if every attempt died, fail fast with the log tail.
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if output.exists() {
                break;
            }
            if !active.load(std::sync::atomic::Ordering::SeqCst) {
                let tail = std::fs::read_to_string(&log_path)
                    .unwrap_or_default()
                    .lines()
                    .rev()
                    .take(8)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(format!(
                    "錄影啟動失敗，沒有建立輸出檔 {}。log：{}\n{tail}",
                    output.display(),
                    log_path.display()
                ));
            }
            if Instant::now() >= deadline {
                eprintln!("rustshot: 警告，輸出檔尚未建立（{}），繼續等待串流…", output.display());
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    let state = RecordState {
        recorder_pid: std::process::id(),
        gst_pid,
        output: output.clone(),
        started_unix,
    };
    let _ = std::fs::write(state_path(), format_state(&state));
    println!(
        "錄影中（{}）：{} — 停止：系統匣圖示、膠囊按鈕或 rustshot record --stop",
        if has_audio {
            "含聲音"
        } else {
            "只有影像，沒有聲音"
        },
        output.display()
    );
    println!("log: {}", log_path.display());

    // Floating control window; returns when gst exits.
    let started = Instant::now();
    // System-tray icon for the recording duration (left click or
    // right-click menu stops); dropped at the end of run_record.
    let capsule = std::sync::Arc::new(CapsuleControl::new());
    let _tray = crate::tray::spawn(
        output.clone(),
        started,
        stop.clone(),
        capsule.clone(),
        has_audio,
    );
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Rustshot 錄影中")
            .with_app_id("rustshot")
            .with_inner_size([CAPSULE_W, CAPSULE_H])
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_resizable(false)
            // Never steal focus from the game, and never enter the
            // recording: Wayland monitor capture (portal/PipeWire)
            // has NO per-window exclusion, so the only honest way
            // to keep the capsule out of the file is to not show
            // it. Only an explicit --capsule shows it (and then it
            // IS recorded; the tray menu says so too).
            .with_active(false)
            .with_visible(opts.show_capsule),
        ..Default::default()
    };
    let app_output = output.clone();
    let app_active = active.clone();
    let watch_active = active.clone();
    let app_stop = stop.clone();
    let app_capsule = capsule.clone();
    // No auto-show/auto-hide dance: hidden from the first frame.
    let hide_at: Option<Instant> = None;
    let window_result = eframe::run_native(
        "rustshot",
        options,
        Box::new(move |cc| {
            crate::overlay::apply_cjk_font(&cc.egui_ctx);
            // Watcher thread: a hidden capsule may stop receiving
            // frames, so showing it again (tray menu) and closing it
            // when gst exits cannot rely on update() alone. egui
            // Context viewport commands are thread-safe.
            let ctx = cc.egui_ctx.clone();
            let watch_capsule = app_capsule.clone();
            std::thread::spawn(move || loop {
                if !watch_active.load(std::sync::atomic::Ordering::SeqCst) {
                    ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
                    ctx.request_repaint();
                    break;
                }
                if watch_capsule.take_show_request() {
                    // Re-arm for update() to sync its visible flag.
                    watch_capsule.request_show();
                    ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(true));
                    ctx.request_repaint();
                    std::thread::sleep(Duration::from_millis(300));
                }
                std::thread::sleep(Duration::from_millis(250));
            });
            Ok(Box::new(ControlApp {
                active: app_active,
                output: app_output,
                started,
                stopping: false,
                stop: app_stop,
                gst_exited: false,
                positioned: false,
                has_audio,
                audio_note,
                capsule: app_capsule,
                visible: opts.show_capsule,
                hide_at,
                low_mode: opts.low_mode,
            }))
        }),
    );
    if let Err(e) = window_result {
        // No control window (e.g. display gone): still stop cleanly.
        eprintln!("rustshot: 控制窗啟動失敗（{e}），停止錄影中…");
        stop.request();
    }

    // Supervisor owns gst; if the window closed while recording
    // is still active that means stop, otherwise it already ended.
    if active.load(std::sync::atomic::Ordering::SeqCst) && !stop.requested() {
        stop.request();
    }
    let status_code = done_rx.recv_timeout(Duration::from_secs(10)).unwrap_or(-1);
    let status = status_code;
    let forced = stop.forced();
    let _ = std::fs::remove_file(state_path());
    session.close();

    // child.wait() above means gst got SIGINT, pushed EOS, and exited:
    // the file is finalized. Verify it really landed on disk before
    // telling the user it saved.
    let segment_files = outputs.lock().map(|l| l.clone()).unwrap_or_else(|_| vec![output.clone()]);
    let size: u64 = segment_files.iter().map(|f| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0)).sum();
    if size == 0 {
        let tail = std::fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .rev()
            .take(5)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        let msg = format!(
            "錄影失敗（gst exit {}），沒有產出檔案（{}）。log：{}\nlog 尾段：\n{tail}",
            status,
            output.display(),
            log_path.display()
        );
        let _ = std::process::Command::new("notify-send")
            .args([
                "--app-name=rustshot",
                "--icon=rustshot",
                "--urgency=critical",
                "rustshot 錄影失敗",
                &msg,
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        return Err(msg);
    }
    println!("saved: {} ({} bytes, {} segment(s)) log: {}", output.display(), size, segment_files.len(), log_path.display());
    if forced {
        eprintln!(
            "rustshot: 錄影被強制停止，檔案可能損壞：{}",
            output.display()
        );
        let _ = std::process::Command::new("notify-send")
            .args([
                "--app-name=rustshot",
                "--icon=rustshot",
                "--urgency=critical",
                "rustshot 錄影已強制停止",
                &format!("{}\nEOS 收尾未完成，檔案可能無法播放", output.display()),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    } else {
        notify_recording_done(&output, size, has_audio);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gst_inspect_list_parsing() {
        let text = "coreelements:  queue: Queue\ncoreelements:  filesink: File Sink\nvaapi:  vaapih264enc: VAAPI H264 encoder\nTotal count: 3 plugins, 3 features\n";
        let set = parse_gst_inspect_list(text);
        assert!(set.contains("queue"));
        assert!(set.contains("filesink"));
        assert!(set.contains("vaapih264enc"));
        assert!(!set.contains("coreelements"));
        assert!(parse_gst_inspect_list("").is_empty());
    }

    #[test]
    fn x264_threads_capped() {
        let out = PathBuf::from("/tmp/out.mp4");
        let args = pipeline_args(Encoder::X264, 7, 42, &out, &AudioPlan::silent(), 30, 20000, "high");
        assert!(args.iter().any(|a| a == "threads=4"), "{args:?}");
    }

    #[test]
    fn pipeline_shape_per_encoder() {
        let out = PathBuf::from("/tmp/out.mp4");
        let args = pipeline_args(Encoder::X264, 7, 42, &out, &AudioPlan::silent(), 30, 6000, "high");
        assert_eq!(
            args[0], "-e",
            "EOS-on-shutdown is required for mp4 finalization"
        );
        assert_eq!(args[1], "mp4mux");
        assert!(args.contains(&"name=mux".to_string()));
        assert!(args.contains(&"pipewiresrc".to_string()));
        assert!(!args.contains(&"pulsesrc".to_string()));
        assert!(args.contains(&"fd=7".to_string()));
        assert!(args.contains(&"path=42".to_string()));
        assert!(args.contains(&"video/x-raw,framerate=30/1".to_string()));
        assert!(args.contains(&"x264enc".to_string()));
        assert!(args.contains(&"mp4mux".to_string()));
        assert!(args.contains(&"fragment-duration=1000".to_string()));
        assert!(args.contains(&"location=/tmp/out.mp4".to_string()));
        assert_eq!(args.last().unwrap(), "mux.");

        let args = pipeline_args(
            Encoder::Vp9,
            3,
            9,
            &PathBuf::from("/tmp/out.webm"),
            &AudioPlan::silent(),
            30,
            6000,
            "high",
        );
        assert!(args.contains(&"vp9enc".to_string()));
        assert!(args.contains(&"webmmux".to_string()));
        assert_eq!(Encoder::Vp9.extension(), "webm");
        assert_eq!(Encoder::VaapiH264.extension(), "mp4");
        // VAAPI path must not run a CPU videoconvert before upload.
        let vaapi = pipeline_args(Encoder::VaapiH264, 7, 42, &out, &AudioPlan::silent(), 30, 6000, "high");
        assert!(!vaapi.contains(&"videoconvert".to_string()));
        assert!(vaapi.contains(&"vaapipostproc".to_string()));
        assert!(vaapi.contains(&"rate-control=vbr".to_string()));
        assert!(vaapi.contains(&"keyframe-period=60".to_string()), "2s GOP at 30fps");
        assert!(vaapi.contains(&"format=nv12".to_string()));
        let x264 = pipeline_args(Encoder::X264, 7, 42, &out, &AudioPlan::silent(), 30, 20000, "high");
        assert!(x264.contains(&"speed-preset=veryfast".to_string()), "high quality x264 preset");
        assert!(x264.contains(&"bitrate=20000".to_string()));
        assert!(args.contains(&"videoconvert".to_string()));
    }

    #[test]
    fn audio_pipeline_variants() {
        let out = PathBuf::from("/tmp/out.mp4");
        let system = AudioPlan {
            devices: vec!["alsa_output.pci.analog-stereo.monitor".to_string()],
            encoder_element: "avenc_aac",
            parser_element: "aacparse",
        };
        let args = pipeline_args(Encoder::X264, 7, 42, &out, &system, 30, 6000, "high");
        assert!(args.contains(&"pulsesrc".to_string()));
        assert!(args.contains(&"device=alsa_output.pci.analog-stereo.monitor".to_string()));
        assert!(args.contains(&"avenc_aac".to_string()));
        assert!(args.contains(&"aacparse".to_string()));
        assert!(args.contains(&"audio/x-raw,rate=48000,channels=2".to_string()));
        assert!(!args.contains(&"audiomixer".to_string()));
        // Video and audio both link into the named muxer.
        assert_eq!(args.iter().filter(|a| *a == "mux.").count(), 2);

        let mic_only = AudioPlan {
            devices: vec!["alsa_input.pci.analog-stereo".to_string()],
            encoder_element: "avenc_aac",
            parser_element: "aacparse",
        };
        let args = pipeline_args(Encoder::X264, 7, 42, &out, &mic_only, 30, 6000, "high");
        assert!(args.contains(&"device=alsa_input.pci.analog-stereo".to_string()));
        assert_eq!(args.iter().filter(|a| *a == "pulsesrc").count(), 1);

        let both = AudioPlan {
            devices: vec!["sink.monitor".to_string(), "mic".to_string()],
            encoder_element: "opusenc",
            parser_element: "opusparse",
        };
        let args = pipeline_args(Encoder::Vp9, 7, 42, &PathBuf::from("/tmp/out.webm"), &both, 30, 6000, "high");
        assert_eq!(args.iter().filter(|a| *a == "pulsesrc").count(), 2);
        assert!(args.contains(&"audiomixer".to_string()));
        assert!(args.contains(&"name=amix".to_string()));
        assert_eq!(args.iter().filter(|a| *a == "amix.").count(), 2);
        assert!(args.contains(&"opusenc".to_string()));
        assert!(args.contains(&"webmmux".to_string()));
    }

    #[test]
    fn segment_and_restart_ladder() {
        let base = PathBuf::from("/tmp/rec.mp4");
        assert_eq!(segment_output(&base, 1), base);
        assert_eq!(segment_output(&base, 2), PathBuf::from("/tmp/rec-part2.mp4"));
        let audio = AudioPlan { devices: vec!["sink.monitor".into()], encoder_element: "avenc_aac", parser_element: "aacparse" };
        let plans = restart_plans(Encoder::VaapiH264, &audio, true);
        assert_eq!(plans.len(), 3);
        assert!(plans[0].1.has_audio());
        assert!(!plans[1].1.has_audio());
        assert_eq!(plans[2].0, Encoder::X264);
        assert_eq!(restart_plans(Encoder::X264, &AudioPlan::silent(), true).len(), 1);
    }

    #[test]
    fn source_caps_request_max_framerate_and_queues_never_block() {
        let out = PathBuf::from("/tmp/out.mp4");
        for fps in [30, 60, 120] {
            let args = pipeline_args(Encoder::VaapiH264, 7, 42, &out, &AudioPlan::silent(), fps, 20000, "high");
            // Compositor pacing request + bare fallback structure.
            assert!(
                args.contains(&format!("caps=video/x-raw,max-framerate={fps}/1;video/x-raw")),
                "{args:?}"
            );
            assert!(args.contains(&format!("video/x-raw,framerate={fps}/1")));
            // Raw queue must not use the 10MiB default byte cap
            // (below one 1440p frame) and must drop, not block.
            assert!(args.contains(&"max-size-bytes=0".to_string()));
            assert!(args.contains(&"leaky=downstream".to_string()));
            assert!(args.contains(&"max-buffers=4".to_string()));
        }
        // 120 fps GOP stays 2 seconds.
        let args = pipeline_args(Encoder::VaapiH264, 7, 42, &out, &AudioPlan::silent(), 120, 40000, "high");
        assert!(args.contains(&"keyframe-period=240".to_string()));
        assert!(args.contains(&"max-bframes=0".to_string()));
    }

    #[test]
    fn nvenc_segment_and_encoder_pick() {
        let out = PathBuf::from("/tmp/out.mp4");
        let args = pipeline_args(Encoder::NvH264, 7, 42, &out, &AudioPlan::silent(), 120, 40000, "high");
        assert!(args.contains(&"nvh264enc".to_string()));
        assert!(args.contains(&"bitrate=40000000".to_string()));
        assert!(args.contains(&"gop-size=240".to_string()));
        assert_eq!(Encoder::NvH264.extension(), "mp4");
        let avail = vec![Encoder::NvH264, Encoder::VaapiH264, Encoder::X264];
        assert_eq!(pick_encoder("auto", &avail), Some(Encoder::NvH264));
        assert_eq!(pick_encoder("vaapi", &avail), Some(Encoder::VaapiH264));
        assert_eq!(pick_encoder("x264", &avail), Some(Encoder::X264));
        // Unavailable preference falls back instead of failing.
        assert_eq!(pick_encoder("nvenc", &[Encoder::X264]), Some(Encoder::X264));
        assert_eq!(pick_encoder("auto", &[]), None);
        // Ladder: full -> silent -> fallback encoders silent.
        let audio = AudioPlan { devices: vec!["sink.monitor".into()], encoder_element: "avenc_aac", parser_element: "aacparse" };
        let plans = restart_plans_with(Encoder::NvH264, &audio, &avail);
        assert_eq!(plans.len(), 4);
        assert_eq!(plans[2].0, Encoder::VaapiH264);
        assert_eq!(plans[3].0, Encoder::X264);
    }

    #[test]
    fn downscale_dims_even_and_never_upscale() {
        assert_eq!(scaled_dims(Some((2560, 1440)), 1080), Some((1920, 1080)));
        assert_eq!(scaled_dims(Some((2560, 1440)), 720), Some((1280, 720)));
        assert_eq!(scaled_dims(Some((1920, 1080)), 1080), None);
        assert_eq!(scaled_dims(Some((2560, 1440)), 0), None);
        assert_eq!(scaled_dims(None, 720), None);
        // VAAPI scales on GPU via vaapipostproc props, no videoscale.
        let out = PathBuf::from("/tmp/out.mp4");
        let args = pipeline_args_scaled(Encoder::VaapiH264, 7, 42, &out, &AudioPlan::silent(), 60, 20000, "high", Some((1920, 1080)));
        assert!(args.contains(&"width=1920".to_string()), "{args:?}");
        assert!(args.contains(&"height=1080".to_string()));
        assert!(!args.contains(&"videoscale".to_string()));
        let args = pipeline_args_scaled(Encoder::X264, 7, 42, &out, &AudioPlan::silent(), 60, 20000, "high", Some((1920, 1080)));
        assert!(args.contains(&"videoscale".to_string()));
        assert!(args.contains(&"video/x-raw,width=1920,height=1080".to_string()));
    }

    #[test]
    fn device_name_validation_blocks_injection() {
        assert!(valid_device_name(
            "alsa_output.pci-0000_00_1f.3.analog-stereo"
        ));
        assert!(valid_device_name("alsa_output.x.monitor"));
        assert!(valid_device_name("bluez_output.AA_BB_CC"));
        assert!(!valid_device_name(""));
        assert!(!valid_device_name("sink ! filesink location=/tmp/x"));
        assert!(!valid_device_name("sink.monitor ! queue"));
        assert!(!valid_device_name("a=b"));
        assert!(!valid_device_name("a b"));
        assert!(!valid_device_name("a/b"));
        assert!(!valid_device_name("a'b"));
        assert!(!valid_device_name(&"a".repeat(257)));
    }

    #[test]
    fn stop_escalation_schedule() {
        assert_eq!(signal_due(0.0, 0), Some((libc::SIGINT, 1)));
        assert_eq!(signal_due(2.9, 1), None);
        assert_eq!(signal_due(3.0, 1), Some((libc::SIGTERM, 2)));
        assert_eq!(signal_due(4.9, 2), None);
        assert_eq!(signal_due(5.0, 2), Some((libc::SIGKILL, 3)));
        assert_eq!(signal_due(60.0, 3), None);
    }

    #[test]
    fn state_round_trip() {
        let state = RecordState {
            recorder_pid: 111,
            gst_pid: 222,
            output: PathBuf::from("/videos/螢幕錄影/rustshot-x.mp4"),
            started_unix: 1735689600,
        };
        assert_eq!(parse_state(&format_state(&state)), Some(state));
        assert_eq!(parse_state("garbage"), None);
        assert_eq!(parse_state("gst_pid=1\n"), None);
    }

    #[test]
    fn notify_args_carry_full_path_and_actions() {
        let out = PathBuf::from("/videos/螢幕錄影/rustshot-x.mp4");
        let args = notify_args(&out, 12_500_000, true, true);
        assert!(args.iter().any(|a| a == "--action=open-folder=開啟資料夾"));
        assert!(args.iter().any(|a| a == "--action=play=播放影片"));
        let body = args.last().unwrap();
        assert!(body.contains("/videos/螢幕錄影/rustshot-x.mp4"), "{body}");
        assert!(body.contains("12.5 MB"), "{body}");
        let plain = notify_args(&out, 1, false, false);
        assert!(!plain.iter().any(|a| a.starts_with("--action")));
        assert!(plain.last().unwrap().contains("rustshot-x.mp4"));
        assert!(body.contains("含聲音"), "{body}");
        assert!(plain.last().unwrap().contains("沒有聲音"));
    }

    #[test]
    fn proc_stat_state_parsing() {
        // Normal running / sleeping processes.
        assert_eq!(
            proc_stat_state("1234 (gst-launch-1.0) R 1000 1234 1234 0 -1 4194304"),
            Some('R')
        );
        assert_eq!(
            proc_stat_state("1234 (gst-launch-1.0) S 1000 1234 1234 0 -1 4194304"),
            Some('S')
        );
        // Zombie: exited but unreaped. Must read as not alive, or
        // the capsule/monitor deadlock returns (0.3.4 bug).
        assert_eq!(
            proc_stat_state("1234 (gst-launch-1.0) Z 1000 1234 1234 0 -1 4194304"),
            Some('Z')
        );
        // comm containing spaces and parentheses: state follows
        // the LAST ')', not the first.
        assert_eq!(
            proc_stat_state("42 (weird (proc) name) Z 1 42 42 0 -1 0"),
            Some('Z')
        );
        assert_eq!(proc_stat_state("42 (a b c) R 1 42 42 0 -1 0"), Some('R'));
        // Malformed content parses to None (kill fallback path).
        assert_eq!(proc_stat_state(""), None);
        assert_eq!(proc_stat_state("no parens here"), None);
        assert_eq!(proc_stat_state("1234 (gst-launch-1.0)"), None);
        assert_eq!(proc_stat_state("1234 (gst-launch-1.0)   "), None);
    }

    #[test]
    fn pid_alive_self_and_missing() {
        assert!(pid_alive(std::process::id()));
        // A pid that cannot exist (above any pid_max).
        assert!(!pid_alive(u32::MAX - 1));
    }

    #[test]
    fn request_path_prediction() {
        assert_eq!(
            request_path(":1.234", "tok"),
            "/org/freedesktop/portal/desktop/request/1_234/tok"
        );
    }
}
