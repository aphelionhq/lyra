  const svgPaths = {
    back: "m12 5-7 7 7 7M5 12h14", forward: "m12 5 7 7-7 7M5 12h14",
    mini: "M3 5h18v14H3zM12 12h7v5h-7z",
    settings: "M10 4h4l.8 2.4 2 .9 2.4-.7 2 3.5-1.7 1.8v2.2l1.7 1.8-2 3.5-2.4-.7-2 .9L14 22h-4l-.8-2.4-2-.9-2.4.7-2-3.5 1.7-1.8v-2.2l-1.7-1.8 2-3.5 2.4.7 2-.9z M15 13a3 3 0 1 0-6 0 3 3 0 0 0 6 0z",
    library: "M5 20V5h14v15M5 20h14M9 12h6m-3-3v6",
    saved: "M5 20V5h14v15M5 20h14M9 12l2 2 4-4",
    playlist: "M4 6h16M4 11h12M4 16h8m6-3v8m-4-4h8",
  };
  const shellCss = `
    .lyra-tools { display: inline-flex; align-items: center; gap: 4px; }
    .lyra-nav-arrows { margin-inline: 12px; }
    .lyra-icon { display: inline-grid; place-items: center; box-sizing: border-box; width: 32px; height: 32px;
      padding: 0; border: 0; border-radius: 50%; background: transparent;
      color: var(--ytmusic-color-white1, #fff); opacity: .72; cursor: pointer; }
    .lyra-icon[hidden], .lyra-lyrics [hidden] { display: none; }
    .lyra-icon:hover:not(:disabled), .lyra-icon[aria-pressed="true"] { opacity: 1; background: var(--ytmusic-overlay-background-medium, #ffffff1f); }
    .lyra-icon:focus-visible, .lyra-lyrics button:focus-visible, .lyra-timer:focus-visible { outline: 2px solid currentColor; outline-offset: 2px; }
    .lyra-icon:disabled { opacity: .3; cursor: default; }
    .lyra-timer { width: 36px; background: transparent; border: none; font: inherit; color: inherit; cursor: pointer; }
    .lyra-timer option { background: var(--ytmusic-menu-background, #212121); color: var(--ytmusic-color-white1, #fff); }
    #history-link .history-button { display: inline-block !important; }
    .lyra-volume-slider ytmusic-player-bar #volume-slider { opacity: 1 !important; pointer-events: auto !important; }
    .lyra-lyrics { margin-block: 16px 32px; }
    .lyra-lyrics .lyra-line { display: block; border: 0; padding: 0; margin-block: 0 16px; background: none;
      color: inherit; font: inherit; font-size: 24px; text-align: start; opacity: .7; cursor: pointer; }
    .lyra-lyrics .active { opacity: 1; }
    .lyra-lyrics-resume { position: sticky; bottom: 16px; cursor: pointer; }
  `;
  function pathIcon(path) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    for (const [key, value] of Object.entries({ width: 18, height: 18, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", "stroke-width": 1.5, "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" })) {
      svg.setAttribute(key, value);
    }
    const element = document.createElementNS(ns, "path");
    element.setAttribute("d", path);
    svg.append(element);
    return svg;
  }
  function iconButton(label, icon, handler) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "lyra-icon";
    button.title = label;
    button.setAttribute("aria-label", label);
    button.append(pathIcon(svgPaths[icon]));
    button.addEventListener("click", guard(handler));
    return button;
  }
  function tools(...buttons) {
    const holder = document.createElement("span");
    holder.className = "lyra-tools";
    holder.append(...buttons);
    return holder;
  }
  function style(id, css) {
    if (!document.head) return;
    const current = document.getElementById(id);
    if (typeof css !== "string") { current?.remove(); return; }
    const node = current ?? document.createElement("style");
    node.id = id;
    if (node.textContent !== css) node.textContent = css;
    if (!current) document.head.append(node);
  }
  const originalVolume = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "volume");
  let ratioEnabled = false;
  function volumeRatio(enabled) {
    if (enabled === ratioEnabled) return;
    const proto = HTMLMediaElement.prototype;
    const remembered = new WeakMap();
    const media = [...document.querySelectorAll("audio, video")].map(element => [element, element.volume]);
    if (enabled) {
      // Cubic taper follows the upstream volume-ratio integration by Marco Pfeiffer.
      Object.defineProperty(proto, "volume", { ...originalVolume,
        get() {
          const current = originalVolume.get.call(this);
          const previous = remembered.get(this);
          return previous !== undefined && Math.abs(previous ** 3 - current) < 1e-8 ? previous : Math.cbrt(current);
        },
        set(volume) {
          const input = Number(volume);
          if (!(input >= 0 && input <= 1)) return originalVolume.set.call(this, volume);
          originalVolume.set.call(this, input ** 3);
          remembered.set(this, input);
        },
      });
    } else Object.defineProperty(proto, "volume", originalVolume);
    ratioEnabled = enabled;
    for (const [element, volume] of media) element.volume = volume;
    const player = api();
    if (player?.isReady?.()) setVolume(player.getVolume());
  }
  let options = {};
  function configure(next) {
    options = next;
    document.documentElement?.classList.toggle("lyra-volume-slider", next.volumeSlider === true);
    style("lyra-custom-css", next.css);
    volumeRatio(next.ratio === true);
    blockAds = next.blockAds === true;
  }

  let back, forward, arrows, navTools, playerTools, library, playlist, timer, timerTimeout, domTimer;
  let activeLibrary, currentVideoId;
  let fallbackIndex = 0, fallbackMaximum = 0;
  function reconcileArrows() {
    if (!back) return;
    back.disabled = window.navigation?.canGoBack === false || (!window.navigation && history.length <= 1);
    forward.disabled = window.navigation ? !window.navigation.canGoForward : fallbackIndex >= fallbackMaximum;
  }
  function watchNavigation() {
    let lastUrl = location.href;
    const changed = guard(() => {
      if (location.href !== lastUrl) {
        lastUrl = location.href;
        releaseAutoplay();
        send("navigation", lastUrl);
      }
      reconcileArrows();
    });
    if (window.navigation) {
      window.navigation.addEventListener("currententrychange", changed);
    } else {
      const key = "__lyraHistoryIndex";
      const replace = history.replaceState;
      const push = history.pushState;
      const stamp = (value, index) => value && typeof value === "object" && !Array.isArray(value) ? { ...value, [key]: index } : value;
      history.replaceState = function (data, ...args) {
        const result = Reflect.apply(replace, this, [stamp(data, fallbackIndex), ...args]);
        changed();
        return result;
      };
      history.pushState = function (data, ...args) {
        const next = fallbackIndex + 1;
        const result = Reflect.apply(push, this, [stamp(data, next), ...args]);
        fallbackMaximum = fallbackIndex = next;
        changed();
        return result;
      };
      window.addEventListener("popstate", guard(event => {
        fallbackIndex = Number.isInteger(event.state?.[key]) ? event.state[key] : 0;
        changed();
      }));
    }
    window.addEventListener("hashchange", changed);
    document.addEventListener("yt-navigate-finish", changed);
  }
  function mountControls() {
    domTimer = undefined;
    style("lyra-base-style", shellCss);
    style("lyra-custom-css", options.css);
    document.documentElement?.classList.toggle("lyra-volume-slider", options.volumeSlider === true);
    const bar = document.querySelector("ytmusic-nav-bar");
    if (bar) {
      const pivot = bar.querySelector("ytmusic-pivot-bar-renderer");
      const logo = bar.querySelector("ytmusic-logo");
      const right = bar.querySelector(".right-content, #right-content");
      if (!arrows.isConnected) {
        if (pivot) pivot.prepend(arrows);
        else logo?.after(arrows);
      }
      if (!navTools.isConnected) {
        if (right) right.prepend(navTools);
        else if (arrows.isConnected) arrows.after(navTools);
        else bar.append(navTools);
      }
    }
    const playerBar = document.querySelector("ytmusic-app-layout > ytmusic-player-bar, ytmusic-player-bar");
    if (playerBar && !playerTools.isConnected) {
      const likeButton = playerBar.querySelector("ytmusic-like-button-renderer, segmented-like-dislike-button-view-model");
      if (likeButton) likeButton.after(playerTools);
      else playerBar.querySelector(".middle-controls-buttons, .right-controls-buttons")?.prepend(playerTools);
      syncPlayerControls(state(), details());
    }
    reconcileArrows();
    mountLyrics();
  }
  function setupDom() {
    back = iconButton("Go back", "back", () => history.back());
    forward = iconButton("Go forward", "forward", () => history.forward());
    arrows = tools(back, forward);
    arrows.classList.add("lyra-nav-arrows");
    navTools = tools(iconButton("Open miniplayer", "mini", () => invoke("open_window", { name: "miniplayer" })),
      iconButton("Open Lyra settings", "settings", () => invoke("open_window", { name: "settings" })));
    library = iconButton("Save to library", "library", async () => {
      if (!activeLibrary) return;
      const { defaultToken, currentToken, toggled } = activeLibrary;
      if (!currentToken) return;
      const pending = service({ feedbackEndpoint: { feedbackToken: currentToken } }, library);
      if (!pending) return;
      await pending;
      store.dispatch({ type: "SET_FEEDBACK_TOGGLE_STATE", payload: { defaultEndpointFeedbackToken: defaultToken, isToggled: !toggled } });
    });
    playlist = iconButton("Save to playlist", "playlist", async () => {
      const renderer = await playlistRenderer(currentVideoId, playlist);
      if (renderer) popup({ addToPlaylistRenderer: renderer }, playlist);
    });
    timer = document.createElement("select");
    timer.className = "lyra-timer";
    timer.setAttribute("aria-label", "Sleep timer");
    timer.title = "Sleep timer off";
    for (const value of [0, 5, 10, 15, 30, 45, 60]) {
      const option = document.createElement("option");
      option.value = value;
      option.textContent = value ? `${value} min` : "Off";
      timer.append(option);
    }
    timer.addEventListener("change", guard(() => {
      clearTimeout(timerTimeout);
      const minutes = Number(timer.value);
      timer.title = minutes ? `Sleep timer: ${minutes} min` : "Sleep timer off";
      if (minutes) timerTimeout = setTimeout(guard(() => {
        timer.value = "0";
        timer.title = "Sleep timer off";
        if (api()?.getPlayerState() === 1) api().pauseVideo();
      }), minutes * 60000);
    }));
    playlist.hidden = library.hidden = true;
    playerTools = tools(library, playlist, timer);
    const startObserving = guard(() => {
      mountControls();
      const observer = new MutationObserver(guard(records => {
        if (domTimer === undefined && records.some(record => [...record.addedNodes, ...record.removedNodes].some(node => node.nodeType === 1))) {
          domTimer = setTimeout(guard(mountControls), 200);
        }
      }));
      observer.observe(document.body, { childList: true, subtree: true });
    });
    if (document.body) startObserving();
    else document.addEventListener("DOMContentLoaded", startObserving, { once: true });
  }
  function syncPlayerControls(snapshot, video) {
    if (!library) return;
    currentVideoId = video?.videoId;
    playlist.hidden = !currentVideoId;
    const menu = document.querySelector("ytmusic-player-bar")?.getMenuRenderer?.();
    const item = menu?.items?.map(item => item.toggleMenuServiceItemRenderer).find(item =>
      ["LIBRARY_ADD", "LIBRARY_SAVED"].includes(item?.defaultIcon?.iconType));
    const defaultToken = item?.defaultServiceEndpoint?.feedbackEndpoint?.feedbackToken;
    library.hidden = !defaultToken;
    if (!defaultToken) { activeLibrary = null; return; }
    const toggled = Boolean(snapshot?.toggleStates?.feedbackToggleStates?.[defaultToken]);
    const saved = (item.defaultIcon.iconType === "LIBRARY_SAVED") !== toggled;
    const currentToken = toggled ? item.toggledServiceEndpoint?.feedbackEndpoint?.feedbackToken : defaultToken;
    activeLibrary = { defaultToken, currentToken, toggled };
    const pressed = String(saved);
    if (library.getAttribute("aria-pressed") !== pressed) {
      library.setAttribute("aria-pressed", pressed);
      const label = saved ? "Remove from library" : "Save to library";
      library.setAttribute("aria-label", label);
      library.title = label;
      library.replaceChildren(pathIcon(svgPaths[saved ? "saved" : "library"]));
    }
  }

  let lyricPanel, lyricTarget, lyricId, lyricFetch, lyricLines = [], lyricActive, lyricProgress, lyricPaused, lyricResume;
  const lyricSelector = "#player-page #tab-renderer .ytmusic-tab-renderer[page-type='MUSIC_PAGE_TYPE_TRACK_LYRICS'] > #contents";
  function mountLyrics() {
    const target = lyricPanel && document.querySelector(lyricSelector);
    if (lyricTarget !== target) {
      restoreLyrics();
      if (!target) return;
      lyricTarget = target;
      target.addEventListener("wheel", pauseLyrics, { passive: true });
      target.addEventListener("touchmove", pauseLyrics, { passive: true });
    }
    if (target && !lyricPanel.isConnected) target.append(lyricPanel);
    if (target) {
      for (const node of target.children) {
        if (node !== lyricPanel && !node.hidden) { node.hidden = true; node.dataset.lyraHiddenLyric = "1"; }
      }
    }
  }
  function restoreLyrics() {
    lyricPanel?.remove();
    if (!lyricTarget) return;
    lyricTarget.removeEventListener("wheel", pauseLyrics);
    lyricTarget.removeEventListener("touchmove", pauseLyrics);
    for (const node of lyricTarget.querySelectorAll("[data-lyra-hidden-lyric]")) {
      node.hidden = false;
      delete node.dataset.lyraHiddenLyric;
    }
    lyricTarget = undefined;
  }
  function pauseLyrics() {
    lyricPaused = true;
    if (lyricResume) lyricResume.hidden = false;
  }
  function centerLyric() {
    if (!lyricPaused && lyricActive && lyricPanel?.isConnected) lyricActive.scrollIntoView({ block: "center", behavior: "instant" });
  }
  function updateLyricProgress(value) {
    lyricProgress = value;
    if (!lyricPanel?.isConnected) return;
    const ms = value * 1000;
    let left = 0, right = lyricLines.length;
    while (left < right) {
      const mid = (left + right) >>> 1;
      if (lyricLines[mid].start <= ms) left = mid + 1;
      else right = mid;
    }
    const line = lyricLines[left - 1];
    const next = line && ms < line.end ? line.element : undefined;
    if (next === lyricActive) return;
    lyricActive?.classList.remove("active");
    lyricActive = next;
    next?.classList.add("active");
    centerLyric();
  }
  async function loadLyrics(id, abort) {
    try {
      const response = await fetch("/youtubei/v1/browse", { method: "POST", credentials: "omit", signal: abort.signal,
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ browseId: id, context: { client: { clientName: "ANDROID_MUSIC", clientVersion: "7.12.5" } } }) });
      if (!response.ok || abort.signal.aborted) return;
      const json = await response.json();
      if (abort.signal.aborted || lyricId !== id) return;
      const data = json.contents?.elementRenderer?.newElement?.type?.componentType?.model?.timedLyricsModel?.lyricsData;
      if (!Array.isArray(data?.timedLyricsData)) return;
      lyricLines = data.timedLyricsData.slice(0, 1000).flatMap(line => {
        const start = Number(line?.cueRange?.startTimeMilliseconds);
        const end = Number(line?.cueRange?.endTimeMilliseconds);
        if (!Number.isFinite(start) || start < 0 || !Number.isFinite(end) || end <= start || typeof line.lyricLine !== "string") return [];
        const element = document.createElement("button");
        element.type = "button";
        element.className = "lyra-line";
        element.textContent = line.lyricLine;
        element.addEventListener("click", guard(() => {
          lyricResume.hidden = true;
          lyricPaused = false;
          api()?.seekTo(start / 1000);
        }));
        return [{ start, end, element }];
      }).sort((a, b) => a.start - b.start);
      if (!lyricLines.length) return;
      lyricPanel = document.createElement("div");
      lyricPanel.className = "lyra-lyrics";
      const source = document.createElement("p");
      source.textContent = typeof data.sourceMessage === "string" ? data.sourceMessage : "";
      lyricResume = document.createElement("button");
      lyricResume.type = "button";
      lyricResume.className = "lyra-lyrics-resume";
      lyricResume.textContent = "Sync to playback";
      lyricResume.hidden = true;
      lyricResume.addEventListener("click", guard(() => { lyricPaused = false; lyricResume.hidden = true; centerLyric(); }));
      lyricPanel.append(...lyricLines.map(line => line.element), source, lyricResume);
      mountLyrics();
      if (Number.isFinite(lyricProgress)) updateLyricProgress(lyricProgress);
    } catch (error) { if (!abort.signal.aborted) report(error); }
  }
  function syncExtras(snapshot, video) {
    guard(syncPlayerControls)(snapshot, video);
    const tabs = snapshot.playerPage?.playerPageTabs;
    const selected = tabs?.[snapshot.playerPage.playerPageTabSelectedIndex];
    const browseId = selected?.tabRenderer?.endpoint?.browseEndpoint?.browseId;
    const id = video?.musicVideoType !== "MUSIC_VIDEO_TYPE_OMV" && /^MPLY[\w-]+$/.test(browseId ?? "") ? browseId : undefined;
    if (lyricId === id) return;
    lyricFetch?.abort();
    restoreLyrics();
    lyricPanel = lyricActive = undefined;
    lyricId = id;
    lyricPaused = false;
    if (id) {
      lyricFetch = new AbortController();
      loadLyrics(id, lyricFetch);
    }
  }
