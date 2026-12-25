// Small things everything else uses. Text always goes in as text, never as HTML.

/** On Android the same pages run in a WebView (android/web), by touch. */
export const droid = location.protocol === 'https:';
/** What Android's own bars and the camera cover, in pixels. */
export const insets = { top: 0, bottom: 0 };

// ---- the words, in the chosen language -------------------------------------------------------------
// The English text is the key. The engine puts the table into the page (lang/). What isn't in it stays English.

const WORDS = (() => { try { return JSON.parse(document.getElementById('words').textContent) ?? {}; } catch { return {}; } })();
/** The language of the app: en, de, es, ru, zh, ja or ko. A book has its own. */
export const lang = WORDS.lang || 'en';

/** Which form a number takes: Russian has three, Chinese, Japanese and Korean one. */
const form = {
  ru: (n) => (n % 10 === 1 && n % 100 !== 11 ? 0 : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 1 : 2),
  zh: () => 0, ja: () => 0, ko: () => 0,
}[lang] ?? ((n) => (n === 1 ? 0 : 1));

const intl = (options) => { try { const f = new Intl.NumberFormat(lang, options); return (n) => f.format(n); } catch { return null; } };
const share = intl({ style: 'percent' }) ?? ((p) => `${Math.round(p * 100)}%`), tenths = intl({ minimumFractionDigits: 1, maximumFractionDigits: 1 }) ?? ((n) => n.toFixed(1));
/** A number as the language writes it. */
export const number = intl() ?? String;
export const decimal = (n) => tenths(n);
/** 0.08 arrives as 0.0799999. */
export const percent = (p) => share(Math.floor(p * 100 + 0.001) / 100);

const fill = (text, values) => text.replace(/\{(\w+)\}/g, (all, k) => (values[k] == null ? all : typeof values[k] === 'number' ? number(values[k]) : values[k]));
/** Without what comes after ||, which only tells two meanings of one word apart. */
const english = (key) => key.split('||')[0];

/** A text in the chosen language. `values` go where {name} stands; numbers of pages go in as text, without a 1,000. */
export const t = (key, values = {}) => fill(WORDS.table?.[key] ?? english(key), values);

/** The same for `n` things. The key is the plural, `one` the English for a single one. */
export function tn(key, n, { one, ...values }) {
  const has = WORDS.table?.[key], all = { n, ...values };
  if (!has) return fill(english(n === 1 ? WORDS.en?.[key]?.[0] ?? one : key), all);
  const forms = [].concat(has);
  return fill(forms[Math.min(form(n), forms.length - 1)], all);
}

export const pageName = (i) => t('Page {n}', { n: String(i + 1) });

const DENSE = ['zh', 'ja', 'ko'].includes(lang);
/** Whole sentences, one after the other. */
export const sentences = (...all) => all.filter(Boolean).join(lang === 'zh' || lang === 'ja' ? '' : ' ');

/** A key or two as they are called on the keyboard. */
const keys = (s) => s.replace('Ctrl', t('Ctrl||key')).replace('Enter', t('Enter||key')).replace('Backspace', t('Backspace||key'));
/** A tip with its shortcut. */
export const withKey = (text, key) => `${text}  ${keys(key)}`;

// -----------------------------------------------------------------------------------------------------

export function el(tag, props = {}, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (k in e && k !== 'list' && k !== 'sandbox') e[k] = v;
    else if (v !== false && v != null) e.setAttribute(k, v === true ? '' : v);
  }
  e.append(...kids.flat().filter((k) => k != null && k !== false));
  return e;
}

