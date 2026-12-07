use crate::program::NetworkFrame;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Clone, PartialEq, Eq)]
pub struct Destination {
    pub provider: u8,
    pub url: String,
    pub key: String,
    pub quality: u8,
    pub source: usize,
    pub hardware: bool,
    pub hevc: bool,
    pub direct: Option<u32>,
    pub bitrate: Option<u32>,
    pub source_audio: bool,
}

impl Default for Destination {
    fn default() -> Self {
        Self { provider: 0, url: String::new(), key: String::new(), quality: 1, source: 0, hardware: false, hevc: false, direct: None, bitrate: None, source_audio: false }
    }
}

impl Destination {
    pub fn is_srt(&self) -> bool {
        self.url.trim().starts_with("srt://")
    }

    pub fn audio_rate(&self) -> u32 {
        let host = self.url.split_once("://").map(|(_, rest)| rest.split(['/', ':']).next().unwrap_or(""));
        if self.provider == 1 || host.is_some_and(|host| host == "youtube.com" || host.ends_with(".youtube.com")) {
            44_100
        } else { 48_000 }
    }
}

impl std::fmt::Debug for Destination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Destination").field("provider", &self.provider)
            .field("quality", &self.quality).field("source", &self.source)
            .field("hardware", &self.hardware).finish_non_exhaustive()
    }
}

pub const COUNT: usize = 5;
pub const QUALITIES: [(&str, [u32; 2], u32); 10] = [
    ("720p", [1280, 720], 3), ("1080p", [1920, 1080], 6), ("1080p High", [1920, 1080], 9),
    ("240p", [426, 240], 1), ("360p", [640, 360], 2), ("480p", [854, 480], 3),
    ("540p", [960, 540], 4), ("900p", [1600, 900], 5), ("1440p", [2560, 1440], 15),
    ("2160p (4K)", [3840, 2160], 30),
];
pub const HARDWARE_ENCODER_LABEL: &str = if cfg!(target_os = "macos") {
    "Use Apple VideoToolbox when available"
} else {
    "Use NVIDIA NVENC, AMD AMF or Intel Quick Sync when available"
};

#[derive(Clone)]
pub struct Output {
    frames: mpsc::SyncSender<(NetworkFrame, crate::audio::Packet, std::time::Instant)>,
    state: Arc<Mutex<State>>,
    /// Pictures the encoder was too slow to take.
    dropped: Arc<std::sync::atomic::AtomicU64>,
}

struct State {
    status: String,
    child: Option<Child>,
    stop: bool,
    failed: bool,
    log: VecDeque<String>,
    started: std::time::Instant,
}

impl State {
    fn log(&mut self, line: impl Into<String>) {
        if self.log.len() == 80 { self.log.pop_front(); }
        let line = line.into();
        let seconds = self.started.elapsed().as_secs();
        self.log.push_back(format!("[+{seconds}s] {}", line.chars().take(1024).collect::<String>()));
    }
}

fn redact(line: &str, secrets: &[String]) -> String {
    let mut cleaned = line.split_whitespace().map(|part| {
        if part.contains("://") { "[destination hidden]" } else { part }
    }).collect::<Vec<_>>().join(" ");
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        cleaned = cleaned.replace(secret, "[hidden]");
    }
    cleaned
}

pub(crate) fn publish_url(dest: &Destination) -> Result<String, String> {
    let url = dest.url.trim();
    let (_, host) = url.split_once("://").filter(|(scheme, _)| matches!(*scheme, "rtmp" | "rtmps" | "srt"))
        .ok_or("Enter an rtmp://, rtmps:// or srt:// server URL")?;
    let key = dest.key.trim();
    let endpoint = host.split(['/', '?']).next().unwrap_or("");
    if endpoint.is_empty() || url.chars().any(char::is_whitespace)
        || (!dest.is_srt() && key.chars().any(char::is_whitespace))
    {
        return Err("The destination URL or stream key is invalid".into());
    }
    if dest.is_srt() {
        if endpoint.rsplit_once(':').is_none_or(|(address, port)| {
            address.is_empty() || port.parse::<u16>().ok().is_none_or(|port| port == 0)
        }) { return Err("Enter an SRT host and port".into()); }
        return Ok(url.into());
    }
    Ok(if key.is_empty() { url.into() } else { format!("{}/{}", url.trim_end_matches('/'), key) })
}

