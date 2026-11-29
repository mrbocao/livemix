//! `livemix --report` and `livemix --selftest <folder>`: what a volunteer runs to say what their
//! machine is and whether the media toolchain LiveMix depends on works, with no hardware attached.
//!
//! The self-test generates its own synthetic media, so it needs only FFmpeg and FFprobe. Hardware
//! and network checks (cameras, DeckLink, NDI, OMT, MediaMTX) stay in the ignored cargo tests listed
//! in `docs/TESTING.md`.
use crate::{audio, stream};
use std::{fmt::Write as _, path::Path, process::Command};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome { Pass, Fail, Skip }

struct Check {
    name: &'static str,
    outcome: Outcome,
    detail: String,
}

fn text(mut command: Command) -> Result<String, String> {
    let output = command.output().map_err(|error| error.to_string())?;
    let mut all = String::from_utf8_lossy(&output.stdout).into_owned();
    all.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() { Ok(all) } else { Err(all.lines().last().unwrap_or("failed").to_string()) }
}

fn ffmpeg_list(flag: &str) -> String {
    let mut command = stream::command();
    command.args(["-hide_banner", flag]);
    text(command).unwrap_or_default()
}

/// Names whose line in `-encoders` or `-protocols` output contains the word.
fn has(list: &str, word: &str) -> bool {
    list.lines().any(|line| line.split_whitespace().any(|part| part == word))
}

fn gpus() -> Vec<String> {
    #[cfg(windows)]
    let output = {
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command",
            "Get-CimInstance Win32_VideoController | ForEach-Object { \"$($_.Name) | driver $($_.DriverVersion)\" }"]);
        { use std::os::windows::process::CommandExt; command.creation_flags(0x08000000); }
        text(command)
    };
    #[cfg(target_os = "macos")]
    let output = {
        let mut command = Command::new("system_profiler");
        command.arg("SPDisplaysDataType");
        text(command).map(|all| all.lines().filter(|line| line.contains("Chipset Model")).map(str::to_string)
            .collect::<Vec<_>>().join("\n"))
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let output: Result<String, String> = Err("not queried on this platform".into());
    match output {
        Ok(all) => all.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string).collect(),
        Err(error) => vec![format!("unavailable ({error})")],
    }
}

/// A block to paste into a hardware report.
pub fn report() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "LiveMix {} ({} {})", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);
    let _ = writeln!(out, "FFmpeg: {}", stream::ffmpeg_location());
    let version = {
        let mut command = stream::command();
        command.arg("-version");
        text(command).ok().and_then(|all| all.lines().next().map(str::to_string)).unwrap_or_else(|| "not found".into())
    };
    let _ = writeln!(out, "  {version}");
    let encoders = ffmpeg_list("-encoders");
    let protocols = ffmpeg_list("-protocols");
    let found: Vec<_> = ["libx264", "libx265", "h264_nvenc", "hevc_nvenc", "h264_qsv", "hevc_qsv", "h264_amf",
        "hevc_amf", "h264_mf", "h264_videotoolbox", "hevc_videotoolbox", "aac"]
        .into_iter().filter(|name| has(&encoders, name)).collect();
    let _ = writeln!(out, "  encoders: {}", found.join(", "));
    let net: Vec<_> = ["rtmp", "rtmps", "srt", "rtp", "udp"].into_iter().filter(|name| has(&protocols, name)).collect();
    let _ = writeln!(out, "  protocols: {}", net.join(", "));
    let _ = writeln!(out, "Graphics adapters:");
    for gpu in gpus() { let _ = writeln!(out, "  {gpu}"); }
    #[cfg(windows)]
    {
        let _ = writeln!(out, "D3D11 adapters, high-performance order (the first is chosen by Automatic when OpenGL matches none):");
        for (name, bytes) in crate::media::video_adapter_memory() {
            let _ = writeln!(out, "  {name}, {:.1} GB dedicated", bytes as f64 / (1u64 << 30) as f64);
        }
    }
    for variable in ["LIVEMIX_FFMPEG", "LIVEMIX_FFPROBE", "LIVEMIX_MEDIAMTX_RTMP_PORT", "LIVEMIX_MEDIAMTX_SRT_PORT"] {
        if let Some(value) = std::env::var_os(variable) {
            let _ = writeln!(out, "{variable}={}", value.to_string_lossy());
        }
    }
    let _ = writeln!(out, "Also copy Settings > Performance from the running application.");
    out
}

