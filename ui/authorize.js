'use strict';

const { invoke } = window.__TAURI__.core;
const id = new URLSearchParams(window.location.search).get('id');
const deny = document.getElementById('deny');
const allow = document.getElementById('allow');
const status = document.getElementById('status');

async function decide(approved) {
  deny.disabled = allow.disabled = true;
  try {
    await invoke('companion_decide', { id, allow: approved });
  } catch {
    status.textContent = 'Could not send your decision. Close the window to deny access.';
  }
}

deny.addEventListener('click', () => decide(false));
allow.addEventListener('click', () => decide(true));

(async () => {
  try {
    const pending = await invoke('companion_pending', { id });
    if (pending) {
      document.getElementById('app-name').textContent = pending.appName;
      document.getElementById('pairing-code').textContent = pending.code;
      deny.disabled = allow.disabled = false;
      deny.focus();
      return;
    }
  } catch {
    // A closed or expired request can no longer be approved.
  }
  status.textContent = 'This request is no longer available.';
})();
