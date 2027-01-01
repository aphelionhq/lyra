  // Ads reach the page as fields of the player response, next to the song. Removing those
  // fields before YouTube Music reads them means no ad is ever requested. Premium responses
  // have none, so nothing changes there.
  const adFields = ["adPlacements", "playerAds", "adSlots", "adBreakHeartbeatParams"];
  let blockAds = false;
  function dropAds(data) {
    if (!blockAds || data === null || typeof data !== "object") return data;
    for (const response of [data, data.playerResponse, ...(Array.isArray(data) ? data.map(part => part?.playerResponse) : [])]) {
      if (response && typeof response === "object") for (const field of adFields) delete response[field];
    }
    return data;
  }
  function installAdblock(enabled) {
    blockAds = enabled;
    const parse = JSON.parse;
    JSON.parse = function (...args) { return dropAds(Reflect.apply(parse, this, args)); };
    const json = Response.prototype.json;
    Response.prototype.json = function () { return Reflect.apply(json, this, []).then(dropAds); };
    let initial;
    Object.defineProperty(window, "ytInitialPlayerResponse", {
      configurable: true,
      get: () => initial,
      set: value => { initial = dropAds(value); },
    });
  }
  // Safety net for an ad that still starts: jump to its end.
  function skipAd(playing) {
    if (!blockAds || !playing) return;
    for (const media of document.querySelectorAll("#movie_player.ad-showing video, .ad-interrupting video")) {
      if (Number.isFinite(media.duration) && media.currentTime < media.duration - 0.1) media.currentTime = media.duration;
    }
    document.querySelector(".ytp-ad-skip-button, .ytp-ad-skip-button-modern, .ytp-skip-ad-button")?.click();
  }
