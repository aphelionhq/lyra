'use strict';

const get = id => document.getElementById(id);
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const fields = new Map();
let config = {};
let memory = {};
let info = {};
let updateAvailable = false;
let tokenRequest = 0;

function make(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

async function perform(task) {
  get('notice').textContent = '';
  try { await task(); }
  catch (error) { get('notice').textContent = String(error); }
}

async function save(key, value) {
  await perform(async () => {
    try { await invoke('config_set', { key, value }); }
    catch (error) { render(); throw error; }
  });
}

function addField(parent, key, title, description = '', kind = 'checkbox', options) {
  const label = make('label', title);
  label.htmlFor = key;
  const hint = make('small', description);
  hint.id = `${key}-hint`;
  const status = make('small', '');
  status.id = `${key}-status`;
  const text = make('div');
  text.append(label, hint, status);
  const row = make('div', undefined, 'row');
  row.append(text);
  const input = make(kind === 'select' ? 'select' : 'input');
  input.id = key;
  input.disabled = true;
  input.setAttribute('aria-describedby', description ? `${hint.id} ${status.id}` : status.id);
  if (kind === 'select') {
    options.forEach((text, index) => {
      const option = make('option', text);
      option.value = index;
      input.append(option);
    });
    row.append(input);
  } else if (kind === 'range') {
    input.type = kind;
    [input.min, input.max, input.step] = options;
    const output = make('output');
    output.htmlFor = key;
    const ticks = make('span', undefined, 'ticks');
    ticks.setAttribute('aria-hidden', 'true');
    for (let i = 0; i < 11; i++) ticks.append(make('i'));
    const ruler = make('div', undefined, 'ruler');
    ruler.append(input, ticks);
    const measure = make('div', undefined, 'measure');
    measure.append(ruler, output);
    input.addEventListener('input', () => { output.value = `${input.value}%`; });
    row.append(measure);
    fields.set(key, { input, status, output });
  } else {
    input.type = kind === 'shortcut' ? 'text' : kind;
    row.append(input);
  }
  if (kind === 'shortcut') setupRecorder(input, status, key);
  else input.addEventListener('change', () => save(key, kind === 'checkbox' ? input.checked : Number(input.value)));
  if (!fields.has(key)) fields.set(key, { input, status });
  const container = get(parent);
  if (parent === 'companion') container.insertBefore(row, get('authorize').closest('.row'));
  else if (key === 'integrations.lastFMEnabled' || parent === 'developer') {
    container.insertBefore(row, container.querySelector('.row'));
  } else container.append(row);
}

function setupRecorder(input, status, key) {
  input.readOnly = true;
  input.placeholder = 'Not set';
  input.setAttribute('aria-describedby', `record-help ${status.id}`);
  input.addEventListener('focus', () => { input.dataset.recording = 'true'; });
  input.addEventListener('click', () => { input.dataset.recording = 'true'; });
  input.addEventListener('blur', () => { input.dataset.recording = 'false'; });
  input.addEventListener('keydown', event => {
    if (event.key === 'Tab' || event.isComposing) return;
    event.preventDefault();
    if (event.repeat) return;
    if (event.key === 'Escape') { input.dataset.recording = 'false'; return; }
    if (input.dataset.recording === 'false') {
      if (event.key === 'Enter' || event.key === ' ') input.dataset.recording = 'true';
      return;
    }
    const code = event.code;
    const usable = /^(Key[A-Z]|Digit[0-9]|Numpad([0-9]|Add|Subtract|Multiply|Divide|Decimal|Enter|Equal)|F([1-9]|1[0-9]|2[0-4])|Space|Arrow(Up|Down|Left|Right)|Home|End|PageUp|PageDown|Enter|Delete|Insert|Backquote|Backslash|BracketLeft|BracketRight|Comma|Period|Semicolon|Quote|Minus|Equal|Slash|Media(PlayPause|Play|Pause|Stop|TrackNext|TrackPrevious)|AudioVolume(Up|Down|Mute))$/;
    if (event.key !== 'Backspace' && !usable.test(code)) return;
    const binding = [event.metaKey && 'Command', event.ctrlKey && 'Control', event.altKey && 'Alt', event.shiftKey && 'Shift', code.replace(/^(?:Key|Digit|Arrow)/, '')].filter(Boolean).join('+');
    input.dataset.recording = 'false';
    save(key, event.key === 'Backspace' ? '' : binding);
  });
}

addField('general', 'general.hideToTrayOnClose', 'Hide in tray when closed');
addField('general', 'general.showNotificationOnSongChange', 'Notify on track change');
addField('general', 'general.startOnBoot', 'Start on login');
addField('general', 'general.startMinimized', 'Start hidden', 'Applies the next time Lyra starts');
addField('appearance', 'appearance.alwaysShowVolumeSlider', 'Always show volume slider');
addField('appearance', 'appearance.customCSSEnabled', 'Use custom CSS', 'Only load CSS files you trust');
const cssRow = make('div', undefined, 'row');
const cssText = make('div');
const cssPath = make('small', 'No file selected');
cssPath.id = 'css-path';
const cssButton = make('button', 'Choose CSS…');
cssButton.type = 'button';
cssButton.setAttribute('aria-describedby', cssPath.id);
cssButton.addEventListener('click', () => perform(() => invoke('pick_css')));
const cssClear = make('button', 'Clear file');
cssClear.type = 'button';
cssClear.addEventListener('click', () => save('appearance.customCSSPath', null));
const cssActions = make('div');
cssActions.append(cssButton, ' ', cssClear);
cssText.append(make('p', 'Custom CSS file'), cssPath);
cssRow.append(cssText, cssActions);
get('appearance').append(cssRow);
addField('appearance', 'appearance.zoom', 'YouTube Music zoom', '', 'range', [30, 300, 1]);
addField('appearance', 'appearance.trayIconStyle', 'Tray icon style', 'macOS uses the system template tint', 'select', ['Automatic', 'White', 'Black']);
addField('playback', 'playback.continueWhereYouLeftOff', 'Resume the previous track');
addField('playback', 'playback.continueWhereYouLeftOffPaused', 'Resume paused');
addField('playback', 'playback.progressInTaskbar', 'Track progress in taskbar or Dock');
addField('playback', 'playback.blockAds', 'Block ads', 'Has no effect with YouTube Premium, which has no ads');
addField('playback', 'playback.ratioVolume', 'Perceptual volume curve');
addField('companion', 'integrations.companionServerEnabled', 'Enable companion server');
addField('companion', 'integrations.companionServerCORSWildcardEnabled', 'Allow websites to contact the server', 'Leave off unless a trusted browser companion needs it');
addField('discord', 'integrations.discordPresenceEnabled', 'Share playback in Discord');
addField('lastfm', 'integrations.lastFMEnabled', 'Enable scrobbling');
addField('lastfm', 'lastfm.scrobblePercent', 'Scrobble after', 'Percentage of a track played', 'range', [50, 95, 1]);
for (const [key, text] of Object.entries({ playPause: 'Play / pause', next: 'Next track', previous: 'Previous track', thumbsUp: 'Toggle like', thumbsDown: 'Toggle dislike', volumeUp: 'Volume up', volumeDown: 'Volume down', volumeMute: 'Toggle mute', toggleShuffle: 'Shuffle', toggleRepeat: 'Cycle repeat' })) {
  addField('shortcuts', `shortcuts.${key}`, text, '', 'shortcut');
}
addField('developer', 'developer.enableDevTools', 'Enable developer tools');

function render() {
  for (const [key, { input, status, output }] of fields) {
    const [group, field] = key.split('.');
    const value = config[group]?.[field];
    if (input.type === 'checkbox') input.checked = Boolean(value);
    else if (value !== undefined) input.value = value;
    if (output) output.value = `${input.value}%`;
    input.disabled = value === undefined;
    status.textContent = group === 'shortcuts' && memory.shortcutsFailed?.includes(field) ? 'Could not register this shortcut' : '';
  }
  const stylesheet = config.appearance?.customCSSPath;
  cssPath.textContent = stylesheet || 'No file selected';
  cssClear.disabled = !stylesheet;
  fields.get('playback.continueWhereYouLeftOffPaused').input.disabled = !config.playback?.continueWhereYouLeftOff;
  fields.get('integrations.companionServerEnabled').status.textContent = memory.companionServerError || '';
  get('authorize').checked = Boolean(memory.companionServerAuthWindowEnabled);
  get('authorize').disabled = !config.integrations?.companionServerEnabled;
  fields.get('integrations.discordPresenceEnabled').status.textContent = memory.discordPresenceConnectionFailed ? 'Could not connect to Discord. Toggle off and on to retry.' : '';
  const available = info.lastFmAvailable === true;
  const enabled = available && config.integrations?.lastFMEnabled;
  const lastfm = fields.get('integrations.lastFMEnabled');
  lastfm.input.disabled ||= !available;
  lastfm.status.textContent = available ? (memory.lastFmStatus || '') : 'Unavailable: this build has no Last.fm credentials';
  fields.get('lastfm.scrobblePercent').input.disabled ||= !enabled;
  get('lastfm-account').hidden = !enabled;
  get('lastfm-account-status').textContent = memory.lastFmSignedIn ? 'Signed in' : 'Not signed in';
  get('lastfm-auth').hidden = Boolean(memory.lastFmSignedIn);
  get('lastfm-out').hidden = !memory.lastFmSignedIn;
}

async function refreshTokens() {
  const request = ++tokenRequest;
  try {
    const tokens = await invoke('companion_tokens');
    if (request !== tokenRequest) return;
    get('token-status').textContent = tokens.length ? '' : 'No authorized companions';
    get('tokens').replaceChildren(...tokens.map(token => {
      const row = make('li', undefined, 'row');
      const text = make('div', token.appName || token.appId || 'Companion');
      text.append(make('small', [token.appId, token.appVersion].filter(Boolean).join(' / ')));
      const button = make('button', 'Revoke');
      button.type = 'button';
      button.setAttribute('aria-label', `Revoke ${token.appName || token.appId || 'companion'}`);
      button.addEventListener('click', async () => {
        button.disabled = true;
        await perform(async () => { await invoke('companion_revoke', { id: token.id }); await refreshTokens(); });
        button.disabled = false;
      });
      row.append(text, button);
      return row;
    }));
  } catch (error) {
    if (request === tokenRequest) get('token-status').textContent = String(error);
  }
}

get('authorize').addEventListener('change', () => perform(async () => {
  try { await invoke('memory_set', { companionServerAuthWindowEnabled: get('authorize').checked }); }
  catch (error) { render(); throw error; }
}));
get('lastfm-auth').addEventListener('click', () => perform(async () => {
  const button = get('lastfm-auth');
  button.disabled = true;
  try { await invoke('lastfm_authenticate'); }
  finally { button.disabled = false; }
}));
get('lastfm-out').addEventListener('click', () => perform(async () => {
  await invoke('lastfm_sign_out');
  get('lastfm-auth').textContent = 'Authorize in browser';
}));
get('update').addEventListener('click', async () => {
  const button = get('update');
  const message = get('update-status');
  button.disabled = true;
  message.textContent = 'Checking GitHub…';
  try {
    const result = await invoke('check_update', { open: updateAvailable });
    updateAvailable = result.available;
    message.textContent = result.available ? `Version ${result.latest} is available` : result.latest ? 'Lyra is up to date' : 'No release published yet';
  } catch (error) { message.textContent = String(error); }
  button.textContent = updateAvailable ? 'Open release' : 'Check for updates';
  button.disabled = false;
});
get('restart').addEventListener('click', () => perform(() => invoke('restart')));

const sections = [...document.querySelectorAll('main > section')];
function showSection() {
  const id = location.hash.slice(1);
  const active = sections.some(section => section.id === id) ? id : 'general';
  for (const section of sections) section.hidden = section.id !== active;
  for (const link of document.querySelectorAll('nav a')) {
    if (link.hash === `#${active}`) link.setAttribute('aria-current', 'page');
    else link.removeAttribute('aria-current');
  }
}
window.addEventListener('hashchange', showSection);
showSection();
render();

perform(async () => {
  let configEvent = false;
  let memoryEvent = false;
  await Promise.all([
    listen('config', event => { configEvent = true; config = event.payload; render(); }),
    listen('memory', event => {
      if (memory.companionServerAuthWindowEnabled && !event.payload.companionServerAuthWindowEnabled) refreshTokens();
      memoryEvent = true;
      memory = event.payload;
      render();
    }),
  ]);
  const [initialConfig, initialMemory, details] = await Promise.all([invoke('config_get'), invoke('memory_get'), invoke('app_info')]);
  if (!configEvent) config = initialConfig;
  if (!memoryEvent) memory = initialMemory;
  info = details;
  get('version').textContent = info.version || 'Unknown';
  get('platform').textContent = ({ macos: 'macOS', windows: 'Windows', linux: 'Linux' })[info.os] || info.os || 'Unknown';
  get('webview').textContent = info.webview || 'Unknown';
  render();
  await refreshTokens();
});
