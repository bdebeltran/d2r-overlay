'use strict';

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const source = document.getElementById('source');
const start = document.getElementById('start');
const stop = document.getElementById('stop');
const open = document.getElementById('open');
const png = document.getElementById('png');
const status = document.getElementById('status');
const result = document.getElementById('result');
const itemName = document.getElementById('item-name');
const itemBase = document.getElementById('item-base');
const itemFacts = document.getElementById('item-facts');
const itemStats = document.getElementById('item-stats');
const idleMessage = 'Start screen sharing or open a PNG screenshot.';
let mode = null;
let stopping = false;

function controls() {
  source.disabled = start.disabled = open.disabled = mode !== null;
  stop.disabled = mode !== 'live' || stopping;
}

function text(tag, value) {
  const element = document.createElement(tag);
  element.textContent = value;
  return element;
}

function render({ item, outcome }) {
  const outcomes = {
    no_tooltip: 'No tooltip found',
    non_item_label: 'This tooltip is not an item',
    unreadable_text: 'Tooltip text could not be read',
  };
  itemName.textContent = item?.name ?? outcomes[outcome] ?? 'Analysis unavailable';
  itemBase.textContent = item ? [item.rarity, item.base_item, item.base_tier].filter(Boolean).join(' · ') : '';
  itemFacts.replaceChildren();
  itemStats.replaceChildren();

  if (item) {
    const facts = [
      ['Required level', item.required_level], ['Defense', item.defense], ['Damage', item.damage],
      ['Defense roll', item.defense_roll], ['Base defense roll', item.base_defense],
    ];
    for (const [label, value] of facts) {
      if (value == null) continue;
      const display = typeof value === 'object' ? `${value.value} · ${value.min}–${value.max}` : value;
      itemFacts.append(text('dt', label), text('dd', display));
    }
    for (const [index, stat] of item.stats.entries()) {
      const row = document.createElement('li');
      row.append(text('span', stat));
      const roll = item.rolls[index];
      if (roll) row.append(text('small', `${roll.min}–${roll.max}`));
      itemStats.append(row);
    }
  }
  result.hidden = false;
}

async function begin(nextMode, message, action) {
  if (mode !== null) return;
  mode = nextMode;
  result.hidden = true;
  status.textContent = message;
  controls();
  try {
    await action();
  } catch (error) {
    mode = null;
    stopping = false;
    controls();
    status.textContent = String(error);
  }
}

start.addEventListener('click', () => begin('live', 'Choose the game source in the desktop picker.',
  () => invoke('start_sharing', { source: source.value })));
stop.addEventListener('click', async () => {
  stopping = true;
  result.hidden = true;
  status.textContent = 'Stopping capture…';
  controls();
  try {
    await invoke('stop_sharing');
  } catch (error) {
    stopping = false;
    controls();
    status.textContent = String(error);
  }
});

open.addEventListener('click', () => png.click());
png.addEventListener('change', () => {
  const file = png.files[0];
  png.value = '';
  if (!file) return;
  if (file.size > 64 * 1024 * 1024) {
    status.textContent = 'Select a PNG screenshot up to 64 MiB.';
    return;
  }
  begin('file', 'Reading screenshot…', async () => invoke('analyze_png', await file.arrayBuffer()));
});

listen('companion-update', ({ payload }) => {
  if (payload.event === 'finished') {
    const previous = mode;
    mode = null;
    stopping = false;
    controls();
    if (payload.error || previous === 'live') result.hidden = true;
    status.textContent = payload.error ?? (previous === 'live' ? 'Screen sharing ended.' : idleMessage);
    return;
  }
  if (stopping) return;
  if (payload.event === 'armed') {
    status.textContent = 'Sharing is active. Hover over an item and press your COSMIC shortcut.';
  } else if (payload.event === 'capturing') {
    result.hidden = true;
    status.textContent = 'Reading the current frame…';
  } else if (payload.event === 'capture_error') {
    result.hidden = true;
    status.textContent = payload.message;
  } else if (payload.analysis) {
    render(payload.analysis);
    status.textContent = mode === 'live' ? 'Press your shortcut to capture again.' : 'Screenshot analyzed locally.';
  }
}).then(() => {
  status.textContent = idleMessage;
  controls();
}).catch(error => { status.textContent = String(error); });