fn check_toolchain() -> Vec<Check> {
    let mut checks = Vec::new();
    let mut command = stream::command();
    command.arg("-version");
    match text(command) {
        Ok(all) => checks.push(Check { name: "ffmpeg runs", outcome: Outcome::Pass,
            detail: all.lines().next().unwrap_or_default().into() }),
        Err(error) => {
            checks.push(Check { name: "ffmpeg runs", outcome: Outcome::Fail,
                detail: format!("{error} (looked at {}). See docs/SETUP.md", stream::ffmpeg_location()) });
            return checks;
        }
    }
    let mut probe = audio::ffprobe_command();
    probe.arg("-version");
    checks.push(match text(probe) {
        Ok(all) => Check { name: "ffprobe runs", outcome: Outcome::Pass, detail: all.lines().next().unwrap_or_default().into() },
        Err(error) => Check { name: "ffprobe runs", outcome: Outcome::Fail, detail: error },
    });
    let encoders = ffmpeg_list("-encoders");
    let protocols = ffmpeg_list("-protocols");
    for (name, list, word, required) in [
        ("encoder libx264", &encoders, "libx264", true), ("encoder aac", &encoders, "aac", true),
        ("encoder libx265", &encoders, "libx265", false), ("protocol rtmp", &protocols, "rtmp", true),
        ("protocol srt", &protocols, "srt", false),
    ] {
        let present = has(list, word);
        checks.push(Check { name, outcome: if present { Outcome::Pass } else if required { Outcome::Fail } else { Outcome::Skip },
            detail: if present { "available".into() } else if required { "missing: install a full FFmpeg build".into() }
                else { "missing: the matching feature is unavailable".into() } });
    }
    checks
}

/// Encodes a synthetic clip and reads it back: picture count, duration, stereo audio.
fn check_roundtrip(folder: &Path) -> Check {
    let name = "synthetic clip encodes and decodes";
    let file = folder.join("selftest-clip.mkv");
    let mut encode = stream::command();
    encode.args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25:duration=3",
        "-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000:duration=3", "-ac", "2",
        "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"]).arg(&file);
    if let Err(error) = text(encode) {
        return Check { name, outcome: Outcome::Fail, detail: format!("encode failed: {error}") };
    }
    let mut probe = audio::ffprobe_command();
    probe.args(["-v", "error", "-count_frames", "-show_entries", "stream=codec_type,channels,nb_read_frames",
        "-show_entries", "format=duration", "-of", "default=nw=1"]).arg(&file);
    let all = match text(probe) {
        Ok(all) => all,
        Err(error) => return Check { name, outcome: Outcome::Fail, detail: format!("probe failed: {error}") },
    };
    let value = |key: &str| all.lines().find_map(|line| line.strip_prefix(&format!("{key}=")).map(str::to_string));
    let duration: f64 = value("duration").and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let frames: i64 = value("nb_read_frames").and_then(|v| v.parse().ok()).unwrap_or(0);
    let channels: i64 = all.lines().skip_while(|line| *line != "codec_type=audio").find_map(|line| {
        line.strip_prefix("channels=").and_then(|v| v.parse().ok())
    }).unwrap_or(0);
    // The first `nb_read_frames` belongs to the video stream, which is mapped first.
    let ok = (74..=76).contains(&frames) && (2.8..=3.3).contains(&duration) && channels == 2;
    Check { name, outcome: if ok { Outcome::Pass } else { Outcome::Fail },
        detail: format!("{frames} pictures, {duration:.2} s, {channels} audio channels") }
}

/// Runs every check, writes `selftest.txt` into `folder` and returns the process exit code.
pub fn run(folder: &Path) -> i32 {
    if let Err(error) = std::fs::create_dir_all(folder) {
        eprintln!("cannot create {}: {error}", folder.display());
        return 2;
    }
    let mut checks = check_toolchain();
    if checks.iter().all(|check| check.outcome != Outcome::Fail) {
        checks.push(check_roundtrip(folder));
    }
    let mut out = report();
    out.push('\n');
    for check in &checks {
        let label = match check.outcome { Outcome::Pass => "PASS", Outcome::Fail => "FAIL", Outcome::Skip => "SKIP" };
        let _ = writeln!(out, "[{label}] {}: {}", check.name, check.detail);
    }
    let failed = checks.iter().filter(|check| check.outcome == Outcome::Fail).count();
    let _ = writeln!(out, "\n{} passed, {failed} failed, {} skipped. Paste this into the hardware report.",
        checks.iter().filter(|check| check.outcome == Outcome::Pass).count(),
        checks.iter().filter(|check| check.outcome == Outcome::Skip).count());
    print!("{out}");
    let _ = std::fs::write(folder.join("selftest.txt"), &out);
    i32::from(failed > 0)
}

#[cfg(test)]
mod tests {
    use super::has;

    #[test]
    fn words_match_whole_names() {
        let list = " V....D libx264              libx264 H.264\n A....D aac AAC\n";
        assert!(has(list, "libx264") && has(list, "aac"));
        assert!(!has(list, "x264") && !has(list, "libx265"));
    }
}
