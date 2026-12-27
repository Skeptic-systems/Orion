# Orion desktop

The desktop app, written in Rust with [egpui](https://crates.io/crates/egpui) on
GPUI. It is released for Windows.

## Commands

From the repository root:

- `pnpm desktop:dev`: fetch the audio helpers and start the app.
- `pnpm desktop:build`: build the Windows installer into `dist/`.

In this folder:

- `node scripts/prepare-audio.mjs`: fetch yt-dlp and Deno, needed for YouTube
  and SoundCloud.
- `cargo run`: start the app.
- `cargo test`: run the tests.

## Where things are

- `src/backend/`: sign-in, keyring, settings, stream resolving.
- `src/session.rs`, `src/audio.rs`: what is playing, and Orion's own player.
- `src/webhost.rs`: the hidden web view. Spotify's Web Playback SDK, YouTube
  videos and the YouTube and SoundCloud sign-in need a browser engine. It
  exists on Windows only.
- `src/ui/`: the interface. `dress.rs` and `backdrop.rs` hold the advanced
  themes.

## Testing without touching your own data

- `ORION_DATA_DIR=<folder>` keeps settings there and uses separate keyring
  entries.
- `ORION_SPOTIFY_API=<url>` (debug builds, together with the above) sends
  Spotify requests to a stand-in server.