#[test]
fn srt_stream_preserves_provider_url_options() {
    let mut dest = Destination {
        url: "srt://[::1]:9000?streamid=publish:test&latency=120000".into(),
        key: "unused RTMP key".into(),
        ..Destination::default()
    };
    assert_eq!(publish_url(&dest).unwrap(), dest.url);
    dest.url = "srt://example.test".into();
    assert!(publish_url(&dest).is_err());
}

fn ffmpeg_path() -> PathBuf {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    std::env::var_os("LIVEMIX_FFMPEG").map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok().map(|p| p.with_file_name(exe)).filter(|p| p.is_file()))
        .or_else(|| ["LOCALAPPDATA", "HOME"].into_iter().filter_map(std::env::var_os)
            .map(PathBuf::from).flat_map(|p| [p.join("LiveMix/dependencies/ffmpeg"), p.join("Library/Application Support/LiveMix/bin")])
            .map(|p| p.join(exe)).find(|p| p.is_file()))
        .or_else(|| ["/opt/homebrew/bin", "/usr/local/bin"].into_iter().filter(|_| cfg!(target_os = "macos"))
            .map(|p| PathBuf::from(p).join(exe)).find(|p| p.is_file()))
        .or_else(|| std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path)
            .map(|dir| dir.join(exe)).find(|path| path.is_file())))
        .unwrap_or_else(|| PathBuf::from(exe))
}

pub(crate) fn command() -> Command {
    let mut command = Command::new(ffmpeg_path());
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    #[cfg(target_os = "macos")]
    command.env("PATH", format!("/opt/homebrew/bin:/usr/local/bin:{}", std::env::var("PATH").unwrap_or_default()));
    command
}

pub(crate) fn ffmpeg_location() -> String {
    let path = ffmpeg_path();
    if path.is_file() { path.display().to_string() } else {
        format!("{} (not found on configured paths)", path.display())
    }
}

pub(crate) fn hardware_encoder(hevc: bool, [width, height]: [u32; 2], (n, d): (u32, u32),
    options: &[&str], cancelled: impl Fn() -> bool) -> Option<&'static str>
{
    let candidates: &[&str] = match (cfg!(windows), hevc) {
        (true, false) => &["h264_nvenc", "h264_qsv", "h264_amf"],
        (true, true) => &["hevc_nvenc", "hevc_qsv", "hevc_amf"],
        (false, false) => &["h264_videotoolbox"],
        (false, true) => &["hevc_videotoolbox"],
    };
    candidates.iter().copied().take_while(|_| !cancelled()).find(|encoder| {
        let mut cmd = command();
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i",
            &format!("color=size={width}x{height}:rate={n}/{d}"),
            "-frames:v", "1", "-c:v", encoder, "-pix_fmt", "yuv420p"]);
        hardware_only(&mut cmd, encoder);
        let Ok(mut child) = cmd.args(options).args(["-f", "null", "-"])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if !cancelled() && std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
            }
        }
    })
}

/// Output options that say in the file that its colours are BT.709, limited range.
pub(crate) const BT709_TAGS: [&str; 8] = ["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
    "-color_range", "tv"];

/// The filter that turns LiveMix's RGB pictures into BT.709 YUV of the encoder's pixel format.
/// Without it FFmpeg converts with the standard-definition BT.601 matrix and says nothing about it,
/// while players and platforms read HD as BT.709, so reds and greens came out shifted.
/// `size` scales the picture, `letterbox` keeps its shape inside that size with black around it.
/// The `format` step must follow the scale in the same chain, or FFmpeg converts later with 601.
pub(crate) fn bt709_filter(size: Option<(u32, u32)>, letterbox: bool, pixel: &str) -> String {
    let scale = match size {
        Some((width, height)) if letterbox =>
            format!("scale={width}:{height}:force_original_aspect_ratio=decrease:force_divisible_by=2:"),
        Some((width, height)) => format!("scale={width}:{height}:"),
        None => "scale=".to_owned(),
    };
    let pad = match size {
        Some((width, height)) if letterbox => format!(",pad={width}:{height}:(ow-iw)/2:(oh-ih)/2"),
        _ => String::new(),
    };
    format!("{scale}out_color_matrix=bt709:out_range=tv,format={pixel}{pad},setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv")
}

