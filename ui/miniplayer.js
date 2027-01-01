'use strict';

const { invoke } = window.__lyraHost;
const { listen } = window.__lyraHost;
const get = id => document.getElementById(id);
const motion = matchMedia('(prefers-reduced-motion: no-preference) and (min-width: 13.01rem)');
const buttons = [...document.querySelectorAll('[data-command]')];
const seek = get('seek');
const volume = get('volume');
const cover = get('cover');
const queue = get('queue');
let player = {};
let artwork = '';
let queueFingerprint = '';
const animations = new Map();
const editing = new Set();

for (const marks of document.querySelectorAll('.ticks')) {
  for (let i = 0; i < 11; i++) marks.append(document.createElement('i'));
}

async function act(task) {
  get('error').textContent = '';
  try { await task(); }
  catch (error) { get('error').textContent = String(error); }
}
function command(command, value) {
  return act(() => invoke('player_command', { command, value }));
}
function time(seconds) {
  seconds = Math.max(0, Math.floor(seconds || 0));
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds % 3600 / 60);
  const tail = String(seconds % 60).padStart(2, '0');
  return hours ? `${hours}:${String(minutes).padStart(2, '0')}:${tail}` : `${minutes}:${tail}`;
}
function updateDial() {
  const current = Number(seek.value);
  const end = Number(seek.max);
  get('elapsed').value = time(current);
  get('duration').textContent = time(end);
  seek.setAttribute('aria-valuetext', `${time(current)} of ${time(end)}`);
  const percent = end ? current / end * 100 : 0;
  get('progress-ring').setAttribute('stroke-dasharray', `${percent} 100`);
}
function animateTitles() {
  for (const title of [get('title'), get('artist')]) {
    const spill = title.scrollWidth - title.parentElement.clientWidth;
    const previous = animations.get(title);
    const text = title.textContent;
    if (motion.matches && spill > 1 && previous?.spill === spill && previous.text === text) continue;
    previous?.animation.cancel();
    animations.delete(title);
    if (motion.matches && spill > 1) {
      const animation = title.animate([
        { transform: 'translateX(0)', offset: 0 }, { transform: 'translateX(0)', offset: .16 },
        { transform: `translateX(${-spill}px)`, offset: .8 }, { transform: `translateX(${-spill}px)`, offset: 1 },
      ], { duration: Math.max(4200, spill * 48), iterations: Infinity, direction: 'alternate' });
      animations.set(title, { spill, text, animation });
    }
  }
}
function thumbnail(details) {
  const candidates = [...(details?.thumbnails || [])].sort((a, b) => b.width - a.width);
  for (const item of candidates) {
    try {
      const url = new URL(item.url);
      if (url.protocol === 'https:' && !url.username && !url.password) return url.href;
    } catch { /* Skip malformed URLs. */ }
  }
  return '';
}
function pressed(button, value) {
  button.setAttribute('aria-pressed', String(value));
}
function renderQueue() {
  const items = player.queue?.items || [];
  const mix = player.queue?.automixItems || [];
  const count = items.filter(Boolean).length + mix.filter(Boolean).length;
  get('queue-count').textContent = count ? String(count) : '';
  if (!queue.open) return;
  const fingerprint = JSON.stringify([items, mix, player.queue?.isGenerating]);
  if (queueFingerprint === fingerprint) return;
  queueFingerprint = fingerprint;
  const list = get('queue-items');
  const focus = list.contains(document.activeElement) ? document.activeElement.dataset.index : undefined;
  const rows = [...items, ...mix].flatMap((item, index) => {
    if (!item) return [];
    const row = document.createElement('li');
    const button = document.createElement('button');
    button.type = 'button';
    button.dataset.index = index;
    if (item.selected) button.setAttribute('aria-current', 'true');
    const text = document.createElement('span');
    text.textContent = item.title;
    const author = document.createElement('small');
    author.textContent = item.author;
    text.append(document.createElement('br'), author);
    const duration = document.createElement('small');
    duration.textContent = item.duration;
    button.append(text, duration);
    button.addEventListener('click', () => command('playQueueIndex', index));
    row.append(button);
    return [row];
  });
  list.replaceChildren(...rows);
  if (focus !== undefined) list.querySelector(`button[data-index="${focus}"]`)?.focus({ preventScroll: true });
  const message = get('queue-message');
  message.textContent = player.queue?.isGenerating ? 'Loading more tracks…' : count ? '' : 'The queue is empty';
  message.hidden = !message.textContent;
}
function render(next) {
  const previous = player.videoDetails;
  player = next;
  const details = player.videoDetails;
  const seekable = Boolean(details && details.durationSeconds > 0 && !details.isLive && !player.adPlaying);
  const playing = player.trackState === 1 || player.trackState === 2;
  const title = details?.title || 'Nothing playing';
  const artist = details?.author || 'Choose a track in YouTube Music';
  if (get('title').textContent !== title) get('title').textContent = title;
  if (get('artist').textContent !== artist) get('artist').textContent = artist;
  if (details !== previous) {
    const nextArtwork = thumbnail(details);
    if (nextArtwork !== artwork) {
      artwork = nextArtwork;
      cover.hidden = true;
      get('cover-placeholder').hidden = false;
      if (artwork) cover.src = artwork;
      else cover.removeAttribute('src');
    }
  }
  for (const button of buttons) {
    button.disabled = !details;
    if (['shuffle', 'cycleRepeatMode'].includes(button.dataset.command)) button.disabled ||= !player.queue;
  }
  get('play').setAttribute('aria-label', playing ? 'Pause' : 'Play');
  get('play-glyph').setAttribute('d', playing ? 'M8 5h2v14H8zM15 5h2v14h-2z' : 'M9 5l11 7-11 7z');
  pressed(buttons.find(button => button.dataset.command === 'toggleLike'), details?.likeStatus === 2);
  pressed(buttons.find(button => button.dataset.command === 'toggleDislike'), details?.likeStatus === 0);
  pressed(get('shuffle'), Boolean(player.queue?.shuffleEnabled));
  pressed(get('mute'), Boolean(player.muted));
  const repeat = player.queue?.repeatMode;
  get('repeat-one').hidden = repeat !== 2;
  pressed(get('repeat'), repeat === 1 || repeat === 2);
  get('repeat').setAttribute('aria-label', `Cycle repeat: ${repeat === 2 ? 'one' : repeat === 1 ? 'all' : 'off'}`);
  seek.disabled = !seekable;
  seek.max = seekable ? details.durationSeconds : 0;
  if (!editing.has(seek) || previous?.id !== details?.id || !seekable) seek.value = seekable ? player.videoProgress : 0;
  if (!editing.has(volume)) volume.value = player.volume ?? 0;
  volume.disabled = !details;
  updateDial();
  volume.setAttribute('aria-valuetext', `${volume.value}%`);
  animateTitles();
  renderQueue();
}
cover.addEventListener('load', () => {
  if (!artwork || cover.currentSrc !== artwork) return;
  cover.hidden = false;
  get('cover-placeholder').hidden = true;
});
cover.addEventListener('error', () => {
  cover.hidden = true;
  get('cover-placeholder').hidden = false;
});
queue.addEventListener('toggle', renderQueue);
motion.addEventListener('change', animateTitles);
new ResizeObserver(animateTitles).observe(document.querySelector('.track'));
for (const button of buttons) button.addEventListener('click', () => command(button.dataset.command));
for (const [slider, action] of [[seek, 'seekTo'], [volume, 'setVolume']]) {
  slider.addEventListener('pointerdown', () => editing.add(slider));
  for (const event of ['pointerup', 'pointercancel', 'blur']) slider.addEventListener(event, () => editing.delete(slider));
  slider.addEventListener('input', () => {
    if (slider === seek) updateDial();
    else volume.setAttribute('aria-valuetext', `${volume.value}%`);
  });
  slider.addEventListener('change', () => {
    editing.delete(slider);
    command(action, Number(slider.value));
  });
}
get('drag').addEventListener('mousedown', event => { if (event.button === 0) act(() => invoke('drag_window')); });
get('close').addEventListener('click', () => act(() => invoke('close_window')));
act(async () => {
  let received = false;
  await listen('player', event => { received = true; render(event.payload); });
  const initial = await invoke('player_get');
  if (!received) render(initial);
});
