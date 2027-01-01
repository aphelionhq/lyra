# Lyra Documentation

Central index for Lyra's architecture, player bridge, release workflow and visual assets.

## Architecture & Operations

| Document | Covers |
| --- | --- |
| [ARCHITECTURE.md](ARCHITECTURE.md) | System boundaries, invariants, end-to-end Mermaid topology |
| [01.OVERVIEW.md](architectures/01.OVERVIEW.md) | Why a system WebView, what runs where, limits |
| [02.STRUCTURE-PROJECT.md](architectures/02.STRUCTURE-PROJECT.md) | Directory layout, module map, settings, environment variables |
| [03.COMPANION-COMPAT.md](architectures/03.COMPANION-COMPAT.md) | Companion API v1: routes, pairing, realtime events, differences from ytmdesktop |
| [04.RELEASE.md](architectures/04.RELEASE.md) | Installers per system, CI release build, unsigned builds |

## Git & Release Workflow

| Document | Covers |
| --- | --- |
| [01.GIT-COMMIT.md](github/01.GIT-COMMIT.md) | Conventional Commit rules and `.githooks/commit-msg` |
| [02.GIT-BRANCH.md](github/02.GIT-BRANCH.md) | `develop`, `master`, `LRA-NNN/<type>-*` branches, release and hotfix |
| [03.GIT-PR-FLOW.md](github/03.GIT-PR-FLOW.md) | PR flow (`LRA-NNN` -> `develop` -> `release/X.Y.Z` -> `master`), CI & versioning |

## Media & Brand

- **Brand mark**: [`lyra-mark.svg`](brand/lyra-mark.svg), [`favicon.ico`](brand/favicon.ico)
- **App icons**: `icons/icon.icns` has the margin macOS expects (824 of 1024 pixels). `icon.ico` and the PNG files fill the canvas, as Windows and Linux expect
- **Screenshots**: [`docs/screenshots/`](screenshots/), captured from the running macOS app
- **Demo video**: [`docs/demo/`](demo/)
