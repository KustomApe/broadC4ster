# Development

Building needs a Mac with macOS 14 or later, Rust (`brew install rust` or [rustup](https://rustup.rs)), the Xcode Command Line Tools (for the linker) and ffmpeg (`brew install ffmpeg`). The scripts in `scripts/` are plain Bash.

```sh
cargo run --release                   # open the window
cargo test                            # unit tests
cargo test -- --ignored               # real ffmpeg encoding, BGM decoding, Vision and rendering checks
BROADC4STER_PNG=out.png cargo test camera_modes_png -- --ignored   # render the camera shapes to a PNG
scripts/bundle.sh                     # build/BroadC4ster.app, ad-hoc signed
scripts/package.sh                    # dist/BroadC4ster-macos-arm64.zip and its .sha256
```

The app is written entirely in Rust. Apple frameworks (ScreenCaptureKit, Vision, Core Video, Core Media) are called through the `objc2` bindings, so no Swift or Objective-C code is compiled. The settings file and keychain items are the same as those of the earlier SwiftUI version, so settings carry over.

## Architecture

| Location | What belongs here | Built on |
| --- | --- | --- |
| `src/ui/` | The window: toolbar, preview, control tabs, chat panel, settings | eframe / egui |
| `src/engine.rs` | Owns the capture sources, render pipeline, overlay and streamer, and applies settings to them | |
| `src/capture/screen.rs` | Screen and system audio capture | ScreenCaptureKit (`objc2-screen-capture-kit`) |
| `src/capture/camera.rs`, `segment.rs` | Camera frames (ffmpeg's avfoundation input, RGBA) and person segmentation | ffmpeg, Vision (`objc2-vision`) |
| `src/capture/mic.rs`, `audio.rs`, `effects.rs`, `output.rs` | Microphone, the mixer with ducking, the voice effect chain, the headphone monitor | cpal (Core Audio), own DSP |
| `src/capture/bgm.rs` | The BGM player: decoding, resampling to 48 kHz, playlist logic | symphonia |
| `src/render/` | Compositing the scene, the camera bubble and the comment overlay | tiny-skia, cosmic-text (CPU) |
| `src/streamer.rs` | One ffmpeg process: video on stdin, audio through a named pipe, `tee` to every destination | ffmpeg |
| `src/keycheck.rs` | Stream key checks and explanations of ffmpeg's connection errors | |
| `src/chat/` | Twitch IRC, Kick Pusher and the YouTube Data API (streamList and polling, quota meter) | tokio, tokio-tungstenite, reqwest |
| `src/config.rs`, `keychain.rs` | Settings (`~/Library/Application Support/BroadC4ster/config.json`) and keychain items | serde, security-framework |

## Packaging

`build.rs` fills `packaging/Info.plist` with the crate version and embeds it in the binary, so a bare executable (the Homebrew formula) still shows the camera, microphone and screen recording descriptions.

`scripts/bundle.sh` builds the release binary, stamps the version from `Cargo.toml` and the commit count into `packaging/Info.plist`, copies `packaging/AppIcon.icns` and signs the bundle (ad hoc by default, or with `IDENTITY` and the hardened runtime). `--out <dir>` puts the bundle elsewhere. `scripts/package.sh` runs it and writes `dist/BroadC4ster-macos-arm64.zip` and its SHA-256.

The app icon is drawn in `packaging/icon.svg`. After editing it, run `scripts/icon.sh` (needs `rsvg-convert`: `brew install librsvg`) to regenerate `packaging/AppIcon.icns` and `packaging/icon.png`, and commit all three; builds use the committed files, so neither the release nor the Homebrew formula needs an SVG renderer. `packaging/icon.png` is also compiled in as the window and Dock icon.
