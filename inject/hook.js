(() => {
  "use strict";
  if (window !== window.top || location.origin !== "https://music.youtube.com") return;

  let controller, store, blockAutoplay, initialState;
  let lastError = -Infinity;
  const api = () => controller?.playerApi;
  const state = () => store?.getState();
  const invoke = (command, payload) => window.__TAURI_INTERNALS__.invoke(command, payload);
  const send = (name, ...args) => {
    try { invoke("ytm_event", { name, args }).catch(() => {}); } catch {}
  };
  const report = error => {
    if (performance.now() - lastError < 30000) return;
    lastError = performance.now();
    send("error", "script", String(error?.stack ?? error).slice(0, 300));
  };
  const guard = callback => function (...args) {
    try {
      const result = callback.apply(this, args);
      return result?.then ? result.catch(report) : result;
    } catch (error) { report(error); }
  };
  const primary = item => item?.playlistPanelVideoRenderer ??
    item?.playlistPanelVideoWrapperRenderer?.primaryRenderer?.playlistPanelVideoRenderer;
  const runs = value => (value?.runs ?? []).map(run => run.text ?? "").join("");
  const details = () => api()?.getPlayerResponse?.()?.videoDetails; // the method is missing until the player is ready
  const overlay = snapshot => snapshot?.playerPage?.playerOverlay?.playerOverlayRenderer;
  const segmented = view => view?.videoActionBar?.videoActionBarViewModel?.buttons?.[0]
    ?.buttonViewModel?.segmentedLikeDislikeButtonViewModel;
  const like = (snapshot, id) => snapshot?.likeStatus?.videos?.[id] ??
    overlay(snapshot)?.actions?.[0]?.likeButtonRenderer?.likeStatus ??
    segmented(overlay(snapshot))?.likeButtonViewModel?.likeButtonViewModel?.likeStatusEntity?.likeStatus ?? "INDIFFERENT";
  const thumb = value => ({ thumbnails: value?.thumbnails?.slice(0, 32).map(({ url, width, height }) => ({ url, width, height })) });
  const textRuns = value => ({ runs: value?.runs?.slice(0, 64).map(({ text }) => ({ text })) });
  const slimRenderer = item => ({
    videoId: item?.videoId, selected: item?.selected, thumbnail: thumb(item?.thumbnail),
    title: textRuns(item?.title), shortBylineText: textRuns(item?.shortBylineText), lengthText: textRuns(item?.lengthText),
  });
  const slimItem = item => item?.playlistPanelVideoRenderer ? { playlistPanelVideoRenderer: slimRenderer(primary(item)) }
    : item?.playlistPanelVideoWrapperRenderer ? { playlistPanelVideoWrapperRenderer: {
      primaryRenderer: { playlistPanelVideoRenderer: slimRenderer(primary(item)) },
      counterpart: item.playlistPanelVideoWrapperRenderer.counterpart?.slice(0, 32).map(part => ({
        counterpartRenderer: { playlistPanelVideoRenderer: slimRenderer(primary(part?.counterpartRenderer)) },
      })),
    } } : null;
  let previousStore, sentStore, sentDetails, lastMetadataInputs, progressTimer, latestProgress, lastProgress = -Infinity;
  let storeTimer, previousExtras;
  function updateStore() {
    storeTimer = undefined;
    const snapshot = state();
    if (!snapshot) return;
    if (snapshot.castStatus?.castAvailable) store.dispatch({ type: "SET_CAST_AVAILABLE", payload: false });
    const queue = snapshot.queue;
    const video = details();
    const status = like(snapshot, video?.videoId);
    const { volume, muted, adPlaying } = snapshot.player ?? {};
    skipAd(adPlaying);
    const slices = [queue?.items, queue?.automixItems, queue?.autoplay, queue?.isGenerating, queue?.isInfinite,
      queue?.repeatMode, queue?.shuffleEnabled, status, volume, muted, adPlaying, Boolean(queue)];
    if (!previousStore || slices.some((value, i) => value !== previousStore[i])) {
      const payload = [queue ? {
        items: queue.items?.slice(0, 2048).map(slimItem), automixItems: queue.automixItems?.slice(0, 2048).map(slimItem),
        autoplay: queue.autoplay, isGenerating: queue.isGenerating, isInfinite: queue.isInfinite,
        repeatMode: queue.repeatMode, shuffleEnabled: queue.shuffleEnabled,
      } : null, status, volume ?? null, muted ?? null, adPlaying ?? null];
      const fingerprint = JSON.stringify(payload);
      if (fingerprint !== sentStore) {
        sentStore = fingerprint;
        send("updateFromStore", ...payload);
      }
      previousStore = slices;
    }
    const playlist = api()?.getPlaylistId?.();
    const metadataInputs = [video, queue?.items, playlist, status];
    if (!lastMetadataInputs || metadataInputs.some((value, i) => value !== lastMetadataInputs[i])) {
      lastMetadataInputs = metadataInputs;
      updateDetails(video, playlist, queue, status).catch(report);
    }
    const extras = [queue?.items, video?.videoId, video?.musicVideoType, snapshot.toggleStates,
      snapshot.playerPage?.playerPageTabs, snapshot.playerPage?.playerPageTabSelectedIndex];
    if (!previousExtras || extras.some((value, i) => value !== previousExtras[i])) {
      syncExtras(snapshot, video);
      previousExtras = extras;
    }
  }
  let metadataVersion = 0;
  async function updateDetails(video, playlist, queue, status) {
    if (!video?.videoId) return;
    const version = ++metadataVersion;
    const selected = primary(queue?.items?.find(item => primary(item)?.selected));
    const item = selected?.videoId === video.videoId ? selected : null;
    let album = null;
    for (const run of item?.longBylineText?.runs ?? []) {
      const browse = run.navigationEndpoint?.browseEndpoint;
      if (browse?.browseEndpointContextSupportedConfigs?.browseEndpointContextMusicConfig?.pageType === "MUSIC_PAGE_TYPE_ALBUM") {
        album = { id: browse.browseId, text: run.text };
      }
    }
    const { videoId, title, musicVideoType, isLive, author, channelId, lengthSeconds } = video;
    const mapped = { videoId, title: item?.title ? runs(item.title) : title, musicVideoType, isLive, author, channelId,
      lengthSeconds, thumbnail: thumb(item?.thumbnail ?? video.thumbnail) };
    const network = window.yt?.networkStatusManager?.instance?.sharedNetworkStatusManager;
    if (network && !network.isNetworkAvailable() && window.caches) {
      await Promise.all((mapped.thumbnail.thumbnails ?? []).map(async image => {
        try {
          const response = await caches.match(image.url);
          if (!response?.ok) return;
          const blob = await response.blob();
          if (blob.size > 180000 || !["image/jpeg", "image/png", "image/webp"].includes(blob.type)) return;
          image.url = await new Promise((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () => resolve(reader.result);
            reader.onerror = reject;
            reader.readAsDataURL(blob);
          });
        } catch (error) { report(error); }
      }));
    }
    if (version !== metadataVersion) return;
    const payload = [mapped, playlist || null, album, status, Boolean(item)];
    const fingerprint = JSON.stringify(payload);
    if (fingerprint !== sentDetails) {
      sentDetails = fingerprint;
      send("updateVideoDetails", ...payload);
    }
  }
  const scheduleStore = guard(() => {
    if (storeTimer === undefined) storeTimer = setTimeout(guard(updateStore), 120);
  });
  function flushProgress() {
    progressTimer = undefined;
    lastProgress = performance.now();
    send("updateVideoProgress", latestProgress);
  }
  function progress(value) {
    if (!Number.isFinite(value) || value < 0) return;
    latestProgress = value;
    const wait = 1000 - (performance.now() - lastProgress);
    if (progressTimer === undefined) {
      if (wait <= 0) flushProgress();
      else progressTimer = setTimeout(flushProgress, wait);
    }
    updateLyricProgress(value);
  }
  let restoreAutoplay;
  function releaseAutoplay() {
    blockAutoplay = false;
    restoreAutoplay?.();
    restoreAutoplay = undefined;
  }
  function installAutoplayGuard(restored) {
    if (location.href !== restored) return;
    try {
      if (sessionStorage.getItem("lyra-autoplay-guard")) return;
      sessionStorage.setItem("lyra-autoplay-guard", "1");
    } catch {}
    blockAutoplay = true;
    const media = HTMLMediaElement.prototype;
    const original = Object.getOwnPropertyDescriptor(media, "play");
    const patched = function (...args) {
      if (blockAutoplay && location.href === restored && !navigator.userActivation?.isActive) {
        return Promise.reject(new DOMException("Playback requires user activation", "NotAllowedError"));
      }
      return Reflect.apply(original.value, this, args);
    };
    Object.defineProperty(media, "play", { ...original, value: patched });
    const stopAutoplay = guard(event => {
      if (event.type === "play" && blockAutoplay && location.href === restored && event.target instanceof HTMLMediaElement) event.target.pause();
    });
    document.addEventListener("play", stopAutoplay, true);
    const allow = guard(event => {
      if (!event.isTrusted || (event.type === "keydown" && ![" ", "k", "Enter", "MediaPlayPause"].includes(event.key))) return;
      if (event.type === "keydown" || event.target?.closest?.("ytmusic-player-bar, ytmusic-player, #player-page, ytmusic-responsive-list-item-renderer, ytmusic-two-row-item-renderer")) releaseAutoplay();
    });
    for (const event of ["pointerup", "keydown"]) window.addEventListener(event, allow, true);
    restoreAutoplay = guard(() => {
      if (media.play === patched) Object.defineProperty(media, "play", original);
      document.removeEventListener("play", stopAutoplay, true);
      for (const event of ["pointerup", "keydown"]) window.removeEventListener(event, allow, true);
    });
  }

  function interceptProviders() {
    const original = Object.getOwnPropertyDescriptor(Map.prototype, "set");
    const wrapped = new WeakSet();
    const patched = function (key, value) {
      try {
        if (key?.name === "PLAYER_CONTROLLER_TOKEN" && typeof value?.useClass === "function" && !wrapped.has(value)) {
          value.useClass = new Proxy(value.useClass, { construct(target, args, receiver) {
            const instance = Reflect.construct(target, args, receiver);
            controller = instance;
            return instance;
          } });
          wrapped.add(value);
        } else if (key?.name === "STATE_STORE_TOKEN" && typeof value?.useFactory === "function" && !wrapped.has(value)) {
          value.useFactory = new Proxy(value.useFactory, { apply(target, receiver, args) {
            const instance = Reflect.apply(target, receiver, args);
            if (instance?.store) store = instance.store;
            return instance;
          } });
          wrapped.add(value);
        }
      } catch (error) { report(error); }
      return original.value.call(this, key, value);
    };
    Object.defineProperty(Map.prototype, "set", { ...original, value: patched });
    return () => { if (Map.prototype.set === patched) Object.defineProperty(Map.prototype, "set", original); };
  }

  function start(restored, adblock) {
    guard(installAdblock)(adblock);
    const unhook = interceptProviders();
    guard(installAutoplayGuard)(restored);
    guard(setupDom)();
    guard(watchNavigation)();
    Object.defineProperty(globalThis, "__lyra", { value: Object.freeze({
      configure: guard(configure), execute: guard(execute), playlists: guard(listPlaylists),
    }) });
    function reportDocument() { send("document", location.href); }
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", reportDocument, { once: true });
    else reportDocument();
    const started = performance.now();
    let warned = false;
    const wait = guard(() => {
      const player = api();
      if (!store || !player?.isReady?.()) {
        if (performance.now() - started > 20000 && !warned) { send("error", "hook"); warned = true; }
        setTimeout(wait, warned ? 2000 : 250);
        return;
      }
      unhook();
      const setState = guard(value => {
        if (value === 1 && blockAutoplay) { player.pauseVideo(); return; }
        if (initialState !== value) { initialState = value; send("updateVideoState", value); }
      });
      player.addEventListener("onStateChange", setState);
      player.addEventListener("onVideoProgress", guard(progress));
      player.addEventListener("onVideoDataChange", guard(event => {
        if (event?.playertype !== 1) return;
        if (event.type === "newdata") send("playerSignal", "NEW_PLAYBACK");
        if (["dataloaded", "dataupdated"].includes(event.type)) {
          lastMetadataInputs = undefined;
          scheduleStore();
        }
      }));
      store.subscribe(scheduleStore);
      window.addEventListener("yt-action", guard(observePlaylist));
      send("ready", location.href);
      scheduleStore();
      progress(player.getProgressState()?.current);
      setState(player.getPlayerState());
    });
    setTimeout(wait, 0);
  }
