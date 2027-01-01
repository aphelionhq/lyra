<div align="center">

<img src="docs/brand/lyra-mark.svg" alt="Lyra" width="128">

# Lyra

<p>
  <strong>A light YouTube Music desktop player, written in Rust.</strong><br>
  Ad blocking, miniplayer, media keys, Discord, Last.fm and a companion API for macOS, Windows and Linux, in the WebView your system already has.
</p>

[![Last Commit](https://img.shields.io/github/last-commit/aphelionhq/lyra/develop?style=flat-square&logo=github)](https://github.com/aphelionhq/lyra/commits/develop)
[![GitHub Stars](https://img.shields.io/github/stars/aphelionhq/lyra?style=flat-square&logo=github)](https://github.com/aphelionhq/lyra/stargazers)
[![Release](https://img.shields.io/github/v/release/aphelionhq/lyra?style=flat-square&logo=github)](https://github.com/aphelionhq/lyra/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/aphelionhq/lyra/ci.yml?branch=develop&style=flat-square&label=CI)](https://github.com/aphelionhq/lyra/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202-orange?style=flat-square&logo=rust)](Cargo.toml)
[![License](https://img.shields.io/badge/license-GPL--3.0-lightgrey?style=flat-square)](LICENSE)

</div>

<div align="center">

  <a href="docs/demo/lyra-demo.mp4">
    <img src="docs/demo/lyra-demo.webp" alt="Lyra demo: the player, the settings and the miniplayer" width="900">
  </a>

  <p><em>Player, settings and miniplayer in about 13 seconds, without sound. Click the preview for the MP4.</em></p>

</div>

> **Attribution:** Lyra is a Rust port of [YouTube Music Desktop App](https://github.com/ytmdesktop/ytmdesktop) by NovusTheory and its contributors, under the same GPL-3.0 licence. It is not affiliated with YouTube or Google.

---

<div align="center">

## Naming &amp; Philosophy

</div>

| Product | Root | Meaning | Role |
| --- | --- | --- | --- |
| <img src="docs/brand/lyra-mark.svg" alt="Lyra" width="24" align="absmiddle"> **Lyra** | The constellation named after the lyre of Orpheus | Music, harmony, a small shape that is easy to find | YouTube Music on your desktop, without a second browser |

---

<div align="center">

## Features

</div>

| Area | What you get |
| --- | --- |
| **Listening** | Blocks ads, continues where you left off, softer volume steps |
| **Control** | Media keys, global shortcuts, tray menu, miniplayer, command line |
| **Look** | Zoom, your own CSS, always visible volume slider |
| **Connections** | Discord presence, Last.fm scrobbling, song notifications |
| **Companion API** | Compatible with ytmdesktop v1 for Stream Deck, phones and scripts |

<div align="center">

| Player | Miniplayer |
| --- | --- |
| <img src="docs/screenshots/player.png" alt="Lyra playing a song with the queue on the right" width="620"> | <img src="docs/screenshots/miniplayer.png" alt="Lyra miniplayer with progress ring, controls and volume" width="250"> |

<img src="docs/screenshots/settings.png" alt="Lyra settings, General page" width="560">

</div>

---

<div align="center">

## Quick Start

</div>

Download the file for your system from [Releases](https://github.com/aphelionhq/lyra/releases).

| System | File |
| --- | --- |
| Windows 10 and 11 | `*-setup.exe` or `*.msi` |
| macOS 12 and later | `*-macos-universal.dmg` |
| Debian, Ubuntu, Mint | `*.deb` |
| Fedora, openSUSE, RHEL | `*.rpm` |
| Other Linux | `*.AppImage` or `*.tar.gz` |

The builds are not signed yet, so macOS and Windows warn on first start. [How to open them](docs/architectures/04.RELEASE.md#unsigned-builds).

**Sign in:** choose "Sign In to YouTube Music" in the app menu or the tray. Use your password: passkeys do not work in Lyra yet.

**Control from a terminal** while Lyra runs:

```bash
lyra --playPause
lyra --next
lyra --miniplayer
```

<details>
<summary><strong>Build from source</strong></summary>

You need [Rust](https://rustup.rs). On Linux, also install the libraries listed in [`ci.yml`](.github/workflows/ci.yml).

```bash
git clone https://github.com/aphelionhq/lyra.git
cd lyra
cargo run
```

The repository uses SHA-256 object names, so you need Git 2.29 or later.

Settings and environment variables: [Project structure](docs/architectures/02.STRUCTURE-PROJECT.md).

</details>

---

## Ad blocking

No YouTube Premium? Lyra blocks the ads between songs for free accounts and when you are signed out. It is on by default, and you can switch it off in Settings, Playback. With Premium there are no ads to block, so nothing changes. Blocking ads is against the YouTube terms of service, and [Premium](https://music.youtube.com/music_premium) is the way to listen without ads that pays the artists.

## Companion API

```bash
curl http://127.0.0.1:9863/api/v1/command -H "Authorization: $TOKEN" \
  -H 'Content-Type: application/json' -d '{"command":"next"}'
```

The server is off until you turn it on. Once on, it can be reached from your network over plain HTTP. Routes, pairing and limits: [Companion API](docs/architectures/03.COMPANION-COMPAT.md).

## Documentation &amp; Contributing

- Documentation index: [`docs/README.md`](docs/README.md) · Architecture: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) · Git &amp; PR rules: [`docs/github/`](docs/github/)
- Guide for contributors: [CONTRIBUTING](https://github.com/aphelionhq/.github/blob/HEAD/CONTRIBUTING.md) · Report a vulnerability: [SECURITY](https://github.com/aphelionhq/.github/blob/HEAD/SECURITY.md)

```bash
git config core.hooksPath .githooks
scripts/new-branch.sh feat-my-change   # cuts LRA-NNN/feat-my-change from origin/develop
cargo test
```

## License &amp; Credits

Lyra is licensed under [GPL-3.0](LICENSE). It builds on the work of [ytmdesktop](https://github.com/ytmdesktop/ytmdesktop), [Tauri](https://github.com/tauri-apps/tauri) and [WRY](https://github.com/tauri-apps/wry). YouTube and YouTube Music are trademarks of Google LLC.
