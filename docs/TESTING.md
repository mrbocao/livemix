# Testing LiveMix

LiveMix is tested in four layers. Each layer needs more from your machine than the one before, and
each one tells you what to report. Start at the top and go as far as your hardware allows.

| Layer | Needs | Command | Report with |
| --- | --- | --- | --- |
| 1. Toolchain self-test | LiveMix build, FFmpeg | `livemix --selftest <folder>` | [Hardware report](../.github/ISSUE_TEMPLATE/hardware_test_report.yml) |
| 2. Automated tests | Rust toolchain, FFmpeg for some | `cargo test` | Pull request |
| 3. Opt-in integration tests | Specific software or hardware | `cargo test <module>:: -- --ignored` | Hardware report |
| 4. Manual production tests | Real devices, a rehearsal | Procedures below | Hardware report |

Run every cargo command from `app/`. Always say which commands you ran and on what machine.

## 1. Self-test and system report (everyone, five minutes)

No cameras and no Rust toolchain are needed, only a LiveMix build and FFmpeg
([Setup](SETUP.md)).

```powershell
livemix --report
livemix --selftest "$env:TEMP\livemix-selftest"
```

`--report` prints the LiveMix version, OS, FFmpeg build, available encoders and protocols and the
graphics adapters. `--selftest` adds checks that FFmpeg, FFprobe, x264, AAC and RTMP are present and
that a generated clip encodes and decodes with the right picture count, duration and stereo audio. It
also writes `selftest.txt` to the folder. The exit code is `1` when a required check fails, so it can
run in scripts. Paste the output into your report.

## 2. Automated tests

```powershell
cargo build --locked --release
cargo test --locked --release -- --skip desktop_capture_delivers_frames --skip first_camera_delivers_frames
cargo check --locked --target aarch64-apple-darwin   # after: rustup target add aarch64-apple-darwin
```

CI runs the first two on Windows and macOS, plus the FFmpeg tests on macOS. The two skipped tests
need an interactive desktop or a physical camera (layer 3). A failing test on your machine is a useful
report: include the full output and your `livemix --report`.

When you fix a bug, add the test that would have caught it, using synthetic data. Keep proprietary
media, templates and logs out of the repository.

## 3. Opt-in integration tests

Tests that need software or hardware that CI does not have are marked `#[ignore]` with the reason.
List them and run the ones your machine can support:

```powershell
cargo test --release -- --list --ignored      # every ignored test, with its reason
cargo test --release <filter> -- --ignored    # run the ones whose path contains <filter>
```

| Filter | Needs | What it checks |
| --- | --- | --- |
| `ffmpeg_media::` , `audio::` | FFmpeg and FFprobe | Decoding, probing, audio round trips |
| `ffmpeg_media::` (D3D11VA test) | A D3D11VA hardware decoder | Hardware decode path on Windows |
| `media::` | A hardware D3D11 adapter or encoder | GPU upload and hardware encode |
| `replay::` | FFmpeg with libx264 and libx265 | Replay segments, recording and indexing |
| `stream::` | FFmpeg with RTMP listen support | Streaming output |
| `srt::` | FFmpeg with libsrt and a free UDP port | SRT output |
| `livecheck::` | A local MediaMTX server | Two RTMP and one SRT output, A/V timing |
| `ndi::`, `omt::` | The NDI or OMT runtime and local discovery | Network video send and receive |
| `web_input::` | Chrome or Edge | Web Browser input |
| `slides::` | A presentation converter and a fixture | Slide conversion |
| `gt::`, `preset::`, `settings_xml::` | Fixtures you supply (`LIVEMIX_GT_FIXTURES` and similar) | Import of titles, presets and settings |

The MediaMTX check has its own script and ports; follow the
[streaming integration test](SETUP.md#streaming-integration-test) in the setup guide.

## 4. Manual production tests

These find the problems automated tests cannot. Use a synthetic or royalty-free source; add a visible
flash and an audible click so that timing can be measured on the recording.

| Test | Procedure | Report |
| --- | --- | --- |
| Rehearsal, 30 minutes | Run your normal show with every output you use. Put a flash and click near the start and near the end. | Drift between flash and click at both ends; time of the first audio glitch; dropped frames |
| Dual GPU | Run the same 1080p59.94 project on each adapter | OpenGL and D3D11 adapters, decoder and encoder paths, Program readbacks, dropped frames |
| Capture device | Add a camera, DeckLink, NDI, OMT or SRT source with embedded stereo audio | Device, driver, resolution, frame rate, whether reconnect works |
| Two-camera Replay | Film one flash visible to both cameras; mark it across intentional frame losses | Whether A and B start on the expected picture |
| Titles and slides | Make a synthetic fixture isolating one behaviour | Expected and observed frame or field behaviour |
| Language | Add or check a catalog ([guide](../app/locales/README.md)) | Screenshots of long labels in Settings and Add Input |

For media performance changes record the source, project format, GPU, selected path, frame drops and
whether Program frames returned to system memory.

## Reading a result

A result is most useful when it says **what you did, what you expected, what happened and on which
machine**. "Works" is a result. Do not attach credentials, private media paths or personal data.
Open a [hardware report](https://github.com/mrbocao/livemix/issues/new?template=hardware_test_report.yml)
for tests, or a [bug report](https://github.com/mrbocao/livemix/issues/new?template=bug_report.yml) for failures.
