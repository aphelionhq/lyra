# Architecture

Lyra is one native process written in [Blood](https://github.com/anomalyco/blood). It shows YouTube Music in the WebView of the operating system and adds what the website cannot do. A small host in `native/` owns everything that needs the C or Objective-C API of the system.

```mermaid
flowchart LR
    subgraph Page["music.youtube.com in the system WebView"]
        YTM[YouTube Music] <--> JS["inject/*.js"]
    end
    subgraph Main["Main thread"]
        H["native host<br/>windows, tray, shortcuts, keychain"]
        M["main.blood<br/>state and event loop"]
    end
    JS -- "message" --> H
    H -- "event" --> M
    M -- "call" --> H
    H -- "eval" --> JS
    U["ui/*.html<br/>settings, miniplayer"] <--> H
    M <-- "channels" --> C["companion<br/>HTTP + Socket.IO :9863"]
    M <-- "channels" --> D["discord"]
    M <-- "channels" --> L["lastfm, updates"]
    C <--> P["Phone, Stream Deck, scripts"]
```

## How state moves

1. `inject/hook.js` catches the player controller and the store while YouTube Music starts.
2. It sends changes as `ytm_event`. Progress goes at most once a second, and the store only when a used part changed.
3. The host adds the window and the page address and queues an event. `bridge.blood` checks both and every value, `player.blood` maps them to Lyra's own types.
4. `main.blood` owns the state. It passes changes on to the windows and to the workers that are switched on. A setting works at once, without a restart.

Commands go back the other way: `bridge.blood` checks the name and the arguments and calls `inject/remote.js`.

## Invariants

1. **The host holds no application logic.** It reports events and carries out calls, both listed in `native/host.h`. Another system needs one new file there.
2. **The main thread owns the state and the host.** Workers only send messages and wake the loop, so nothing is polled.
3. **The remote page may call two commands**, `ytm_event` and `open_window`. Everything it sends is treated as untrusted.
4. **No secret in the config file.** Companion tokens are stored as SHA-256. The Last.fm session is in the OS keychain.
5. **The companion API stays compatible with ytmdesktop v1**: routes, field names, error codes and rate limits.
6. **Own windows are plain HTML, CSS and JavaScript** under a strict content security policy. Text from the player is never parsed as HTML, and text put into a script is JSON-encoded first.

Details: [architectures/](architectures/).
