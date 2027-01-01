# AGENTS.md

Guidance for AI agents working in this repository (`ytm-desktop`, product name **Lyra**).

## What this is

A Rust (Tauri 2) port of [ytmdesktop](https://github.com/ytmdesktop/ytmdesktop). Read [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) before a structural change and [`docs/architectures/02.STRUCTURE-PROJECT.md`](docs/architectures/02.STRUCTURE-PROJECT.md) for the module map.

## Non-negotiables

1. **The remote page gets two commands**, `ytm_event` and `open_window`. Never widen `capabilities/youtube-music.json`, and validate everything the page sends.
2. **Keep the companion API compatible** with ytmdesktop v1: routes, fields, error codes, limits.
3. **No secrets in `config.json` or the logs.** Token hashes only, and the OS keychain for Last.fm.
4. **No HTML from the player.** `textContent` in `ui/`, DOM calls in `inject/`. YouTube Music enforces Trusted Types.
5. **Stay light.** No npm and no front-end framework. No polling where a channel or an observer works. Run `scripts/soak.py` after a change to the bridge.
6. **Keep the GPL-3.0 licence and the credit to ytmdesktop.**

## Traps

- `on_navigation` also runs for iframes and cannot tell them apart. The main frame is checked in `on_page_load`.
- WKWebView needs the Safari user agent, otherwise YouTube Music refuses the browser.
- The `keyring` crate falls back to a mock store when its platform features are off.

## Commands

```bash
scripts/cargo-cool.sh run                  # macOS: efficiency cores, two jobs
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
LYRA_TOKEN=... scripts/live-check.py       # drive the running app
scripts/soak.py 40                         # CPU and memory over 40 minutes
```

Release builds run in CI. Do not run them on the Mac.

## Conventions

Branches are `YTM-<number>/<type>-<description>` cut from `origin/develop` (`scripts/new-branch.sh`). Commits follow Conventional Commits in English without AI co-author trailers (`<= 72` characters). Both are enforced by `.githooks/` and `.github/workflows/lint_pr.yml`. See [`docs/github/`](docs/github/).
