// Starts the page, and switches between the shelf and the open book.

import { LOCK, api, backFromPopup, closePopup, droid, insets, say, t, tell, trouble } from './lib.js';
import * as reader from './reader.js';
import * as shelf from './shelf.js';

const places = { shelf: document.getElementById('shelf'), reader: document.getElementById('reader') };
const show = (which) => { for (const [k, e] of Object.entries(places)) e.hidden = k !== which; };

async function read(id) {
  closePopup();
  show('reader');
  try {
    await reader.open(id, async () => {
      show('shelf');
      await shelf.refresh();
      shelf.focus();
      renew();
    });
  } catch (e) {
    if (!reader.isOpen()) show('shelf');
    say(e.message);
    trouble(e);
  }
}

const back = () => {
  if (reader.isOpen()) reader.back();
  else if (!backFromPopup() && droid && !shelf.back()) tell('leave');
};

/** The phone speaks another language now. The page follows once no book and nothing else is open. */
let stale = false;
async function renew() {
  if (!stale || reader.prefs.get('lang') !== 'auto' || places.shelf.hidden || document.querySelector('.popup')) return;
  await reader.saveSettings().catch(() => {});
  if (!places.shelf.hidden && !document.querySelector('.popup')) shelf.renew();
}

// What Shorui's window has to say.
window.shorui = (e) => {
  if (e.type === 'shelf') shelf.news(e);
  else if (e.type === 'read') read(e.id);
  else if (e.type === 'say') say(e.text);
  else if (e.type === 'pdf') reader.pdfNow(e);
  else if (e.type === 'full') reader.setFull(e.on);
  else if (e.type === 'back') back();
  else if (e.type === 'turn') reader.turn(e.by);
  else if (e.type === 'update') shelf.update(e);
  else if (e.type === 'language') { stale = true; renew(); }
  else if (e.type === 'insets') {
    Object.assign(insets, { top: e.top, bottom: e.bottom });
    for (const k of ['top', 'bottom', 'left', 'right', 'cut']) document.documentElement.style.setProperty('--' + k, e[k] + 'px');
  }
};

// Shortcuts that belong to the window, wherever the keyboard is.
function windowKey(e) {
  const k = e.key.toLowerCase();
  const what = !e.ctrlKey || e.altKey ? '' : e.shiftKey && k === 'b' ? 'pdfs' : { o: 'open', e: 'convert', ',': 'settings', tab: 'tab' }[k];
  if (what) { e.preventDefault(); tell('key', { key: what }); }
  return !!what;
}

function key(e) {
  if (reader.isOpen()) return reader.key(e);
  if (windowKey(e)) return;
  if (e.key === 'Escape') closePopup();
  if (e.ctrlKey && e.key === 'f') { e.preventDefault(); shelf.find(); }
}

addEventListener('keydown', key);
// Whatever couldn't be done says so.
addEventListener('unhandledrejection', (e) => { say(e.reason?.message ?? t('Something went wrong.')); trouble(e.reason); });
// Without an error in it, it's only the browser that was late with a layout.
addEventListener('error', (e) => { if (e.error) trouble(e.error); });
if (!droid) addEventListener('pointermove', (e) => reader.nearEdge(e.clientY));
addEventListener('contextmenu', (e) => { if (!e.target.matches('input, textarea')) e.preventDefault(); });

async function start() {
  if (!droid) document.title = t('Books');
  if (LOCK.includes('scripts')) await api('loose');
  reader.onKey(windowKey);
  await reader.loadSettings();
  shelf.start(read, reader.prefs, reader.allSettings);
  await shelf.refresh();
  shelf.resume();
  tell('ready');
  shelf.look();
}
start();