const PATHS = {
  back: 'M10 3 5 8l5 5',
  next: 'm6 3 5 5-5 5',
  list: 'M2 4h12M2 8h12M2 12h8',
  search: 'M7 2.5a4.5 4.5 0 1 1 0 9 4.5 4.5 0 0 1 0-9Zm3.3 7.8 3.7 3.7',
  mark: 'M4 2h8v12l-4-3.2L4 14Z',
  full: 'M2 6V2h4M10 2h4v4M14 10v4h-4M6 14H2v-4',
  close: 'm4 4 8 8m0-8-8 8',
  plus: 'M8 3v10M3 8h10',
  minus: 'M3 8h10',
  page: 'M4 2h8v12H4ZM6.5 5.5h3M6.5 8h3',
  wide: 'M1.5 3v10M14.5 3v10M4 8h8M6 6 4 8l2 2M10 6l2 2-2 2',
  high: 'M3 1.5h10M3 14.5h10M8 4v8M6 6l2-2 2 2M6 10l2 2 2-2',
  cover: 'M2 2.5h12v11H2ZM5 8V5.5h2.5M11 8v2.5H8.5',
  two: 'M1.5 3h6v10h-6ZM8.5 3h6v10h-6Z',
  scroll: 'M8 2v12M5 5l3-3 3 3M5 11l3 3 3-3',
  paper: 'M8 2a6 6 0 1 1 0 12A6 6 0 0 1 8 2ZM8 2v12M8 5h4.8M8 8h6M8 11h4.8',
  side: 'M2 3h12v10H2ZM6 3v10',
  folder: 'M1.5 13V3H6l1.5 2h7v8Z',
  copy: 'M5.5 5.5h8v8h-8ZM3 10.5h-.5v-8h8V3',
  note: 'M2.5 2.5h11v8h-6l-3 3v-3h-2Z',
  trash: 'M2.5 4.5h11M6 4V2.5h4V4M4 4.5l.6 9h6.8l.6-9',
  export: 'M8 10V2M5 5l3-3 3 3M2.5 9.5v4h11v-4',
  check: 'm3 8.5 3.5 3.5L13 4.5',
  pen: 'M2.5 13.5l.8-3.2L11 2.6l2.4 2.4-7.7 7.7ZM9.5 4.1l2.4 2.4',
  rubber: 'M6 13.5 2.5 10 9.5 3 13.5 7 7 13.5ZM5.8 6.7l4 4M6 13.5h7.5',
  undo: 'M5.5 3 2.5 6l3 3M2.5 6H10a3.5 3.5 0 0 1 0 7H6',
  redo: 'm10.5 3 3 3-3 3M13.5 6H6a3.5 3.5 0 0 0 0 7h4',
  under: 'M4.5 2v5a3.5 3.5 0 0 0 7 0V2M3 13.5h10',
  strike: 'M2 8h12M11.5 4.5C11 3 9.7 2.5 8 2.5c-2 0-3.5 1-3.5 2.7M4.5 11c.4 1.7 1.8 2.5 3.5 2.5 2.2 0 3.6-1.1 3.6-2.8',
  crop: 'M4.5 1.5v10h10M1.5 4.5h10v10',
  left: 'M3 3v3.5h3.5M3.4 6.3a5.5 5.5 0 1 1-.6 3.5',
  right: 'M13 3v3.5H9.5M12.6 6.3a5.5 5.5 0 1 0 .6 3.5',
  gear: 'M8 5.6a2.4 2.4 0 1 1 0 4.8 2.4 2.4 0 0 1 0-4.8ZM8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M12.6 3.4l-1.4 1.4M4.8 11.2l-1.4 1.4',
  more: 'M3 8h.01M8 8h.01M13 8h.01',
  aloud: 'M1.5 6h2.8L8 2.5v11L4.3 10H1.5ZM10.8 5.6a3.6 3.6 0 0 1 0 4.8M12.8 3.4a6.6 6.6 0 0 1 0 9.2',
  play: 'M4.5 2.5 13 8l-8.5 5.5Z',
  pause: 'M5 2.5v11M11 2.5v11',
  before: 'M13 2.5 5 8l8 5.5ZM2.5 2.5v11',
  after: 'm3 2.5 8 5.5-8 5.5ZM13.5 2.5v11',
};

export function icon(name) {
  const ns = 'http://www.w3.org/2000/svg';
  const s = document.createElementNS(ns, 'svg');
  s.setAttribute('viewBox', '0 0 16 16');
  s.setAttribute('class', name === 'more' ? 'icon dots' : 'icon');
  s.setAttribute('aria-hidden', 'true');
  const p = document.createElementNS(ns, 'path');
  p.setAttribute('d', PATHS[name]);
  s.append(p);
  return s;
}

