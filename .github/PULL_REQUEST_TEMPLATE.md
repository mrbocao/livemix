## What changed

<!-- The behavior change and why. -->

## How it was tested

<!-- Exact commands, hardware used and paths exercised (accelerated and fallback). -->

- [ ] `git diff --check`
- [ ] `cargo build --locked --release` and `cargo test --locked --release -- --skip desktop_capture_delivers_frames --skip first_camera_delivers_frames` in `app/`
- [ ] A test for a bug fix, with synthetic data (see `docs/TESTING.md`)
- [ ] `livemix --selftest` passes when the change touches FFmpeg, encoding or streaming
- [ ] `CHANGELOG.md` and the operator or setup guide updated when behavior or dependencies changed
- [ ] No proprietary media, installers, decompilation artifacts, logs, credentials or machine-specific settings

## Remaining gaps

<!-- Platforms or hardware not covered. -->