pub(crate) fn hardware_only(cmd: &mut Command, encoder: &str) {
    if encoder.ends_with("_videotoolbox") { cmd.args(["-allow_sw", "0"]); }
}

impl Output {
    pub fn start_group(destinations: &[&Destination], size: [u32; 2], fps: f64) -> Result<Self, String> {
        let dest = destinations.first().ok_or("No streaming destinations")?;
        let urls = destinations.iter().map(|dest| publish_url(dest)).collect::<Result<Vec<_>, _>>()?;
        let secrets = destinations.iter().flat_map(|dest| {
            let embedded = dest.url.split_once("://").and_then(|(_, rest)| rest.rsplit_once('/'))
                .map(|(_, suffix)| suffix.to_owned()).unwrap_or_default();
            [dest.key.trim().to_owned(), embedded]
        }).collect();
        if destinations.iter().any(|destination| destination.is_srt() != dest.is_srt()) {
            return Err("Streaming groups must use the same transport".into());
        }
        let (muxer, url) = if dest.is_srt() {
            if urls.len() != 1 { return Err("Each SRT stream uses its own encoder".into()); }
            ("mpegts", urls.into_iter().next().unwrap())
        } else if urls.len() == 1 {
            ("flv", urls.into_iter().next().unwrap())
        } else {
            let slaves = urls.iter().map(|url| {
                let escaped = url.replace('\\', "\\\\").replace('\'', "\\'").replace('|', "\\|");
                format!("[f=flv:onfail=ignore:flvflags=no_duration_filesize]{escaped}")
            }).collect::<Vec<_>>().join("|");
            ("tee", slaves)
        };
        let (_, resolution, mbps) = QUALITIES[usize::from(dest.quality).min(QUALITIES.len() - 1)];
        Ok(Self::start_encoder(Encoding { url, muxer, resolution: Some(resolution), kbps: dest.bitrate.unwrap_or(mbps) * 1000,
            audio_kbps: 128, audio_rate: dest.audio_rate(), gop_seconds: 2, hardware: dest.hardware, hevc: dest.hevc, secrets }, size, fps))
    }

    pub fn start_srt(config: &crate::srt::Settings, size: [u32; 2], fps: f64) -> Result<Self, String> {
        Ok(Self::start_encoder(Encoding { url: config.connection.url()?, muxer: "mpegts", resolution: None,
            kbps: config.video_kbps, audio_kbps: config.audio_kbps, audio_rate: 48_000, gop_seconds: config.gop_seconds,
            hardware: config.hardware, hevc: config.hevc, secrets: vec![config.connection.passphrase.clone()] }, size, fps))
    }

    fn start_encoder(encoding: Encoding, size: [u32; 2], fps: f64) -> Self {
        let (frames, receive) = mpsc::sync_channel(2);
        let state = Arc::new(Mutex::new(State {
            status: "Connecting…".into(), child: None, stop: false, failed: false, log: VecDeque::new(), started: std::time::Instant::now(),
        }));
        let worker = Arc::clone(&state);
        std::thread::spawn(move || {
            let result = run(&worker, receive, &encoding, size, fps);
            let mut state = worker.lock().unwrap();
            if let Some(mut child) = state.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if !state.stop {
                state.failed = true;
                state.status = result.err().unwrap_or_else(|| "FFmpeg stopped".into());
                let message = state.status.clone();
                state.log(message);
            }
        });
        Self { frames, state, dropped: Arc::default() }
    }

