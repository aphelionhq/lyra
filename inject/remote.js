  function action(actionName, args, source = document.querySelector("ytmusic-app")) {
    const returnValue = [];
    source?.dispatchEvent(new CustomEvent("yt-action", {
      bubbles: true, composed: true, detail: { actionName, args, optionalAction: false, returnValue },
    }));
    return returnValue;
  }
  function service(endpoint, source = document.querySelector("ytmusic-app")) {
    return action("yt-service-request", [source, endpoint], source)[0]?.ajaxPromise;
  }
  function popup(renderer, source) {
    action("yt-open-popup-action", [{ openPopupAction: { popup: renderer, popupType: "DIALOG" } }, source], source);
  }
  function navigate(endpoint) {
    if (endpoint) document.dispatchEvent(new CustomEvent("yt-navigate", { detail: { endpoint } }));
  }
  function setVolume(volume) {
    if (!Number.isFinite(volume)) return;
    const value = Math.max(0, Math.min(100, volume));
    api()?.setVolume(value);
    store?.dispatch({ type: "SET_VOLUME", payload: value });
  }
  function toggleRating(status) {
    const snapshot = state();
    const renderer = overlay(snapshot);
    const active = like(snapshot, details()?.videoId) === status;
    const legacy = renderer?.actions?.[0]?.likeButtonRenderer;
    let endpoint;
    if (legacy) {
      endpoint = legacy.serviceEndpoints?.find(entry => entry.likeEndpoint?.status === (active ? "INDIFFERENT" : status));
    } else {
      const key = status === "LIKE" ? "likeButtonViewModel" : "dislikeButtonViewModel";
      const view = segmented(renderer)?.[key]?.[key]?.toggleButtonViewModel?.toggleButtonViewModel;
      endpoint = view?.[active ? "toggledButtonViewModel" : "defaultButtonViewModel"]?.buttonViewModel?.onTap?.innertubeCommand;
    }
    if (endpoint) return service(endpoint);
  }
  function execute([command, value]) {
    if (command === "navigate") {
      releaseAutoplay();
      return navigate(value);
    }
    const player = api();
    if (!store || !player?.isReady?.()) return;
    const queue = () => state()?.queue;
    const dispatch = (type, payload) => store.dispatch({ type, payload });
    const play = () => { releaseAutoplay(); player.playVideo(); };
    const mute = muted => { if (muted) player.mute(); else player.unMute(); dispatch("SET_MUTED", muted); };
    switch (command) {
      case "playPause": return player.getPlayerState() === 1 ? player.pauseVideo() : play();
      case "play": return play();
      case "pause": return player.pauseVideo();
      case "next": releaseAutoplay(); return player.nextVideo();
      case "previous": releaseAutoplay(); return player.previousVideo();
      case "toggleLike": return toggleRating("LIKE");
      case "toggleDislike": return toggleRating("DISLIKE");
      case "volumeUp": return setVolume(player.getVolume() + 10);
      case "volumeDown": return setVolume(player.getVolume() - 10);
      case "setVolume": return setVolume(value);
      case "mute": return mute(true);
      case "unmute": return mute(false);
      case "toggleMute": return mute(!player.isMuted());
      case "repeatMode": return dispatch("SET_REPEAT", value);
      case "cycleRepeatMode": {
        const mode = { NONE: "ALL", ALL: "ONE", ONE: "NONE" }[queue()?.repeatMode];
        if (mode) return dispatch("SET_REPEAT", mode);
        break;
      }
      case "seekTo": return player.seekTo(value);
      case "shuffle": return controller.queue.shuffle();
      case "playQueueIndex": {
        const current = queue();
        const length = current?.items?.length ?? 0;
        const item = value < length ? current.items[value] : current?.automixItems?.[value - length];
        const watchEndpoint = primary(item)?.navigationEndpoint?.watchEndpoint;
        if (watchEndpoint) { releaseAutoplay(); navigate({ watchEndpoint }); }
        break;
      }
      case "queueAdd": {
        const { index, ...queueTarget } = value;
        return service({ queueAddEndpoint: { queueTarget } })?.then(response => {
          const items = response?.data?.queueDatas?.map(data => data.content);
          const current = queue();
          if (!items?.length || !current || index > current.items.length) return;
          dispatch("ADD_ITEMS", { nextQueueItemId: current.nextQueueItemId, index, items,
            shuffleEnabled: current.shuffleEnabled, shouldAssignIds: true });
        });
      }
      case "queueRemove": if (value < (queue()?.items?.length ?? 0)) dispatch("REMOVE_ITEM", value); break;
      case "queueMove": {
        const length = queue()?.items?.length ?? 0;
        if (value.fromIndex < length && value.toIndex < length) dispatch("MOVE_ITEM", value);
        break;
      }
    }
  }
  async function playlistRenderer(videoId, source) {
    if (!videoId) return;
    const response = await service({ addToPlaylistEndpoint: { videoId } }, source);
    return response?.data?.contents?.[0]?.addToPlaylistRenderer;
  }
  async function listPlaylists(id) {
    try {
      const renderer = await playlistRenderer(details()?.videoId);
      const items = renderer?.playlists;
      send("playlists", id, renderer ? (items ?? []).slice(0, 2048).flatMap(item => {
        const playlist = item?.playlistAddToOptionRenderer;
        return playlist?.playlistId ? [{ id: playlist.playlistId, title: runs(playlist.title) }] : [];
      }) : null);
    } catch (error) { report(error); send("playlists", id, null); }
  }
  async function observePlaylist(event) {
    const data = event.detail;
    if (data?.actionName === "yt-service-request" && data.args?.[1]?.createPlaylistServiceEndpoint) {
      const title = data.args[2]?.create_playlist_title;
      const response = await data.returnValue?.[0]?.ajaxPromise;
      const id = response?.data?.playlistId;
      if (id && typeof title === "string") send("playlistCreated", { id, title });
    } else if (data?.actionName === "yt-handle-playlist-deletion-command") {
      const id = data.args?.[0]?.handlePlaylistDeletionCommand?.playlistId;
      if (id) send("playlistDeleted", id);
    }
  }
