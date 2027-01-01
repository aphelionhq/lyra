// Connects a page to Lyra. `post` is the message channel of the WebView, the host knows the sender.
(() => {
  "use strict";
  if (window !== window.top) return;
  const channel = window.webkit?.messageHandlers?.lyra ?? window.chrome?.webview;
  if (!channel) return;
  const post = channel.postMessage.bind(channel);
  const waiting = new Map(), listeners = new Map();
  let next = 0;
  const invoke = (command, payload = {}) => new Promise((resolve, reject) => {
    const id = ++next;
    waiting.set(id, { resolve, reject });
    post(JSON.stringify({ id, command, payload }));
  });
  const listen = (name, callback) => {
    if (!listeners.has(name)) listeners.set(name, new Set());
    listeners.get(name).add(callback);
  };
  const host = Object.freeze({
    invoke, listen,
    reply(id, ok, value) {
      const request = waiting.get(id);
      waiting.delete(id);
      if (ok) request?.resolve(value); else request?.reject(value);
    },
    emit(name, payload) { for (const callback of listeners.get(name) ?? []) callback({ payload }); },
  });
  Object.defineProperty(window, "__lyraHost", { value: host });
})();