    pub fn submit_audio(&self, frame: NetworkFrame, audio: crate::audio::Packet, captured: std::time::Instant) {
        if self.frames.try_send((frame, audio, captured)).is_err() {
            self.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Pictures dropped because the encoder could not keep up.
    pub fn dropped(&self) -> u64 { self.dropped.load(std::sync::atomic::Ordering::Relaxed) }

    pub fn status(&self) -> (String, bool) {
        let state = self.state.lock().unwrap();
        (state.status.clone(), state.failed)
    }

    pub fn diagnostics(&self) -> String {
        self.state.lock().unwrap().log.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.stop = true;
        if let Some(child) = &mut state.child {
            let _ = child.kill();
        }
    }
}

struct Encoding {
    url: String,
    muxer: &'static str,
    resolution: Option<[u32; 2]>,
    kbps: u32,
    audio_kbps: u32,
    audio_rate: u32,
    gop_seconds: u32,
    hardware: bool,
    hevc: bool,
    secrets: Vec<String>,
}

fn run(state: &Arc<Mutex<State>>, receive: mpsc::Receiver<(NetworkFrame, crate::audio::Packet, std::time::Instant)>, encoding: &Encoding,
    [w, h]: [u32; 2], fps: f64) -> Result<(), String>
{
    let (n, d) = crate::media::rate_fraction(fps as f32);
    let srt = encoding.muxer == "mpegts";
    if srt { crate::srt::check_ffmpeg()?; }
    let cpu = if encoding.hevc { "libx265" } else { "libx264" };
    let bitrate = format!("{}k", encoding.kbps.clamp(100, 100_000));
    let gop = (fps * f64::from(encoding.gop_seconds.clamp(1, 10))).round().to_string();
    let video_options = ["-b:v", &bitrate, "-maxrate", &bitrate, "-bufsize", &bitrate,
        "-g", &gop, "-bf", "0"];
    let encoder = if encoding.hardware {
        hardware_encoder(encoding.hevc, encoding.resolution.unwrap_or([w, h]), (n, d), &video_options,
            || state.lock().unwrap().stop).unwrap_or(cpu)
    } else { cpu };
    let mut state_lock = state.lock().unwrap();
    if state_lock.stop { return Ok(()); }
    if encoding.hardware && encoder == cpu {
        state_lock.log(format!("No hardware encoder passed the output format test. Using {cpu}."));
    }
    let mut cmd = command();
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-nostdin"])
        .args(["-probesize", "32", "-analyzeduration", "1", "-f", "matroska", "-i", "pipe:0"])
        .args(["-map", "0:v:0", "-map", "0:a:0", "-c:v", encoder]);
    if encoder == cpu {
        cmd.args(["-preset", "veryfast", "-tune", "zerolatency"]);
    }
    hardware_only(&mut cmd, encoder);
    let filter = bt709_filter(encoding.resolution.map(|[width, height]| (width, height)), true, "yuv420p");
    cmd.args(["-vf", &filter]);
    if encoding.muxer == "tee" { cmd.args(["-flags", "+global_header", "-use_fifo", "1"]); }
    cmd.args(["-pix_fmt", "yuv420p"]).args(BT709_TAGS).args(video_options)
        .args(["-c:a", "aac", "-ac", "2", "-ar", &encoding.audio_rate.to_string(), "-b:a", &format!("{}k", encoding.audio_kbps.clamp(32, 384)),
        "-rw_timeout", "5000000", "-flush_packets", "1", "-f", encoding.muxer, &encoding.url]);
    state_lock.log(format!("Starting {encoder}, {bitrate} video, AAC stereo at {} Hz and {} kbps",
        encoding.audio_rate, encoding.audio_kbps));
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("Could not start FFmpeg: {e}. Set LIVEMIX_FFMPEG or install FFmpeg."))?;
    let input = child.stdin.take().unwrap();
    let progress = child.stdout.take().unwrap();
    let errors = child.stderr.take().unwrap();
    let error_state = Arc::clone(state);
    let secrets = encoding.secrets.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(errors).lines().map_while(Result::ok) {
            error_state.lock().unwrap().log(format!("FFmpeg: {}", redact(&line, &secrets)));
        }
    });
    state_lock.child = Some(child);
    drop(state_lock);

    let progress_state = Arc::clone(state);
    std::thread::spawn(move || {
        let mut live = false;
        let mut frame = String::new();
        let mut speed = String::new();
        let mut bitrate = String::new();
        let mut last = std::time::Instant::now();
        for line in BufReader::new(progress).lines().map_while(Result::ok) {
            if let Some(value) = line.strip_prefix("frame=") { frame = value.to_owned(); }
            if let Some(value) = line.strip_prefix("speed=") { speed = value.to_owned(); }
            if let Some(value) = line.strip_prefix("bitrate=") { bitrate = value.to_owned(); }
            if line.starts_with("progress=") && last.elapsed() >= Duration::from_secs(5) {
                progress_state.lock().unwrap().log(format!("Published frames {frame} · speed {speed} · bitrate {bitrate}"));
                last = std::time::Instant::now();
            }
            if !live && line.strip_prefix("frame=").and_then(|n| n.trim().parse::<u64>().ok()).is_some_and(|n| n > 0) {
                let mut state = progress_state.lock().unwrap();
                if !state.stop && !state.failed {
                    state.status = format!("Live · {encoder} · stereo AAC");
                }
                live = true;
            }
        }
    });

    let failure = if srt { "SRT disconnected. Check mode, host, port, passphrase and encoder." }
        else { "FFmpeg exited. Check the server, key and encoder." };
    let mut input = crate::audio::AvPipe::new(input, w, h, n, d).map_err(|_| failure)?;
    let mut start = None;
    let mut next = 0_u64;
    let mut previous: Option<NetworkFrame> = None;
    let mut peak = 0.0_f32;
    let mut audio_samples = 0;
    let mut audio_interval = std::time::Instant::now();
    loop {
        if state.lock().unwrap().stop { return Ok(()); }
        match receive.recv_timeout(Duration::from_millis(100)) {
            Ok((frame, audio, at)) if frame.width == w as usize && frame.height == h as usize => {
                let slot = (at.saturating_duration_since(*start.get_or_insert(at)).as_secs_f64() * fps).round() as u64;
                // A late frame's audio also covers the repeated pictures written before it.
                input.queue_audio(&audio);
                if slot < next { continue; }
                if let Some(previous) = &previous {
                    for _ in 0..(slot - next).min(fps.ceil() as u64) {
                        input.frame(&previous.pixels, &[]).map_err(|_| failure)?;
                    }
                }
                input.frame(&frame.pixels, &[]).map_err(|_| failure)?;
                peak = crate::audio::stereo_peaks(&audio).into_iter().fold(peak, f32::max);
                audio_samples += audio.len();
                if audio_interval.elapsed() >= Duration::from_secs(5) {
                    state.lock().unwrap().log(format!("Audio input: {audio_samples} stereo samples, peak {:.1} dBFS",
                        20.0 * peak.max(0.000_01).log10()));
                    peak = 0.0;
                    audio_samples = 0;
                    audio_interval = std::time::Instant::now();
                }
                previous = Some(frame);
                next = slot + 1;
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut state = state.lock().unwrap();
                if state.child.as_mut().and_then(|child| child.try_wait().ok()).flatten().is_some() {
                    return Err(failure.into());
                }
            }
        }
    }
}

