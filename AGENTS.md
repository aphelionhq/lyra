# AGENTS.md

Guidance for AI agents working in this repository (`lyra`).

## What this is

A port of [ytmdesktop](https://github.com/ytmdesktop/ytmdesktop) in [Blood](https://github.com/anomalyco/blood), a pre-alpha language. Versions up to 0.1.0 were written in Rust, there is no Rust left. Read [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) before a structural change and [`docs/architectures/02.STRUCTURE-PROJECT.md`](docs/architectures/02.STRUCTURE-PROJECT.md) for the module map.

## Non-negotiables

1. **The remote page gets two commands**, `ytm_event` and `open_window`. Never widen that list in `src/bridge.blood`, and validate everything the page sends.
2. **Keep the companion API compatible** with ytmdesktop v1: routes, fields, error codes, limits.
3. **No secrets in `config.json` or the logs.** Token hashes only, and the OS keychain for Last.fm.
4. **No HTML from the player.** `textContent` in `ui/`, DOM calls in `inject/`. YouTube Music enforces Trusted Types.
5. **Stay light.** No npm and no front-end framework. No polling where a channel or an observer works. Run `scripts/soak.py` after a change to the bridge.
6. **Keep the GPL-3.0 licence and the credit to ytmdesktop.**

## Traps

- Blood changes without backward compatibility. `package.blood` pins the compiler. Read `~/.blood/toolchains/v<version>/share/skill/SKILL.md` before writing code, and `blood guide upgrading` before raising the pin.
- Call the host (`native/host.h`) on the main thread only. Workers use a channel and `HostWake.wake()`.
- `frames` covers iframes too. Narrow the page itself with `main_frames`, never with `frames` alone.
- Blood cannot embed files. `ui/` and `inject/` ship beside the program and are found from the host query `exe`, never from the working directory: a script from a foreign folder would run in the signed-in page.
- Links such as `lyra://play/<id>` arrive as the host event `link`, also at a cold start. Do not parse the process arguments for them.
- WKWebView needs the Safari user agent, otherwise YouTube Music refuses the browser.

## Commands

```bash
blood run
blood check
blood lint
blood test
scripts/host_mac_smoke/run.sh              # drive the macOS host, needs a desktop session and ffmpeg
LYRA_TOKEN=... scripts/live-check.py       # drive the running app
scripts/soak.py 40                         # CPU and memory over 40 minutes
```

Release builds run in CI. Do not run them on the Mac.

## Conventions

Branches are `LRA-<number>/<type>-<description>` cut from `origin/develop` (`scripts/new-branch.sh`). Commits follow Conventional Commits in English without AI co-author trailers (`<= 72` characters). Both are enforced by `.githooks/` and `.github/workflows/lint_pr.yml`. See [`docs/github/`](docs/github/).