export function iconButton(name, tip, onclick, more = {}) {
  return el('button', { className: 'ib', title: tip, 'aria-label': tip.split('  ')[0], onclick, ...more }, name === 'Aa' ? 'Aa' : icon(name));
}

/** What book pages may do. Their scripts are forbidden twice: by the frame they are in, and by the
 * rules they are sent with (src/books/serve.rs). Old browsers on Android don't tell us about touches
 * in such a frame, so there only the rules are left. */
export const LOCK = (() => {
  const strict = 'allow-same-origin';
  if (!droid) return strict;
  const f = el('iframe', { sandbox: strict, hidden: true });
  document.documentElement.append(f);
  let heard = false;
  f.contentDocument.addEventListener('test', () => { heard = true; });
  f.contentDocument.dispatchEvent(new Event('test'));
  f.remove();
  return heard ? strict : strict + ' allow-scripts';
})();

/** An error that is an answer: nothing broke in the page. */
/** The engine's no, in its words. `code` is for us: `password`, `kindle`, or none. */
export const refusal = (why, code = '') => Object.assign(new Error(why), { refused: true, code });

export async function api(name, data = {}) {
  // Android's WebView doesn't hand over what is posted. A header can only come from a script, too.
  const r = await fetch('/api/' + name, droid ? { headers: { 'x-shorui': encodeURIComponent(JSON.stringify(data)) } } : { method: 'POST', body: JSON.stringify(data) });
  const v = await r.json().catch(() => null);
  if (!r.ok) throw refusal(v?.error ?? t('Something went wrong.'), v?.code);
  return v;
}

/** Loads the page again, for another language. What is known of `where` it was comes back with it. */
export function again(where) {
  history.replaceState(null, '', '#' + encodeURIComponent(JSON.stringify(where)));
  location.reload();
}

/** Where the page was before `again`, once. */
export function cameFrom() {
  const said = location.hash.slice(1);
  if (!said) return null;
  history.replaceState(null, '', location.pathname);
  try { return JSON.parse(decodeURIComponent(said)); } catch { return null; }
}

/** Ask something of Shorui's window. */
export const tell = (what, more = {}) => {
  if (droid) api('tell', { do: what, ...more }).catch(() => {});
  else window.ipc.postMessage(JSON.stringify({ do: what, ...more }));
};

/** For the problem log, when something broke in the page: where, and never what. Each file named here
 * counts for 10,000 lines, so 20105 is line 105 of this one. The others would tell what is being read,
 * and Android has one script for all of them (app.js), so from there it is only "somewhere". */
const PLACES = ['main', 'lib', 'shelf'];
let troubles = 0;
export function trouble(e) {
  if (e?.refused || ++troubles > 3) return;
  // The line where it happened comes first, after the message.
  const [, file, line, column] = /^ *at .*\/app\/(\w+)\.js:(\d+):(\d+)\)?$/m.exec(e?.stack) ?? [];
  const n = PLACES.indexOf(file) + 1;
  tell('trouble', n ? { line: n * 10000 + +line, column: +column } : {});
}

let sayTimer;
export function say(text, action) {
  const box = document.getElementById('says');
  clearTimeout(sayTimer);
  const hide = () => box.replaceChildren();
  box.replaceChildren(el('div', { className: 'say' }, el('span', {}, text), action && el('button', { onclick: () => { hide(); action.do(); } }, action.name)));
  sayTimer = setTimeout(hide, Math.max(4000, text.length * (DENSE ? 150 : 70)));
}

export const hush = () => document.getElementById('says').replaceChildren();

let closeOpen = null, upOpen = null;

/** A pop-up at a place in the window. Clicking elsewhere or Esc closes it. By touch, a "sheet"
 * comes up from below instead, and a "high" one stays clear of the keyboard. `up`: opens the page it came from. */