#[test]
#[ignore = "requires an FFmpeg build with RTMP listen support"]
fn ffmpeg_rtmp_loopback() {
    rtmp_loopback(1, false, false);
    rtmp_loopback(5, false, false);
    rtmp_loopback(1, true, false);
    rtmp_loopback(1, false, true);
}

#[cfg(test)]
fn rtmp_loopback(count: usize, hevc: bool, youtube: bool) {
    use std::net::TcpListener;
    use std::time::Instant;
    let mut servers = Vec::new();
    let mut destinations = Vec::new();
    for index in 0..count {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        drop(socket);
        let url = format!("rtmp://127.0.0.1:{port}/live/test");
        let path = std::env::temp_dir().join(format!("livemix-rtmp-test-{}-{index}.flv", std::process::id()));
        let server = command().args(["-hide_banner", "-loglevel", "error", "-y", "-listen", "1", "-i", &url,
            "-map", "0:v:0", "-map", "0:a:0", "-c", "copy", "-t", "1", "-f", "flv"])
            .arg(&path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
        servers.push((server, path));
        destinations.push(Destination { url, quality: 4, hevc, provider: u8::from(youtube), ..Default::default() });
    }
    std::thread::sleep(Duration::from_millis(250));
    let destinations: Vec<_> = destinations.iter().collect();
    let output = Output::start_group(&destinations, [320, 180], 25.0).unwrap();
    let frame = NetworkFrame { pixels: Arc::new([20, 55, 180, 255].repeat(320 * 180)), width: 320, height: 180 };
    let deadline = Instant::now() + Duration::from_secs(12);
    let packet = crate::audio::test_tone(1920);
    let received = loop {
        if servers.iter_mut().all(|(server, _)| server.try_wait().unwrap().is_some_and(|exit| exit.success())) {
            break true;
        }
        if Instant::now() >= deadline || output.status().1 { break false; }
        output.submit_audio(frame.clone(), packet.clone(), Instant::now());
        std::thread::sleep(Duration::from_millis(40));
    };
    output.stop();
    for (mut server, path) in servers {
        let _ = server.kill();
        let server = server.wait_with_output().unwrap();
        let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
        assert!(received && bytes > 500, "publisher {:?}, receiver {}", output.status(), String::from_utf8_lossy(&server.stderr));
        crate::audio::assert_audio_file(&path);
        let probe = crate::audio::ffprobe_command().args(["-v", "error", "-select_streams", "a:0",
            "-show_entries", "stream=sample_rate", "-of", "csv=p=0"]).arg(&path).output().unwrap();
        assert!(probe.status.success());
        assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), if youtube { "44100" } else { "48000" });
        let _ = std::fs::remove_file(path);
    }
}

