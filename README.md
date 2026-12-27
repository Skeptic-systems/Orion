<div align="center">
  <img src="./.assets/logo.png?raw=1" alt="Orion logo" width="120" height="120">
  <h1>Orion</h1>
  <p>A lightweight desktop mini player for Spotify, written in Rust.</p>
  <p>
    <a href="https://minify.skeptic.run"><strong>Website</strong></a>
    ·
    <a href="https://minify-docs.skeptic.run"><strong>Docs</strong></a>
    ·
    <a href="https://github.com/Skeptic-systems/Orion/releases/latest"><strong>Download</strong></a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/Rust-2024-DEA584?logo=rust&logoColor=black" alt="Rust 2024">
    <img src="https://img.shields.io/badge/Spotify-Web%20API-1DB954?logo=spotify&logoColor=white" alt="Spotify Web API">
    <img src="https://img.shields.io/badge/pnpm-10-F69220?logo=pnpm&logoColor=white" alt="pnpm 10">
  </p>
</div>

## Overview

Orion is a compact Spotify companion for the desktop. It runs as a native
Rust app, shows the current track in small always-available layouts, and keeps
playback controls, settings, themes, and AI-assisted recommendations close at
hand.

The repository also contains the public website and documentation site.

## Policy

This project is intended for personal, non-commercial use.
Each user must register their own application with Spotify for Developers and configure their own Client ID. Each installation is operated by the respective user under their own Spotify Developer account.

## Features

- Spotify OAuth PKCE login with automatic token refresh
- Secure OS keyring storage for Spotify tokens and AI provider keys
- Compact player layouts with playback controls, progress, and track metadata
- Built-in themes plus a JSON-based Theme Studio for custom themes
- AI DJ chat for recommendations and playback-aware music prompts
- Provider settings for Spotify, YouTube Music, and AI services
- Native interface in Rust, drawn with egpui on GPUI

## Architecture

- `apps/desktop`: Rust desktop app with egpui on GPUI.
- `apps/www`: Next.js site for the project website and downloads.
- `apps/docs`: Astro Starlight documentation site.
- Interface, playback, OAuth, keyring access and settings live in one Rust crate.
- A hidden WebView2 page runs what needs a browser engine: Spotify's Web Playback
  SDK and music videos.
- Releases are for Windows. The last version for macOS and Linux is
  [v0.9.1](https://github.com/Skeptic-systems/Orion/releases/tag/v0.9.1).

## Getting Started

### Prerequisites

- Node.js `>=20.19.0`
- pnpm `10.26.2`
- Rust through [rustup](https://rustup.rs/), plus the Visual Studio C++ Build Tools
- Spotify Developer app Client ID for local development builds

### Setup

```bash
pnpm install
```

### Development

```bash
pnpm desktop:dev
pnpm www:dev
pnpm docs:dev
```

On first desktop launch, Orion asks for a Spotify Client ID and starts the
browser-based OAuth flow.

## Security

Orion does not store Spotify tokens or AI API keys in plain text files.
Credentials are kept in the operating system credential store:

| Platform | Storage |
| --- | --- |
| Windows | Credential Manager |
| macOS | Keychain |
| Linux | Secret Service |

Spotify authentication uses OAuth 2.0 with PKCE. Desktop/open-source builds
must not embed a Spotify Client Secret.

## Links

- Website: [minify.skeptic.run](https://minify.skeptic.run)
- Documentation: [minify-docs.skeptic.run](https://minify-docs.skeptic.run)
- Releases: [GitHub Releases](https://github.com/Skeptic-systems/Orion/releases/latest)
- Issues: [GitHub Issues](https://github.com/Skeptic-systems/Orion/issues)
- Discord: [discord.gg/haNyuz2zQ5](https://discord.gg/haNyuz2zQ5)

## Screenshots

|  |  |
| :---: | :---: |
| ![Compact player layout](./.assets/layouta.png)<br>**Compact Player**: horizontal overlay with cover art, track metadata, progress, and time | ![Card player layout](./.assets/Layoutb.png)<br>**Card Player**: larger controller layout with prominent transport controls |
| ![AI DJ chat](./.assets/aidj-preview-chat.png)<br>**AI DJ**: chat-based music assistant that can inspect playback and suggest tracks | ![Connections settings](./.assets/settings-connections.png)<br>**Connections**: manage music providers and AI provider credentials in one place |
| ![Theme selection](./.assets/settings-appearance.png)<br>**Themes**: switch between built-in visual styles from the settings screen | ![Theme Studio](./.assets/settings-theme-studio.png)<br>**Theme Studio**: edit, validate, preview, and save custom JSON themes |


## License

Licensed under the MIT License. See [LICENSE](./LICENSE) for details.
