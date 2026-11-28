# Architecture

A short orientation for contributors. The source map in [AGENTS.md](../AGENTS.md) lists which file owns
which feature; this page explains how the pieces fit.

```text
 inputs ──► media backends ──► frames ──► mixer / render ──► Program ──► outputs
 (camera,    (media.rs,         (media_common.rs)   │            │         (record, stream,
  NDI, OMT,   ffmpeg_media.rs,                      │            │          SRT, DeckLink,
  SRT, web,   media_macos.rs)                       ▼            ▼          NDI, OMT)
  files)                                         scopes     Replay engine
 audio ───► audio.rs / dsp.rs / mixer.rs ───────────────────────┘
 keys, MIDI, scripts, browser ──► automation.rs / midi.rs ──► desk.rs
```

## Principles

- **The UI thread only draws and sends commands.** Capture, decoding, encoding and network work run on
  their own threads with bounded queues, and every feature must shut down and restart cleanly.
- **Timestamps are the contract.** Video, audio and Replay angles keep their timestamp relationships
  from capture to file. A late or dropped frame is repeated or skipped by timestamp, never by counting.
- **GPU paths always have a fallback.** Report hardware acceleration only after the encoder or decoder
  has actually initialized, and test both the accelerated path and the fallback.
- **Old files keep opening.** Presets and stable input references gain new fields with defaults.

## Platform split

| Concern | Windows | macOS |
| --- | --- | --- |
| Media backend | `media.rs` (Media Foundation, D3D11) | `media_macos.rs` (FFmpeg) |
| DeckLink | `decklink.rs` | `decklink_macos.rs`, `decklink_keyer_macos.rs` |
| GPU interop | `dx_interop.rs` | none |
| Shared frame types | `media_common.rs` | `media_common.rs` |

## Where tests live

Unit tests sit beside the code in `#[cfg(test)]` modules. Tests that need FFmpeg, devices or
fixtures are `#[ignore]`d with a reason. `selftest.rs` implements `--report` and `--selftest`. See
[Testing](TESTING.md).