/// Starts the same show six times, each a few milliseconds off the picture ticks, and measures where
/// the first flash and the first beep land in what a receiver gets. LiveCraft found its lip-sync
/// was set at random by the moment its output started; this reports the spread here.
#[test]
#[ignore = "requires an FFmpeg build with RTMP listen support"]
fn stream_lip_sync_does_not_depend_on_when_it_starts() {
    use std::time::Instant;
    let frame = |white: bool| NetworkFrame {
        pixels: Arc::new([if white { 250 } else { 5 }, if white { 250 } else { 5 }, if white { 250 } else { 5 }, 255].repeat(320 * 180)),
        width: 320, height: 180,
    };
    let (dark, light) = (frame(false), frame(true));
    let silence: crate::audio::Packet = vec![[0i16; 2]; 1920].into();
    let tone = crate::audio::test_tone(1920);
    let mut offsets = Vec::new();
    for run in 0..6u64 {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        drop(socket);
        let url = format!("rtmp://127.0.0.1:{port}/live/test");
        let path = std::env::temp_dir().join(format!("livemix-sync-{}-{run}.flv", std::process::id()));
        let mut receiver = command().args(["-hide_banner", "-loglevel", "error", "-y", "-listen", "1", "-i", &url,
            "-map", "0:v:0", "-map", "0:a:0", "-c", "copy", "-t", "5", "-f", "flv"])
            .arg(&path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        // The picture ticks run from `epoch`; the output starts `run * 7` ms after one of them.
        let epoch = Instant::now() + Duration::from_millis(50);
        std::thread::sleep(epoch.saturating_duration_since(Instant::now()) + Duration::from_millis(run * 7));
        let destination = Destination { url, quality: 4, ..Default::default() };
        let output = Output::start_group(&[&destination], [320, 180], 25.0).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut slot = 0u64;
        while Instant::now() < deadline && receiver.try_wait().unwrap().is_none() {
            let at = epoch + Duration::from_millis(slot * 40);
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            // The flash and the beep start together at slot 75 (3 s) and last 6 slots.
            let on = (75..81).contains(&slot);
            output.submit_audio(if on { light.clone() } else { dark.clone() }, if on { tone.clone() } else { silence.clone() }, at);
            slot += 1;
        }
        output.stop();
        let _ = receiver.kill();
        let _ = receiver.wait();
        // First bright picture, by its time in the file.
        let info = command().args(["-hide_banner", "-i"]).arg(&path)
            .args(["-vf", "scale=1:1,format=gray,showinfo", "-an", "-f", "null", "-"]).output().unwrap();
        let text = String::from_utf8_lossy(&info.stderr).into_owned();
        let flash = text.lines().filter(|line| line.contains("pts_time:")).find_map(|line| {
            let time: f64 = line.split("pts_time:").nth(1)?.split_whitespace().next()?.parse().ok()?;
            let mean: f64 = line.split("mean:[").nth(1)?.split(']').next()?.split_whitespace().next()?.parse().ok()?;
            (mean > 150.0).then_some(time * 1000.0)
        });
        // First sample of the beep, in the same clock.
        let sound = command().args(["-v", "error", "-i"]).arg(&path)
            .args(["-vn", "-ar", "48000", "-ac", "2", "-f", "s16le", "pipe:1"]).output().unwrap().stdout;
        let beep = sound.chunks_exact(4).position(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() > 1600)
            .map(|index| index as f64 / 48.0);
        let _ = std::fs::remove_file(&path);
        let (flash, beep) = (flash.expect("no flash in the file"), beep.expect("no beep in the file"));
        println!("start +{} ms: flash {flash:.0} ms, beep {beep:.0} ms, sound minus picture {:+.0} ms", run * 7, beep - flash);
        offsets.push(beep - flash);
    }
    let (low, high) = offsets.iter().fold((f64::MAX, f64::MIN), |(low, high), v| (low.min(*v), high.max(*v)));
    println!("spread over six starts: {:.0} ms ({low:+.0} to {high:+.0})", high - low);
    assert!(high - low <= 25.0, "the offset depends on when the output starts: {offsets:?}");
}

/// A stream whose receiver disappears reports a failure, and a new output on the same address
/// reaches the receiver once it is back: what the automatic reconnection in `outputs.rs` relies on.
#[test]
#[ignore = "requires an FFmpeg build with RTMP listen support"]
fn an_rtmp_stream_can_go_back_on_air_after_the_receiver_returns() {
    use std::time::Instant;
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    drop(socket);
    let url = format!("rtmp://127.0.0.1:{port}/live/test");
    let receiver = |seconds: &str, path: &std::path::Path| {
        command().args(["-hide_banner", "-loglevel", "error", "-y", "-listen", "1", "-i", &url,
            "-map", "0:v:0", "-map", "0:a:0", "-c", "copy", "-t", seconds, "-f", "flv"])
            .arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
    };
    let frame = NetworkFrame { pixels: Arc::new([20, 55, 180, 255].repeat(320 * 180)), width: 320, height: 180 };
    let packet = crate::audio::test_tone(1920);
    let destination = Destination { url: url.clone(), quality: 4, ..Default::default() };
    let feed = |output: &Output, until: &mut dyn FnMut() -> bool, limit: Duration| {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline && !until() {
            output.submit_audio(frame.clone(), packet.clone(), Instant::now());
            std::thread::sleep(Duration::from_millis(40));
        }
    };

    // The first receiver runs, then goes away while the stream is on air.
    let first_path = std::env::temp_dir().join(format!("livemix-reconnect-a-{}.flv", std::process::id()));
    let mut first = receiver("30", &first_path);
    std::thread::sleep(Duration::from_millis(300));
    let output = Output::start_group(&[&destination], [320, 180], 25.0).unwrap();
    feed(&output, &mut || false, Duration::from_secs(3));
    assert!(!output.status().1, "the stream failed while the receiver was up: {:?}", output.status());
    let _ = first.kill();
    let _ = first.wait();
    feed(&output, &mut || output.status().1, Duration::from_secs(20));
    assert!(output.status().1, "the stream never noticed the receiver was gone: {:?}", output.status());
    output.stop();

    // The pause before the next try, then a new output reaches the receiver that came back.
    let mut retry = crate::reconnect::Retry::default();
    let wait = retry.failed(Instant::now());
    assert_eq!(wait, Duration::from_secs(2));
    let second_path = std::env::temp_dir().join(format!("livemix-reconnect-b-{}.flv", std::process::id()));
    let mut second = receiver("1", &second_path);
    std::thread::sleep(Duration::from_millis(300));
    let output = Output::start_group(&[&destination], [320, 180], 25.0).unwrap();
    feed(&output, &mut || second.try_wait().unwrap().is_some(), Duration::from_secs(15));
    let bytes = std::fs::metadata(&second_path).map_or(0, |m| m.len());
    output.stop();
    let _ = second.kill();
    let _ = second.wait();
    let _ = std::fs::remove_file(&first_path);
    let _ = std::fs::remove_file(&second_path);
    assert!(bytes > 500, "nothing reached the receiver after the new start ({bytes} bytes)");
}

#[test]
fn stream_diagnostics_redact_destinations_and_keys() {
    let line = "Connection failed: rtmps://user:pw@example.test/live/secret (secret)";
    let cleaned = redact(line, &["secret".to_owned()]);
    assert_eq!(cleaned, "Connection failed: [destination hidden] ([hidden])");
    let dest = Destination { url: "rtmps://a.rtmps.youtube.com/live2".into(), ..Default::default() };
    assert_eq!(dest.audio_rate(), 44_100);
}
