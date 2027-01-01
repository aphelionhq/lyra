# Architecture

Lyra is one Rust process. It shows YouTube Music in the WebView of the operating system and adds what the website cannot do.

```mermaid
flowchart LR
    subgraph Page["music.youtube.com in the system WebView"]
        YTM[YouTube Music] <--> JS["inject/*.js"]
    end
    JS -- "ytm_event" --> Y["ytm.rs"]
    Y -- "eval" --> JS
    Y --> S[("AppState<br/>player, config, events")]
    S --> C["companion<br/>HTTP + Socket.IO :9863"]
    S --> D["discord"]
    S --> L["lastfm"]
    S --> N["notifications"]
    S <--> W["desktop<br/>tray, menus, shortcuts"]
    S <--> U["ui/*.html<br/>settings, miniplayer"]
    C <--> P["Phone, Stream Deck, scripts"]
```

## How state moves

1. `inject/hook.js` catches the player controller and the store while YouTube Music starts.
2. It sends changes to `ytm_event`. Progress goes at most once a second, and the store only when a used part changed.
3. `ytm.rs` checks sender and values, `player.rs` maps them to Lyra's own types, and `AppState.player` holds the result in a `watch` channel.
4. Every feature follows that channel and the config channel on its own. A setting works at once, without a restart.

Commands go back the other way: `ytm::execute` checks the name and the arguments and calls `inject/remote.js`.

## Invariants

1. **Only `ytm.rs` knows the browser engine and the page.** Another engine replaces this file and `inject/`.
2. **The remote page may call two commands**, `ytm_event` and `open_window` (`capabilities/youtube-music.json`). Everything it sends is treated as untrusted.
3. **No secret in the config file.** Companion tokens are stored as SHA-256. The Last.fm session is in the OS keychain.
4. **The companion API stays compatible with ytmdesktop v1**: routes, field names, error codes and rate limits.
5. **Own windows are plain HTML, CSS and JavaScript** under a strict content security policy. Text from the player is never parsed as HTML.

Details: [architectures/](architectures/).