export function popup(x, y, node, { above = false, kind = '', onclose, up = null } = {}) {
  closePopup();
  const back = document.activeElement;
  const box = el('div', { className: `popup ${kind}` }, node);
  document.body.append(box);
  // The button that opened it stays in sight.
  if (kind === 'sheet' && !droid) box.style.maxHeight = Math.max(160, innerHeight - y - 8) + 'px';
  const r = box.getBoundingClientRect();
  let top = above ? y - r.height - 8 : y;
  const least = 8 + insets.top;
  if (top < least) top = y + 32;
  box.style.left = Math.max(8, Math.min(above ? x - r.width / 2 : x, innerWidth - r.width - 8)) + 'px';
  box.style.top = Math.max(least, Math.min(top, innerHeight - insets.bottom - r.height - 8)) + 'px';
  // A second click on the button that opened it only closes it.
  const opener = window.event?.type === 'click' && window.event.target?.closest?.('button');
  const down = (e) => {
    if (box.contains(e.target)) return;
    close();
    // By touch the tap only closes it: nothing underneath is pressed or gets the keyboard.
    if (droid) { // removed by hand: WebViews before 55 don't know "once"
      const eat = (t) => { removeEventListener('touchend', eat, true); if (t.cancelable) t.preventDefault(); };
      return addEventListener('touchend', eat, { capture: true, passive: false });
    }
    if (!opener || !opener.contains(e.target)) return;
    const stop = (c) => { if (opener.contains(c.target)) { c.stopPropagation(); c.preventDefault(); } };
    addEventListener('click', stop, { capture: true, once: true });
    addEventListener('pointerdown', () => removeEventListener('click', stop, true), { capture: true, once: true });
  };
  const close = () => {
    if (!box.isConnected) return;
    closeOpen = null;
    removeEventListener('pointerdown', down, true);
    box.remove();
    onclose?.();
    back?.focus?.();
  };
  addEventListener('pointerdown', down, true);
  closeOpen = close;
  upOpen = up;
}

/** Closes the open pop-up. False if there is none. */
export function closePopup() {
  const was = closeOpen;
  was?.();
  return !!was;
}

/** The same for Android's back button, which leads to the page before. */
export function backFromPopup() {
  const up = upOpen, was = closePopup();
  if (was) up?.();
  return was;
}

/** Items have a name and what they do, and some a shortcut (key) and whether they are on. A node goes
 * in as it is, and '-' is a line. */
export function menu(x, y, items) {
  const all = items.filter(Boolean), rich = all.some((i) => i.key || 'on' in Object(i));
  const list = el('div', { className: rich ? 'menu rich' : 'menu', role: 'menu' }, all.map((i) => (i === '-' ? el('hr') : i instanceof Node ? i
    : el('button', { role: 'on' in i ? 'menuitemcheckbox' : 'menuitem', 'aria-checked': 'on' in i && String(i.on), className: i.danger ? 'danger' : '', onclick: () => { closePopup(); i.do(); } },
      rich && el('i', {}, i.on && icon('check')), el('span', {}, i.name), i.key && el('kbd', {}, keys(i.key))))));
  list.addEventListener('keydown', (e) => {
    const d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (!d) return;
    e.preventDefault();
    const b = [...list.querySelectorAll('[role^=menuitem]')];
    b[(b.indexOf(document.activeElement) + d + b.length) % b.length].focus();
  });
  popup(x, y, list);
  list.querySelector('[role^=menuitem]').focus();
}

/** Asks for a name. */
export function askName(x, y, label, value, done) {
  const input = el('input', { type: 'text', value, 'aria-label': label, placeholder: label, maxLength: 60, spellcheck: false });
  popup(x, y, el('form', { className: 'naming', onsubmit: (e) => { e.preventDefault(); const v = input.value.trim(); closePopup(); if (v) done(v); } }, input, el('button', { className: 'main' }, t('OK'))), { kind: 'high' });
  input.focus();
  input.select();
}

export const bookUrl = (id, href) => `/book/${id}/${href.split('/').map(encodeURIComponent).join('/')}`;
