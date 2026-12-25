// The open book: its bars, contents, search, marks and reading settings.

import { menu, api, askName, closePopup, decimal, droid, el, hush, icon, iconButton, bookUrl, pageName, percent, popup, refusal, say, sentences, t, tell, tn, trouble, withKey } from './lib.js';
import * as aloud from './aloud.js';
import { japanese, lookUp } from './lookup.js';
import { Frame, Sheets, inside } from './pdf.js';
import { canSpeak, chapterDoc, COLORS, Flow, FONTS, INKS, INK_NAMES, inkOf, KINDS, Pages, PAPERS, plain, simple, textOf, written } from './view.js';
import { BLOCKS, colours as around, editor, paragraph } from './write.js';

const DEFAULTS = { font: 'book', size: 19, line: 1.6, width: 640, margin: 64, align: 'book', paper: 'dark', mode: 'pages', fill: false, columns: 'auto', direction: 'auto', furigana: true, fit: 'page', light: 'normal', editing: false, sort: 'opened', side: true,
  colored: true, colors: { head: 'violet', bold: 'amber', italic: 'teal', under: 'pink', link: 'blue', speech: 'off' } };
if (droid) Object.assign(DEFAULTS, { size: 18, margin: 24, volume: false, side: false, lang: 'auto' });
const RANGES = { size: [12, 40, 1], line: [1.1, 2.4, 0.1], width: [420, 1000, 20], margin: [0, 200, 8] };

/** What the reading settings change, for going back to the usual ones. */
const LOOK = { flow: ['paper', 'colored', 'colors', 'font', 'size', 'line', 'width', 'margin', 'fill', 'align', 'mode', 'columns', 'direction', 'furigana'], pages: ['columns', 'fit', 'light'] };
const ZOOMS = [0.5, 0.75, 1, 1.25, 1.5, 2, 2.5, 3, 4, 5];
const FITS = [['page', t('Whole page'), 'page'], ['width', t('Full width'), 'wide'], ...(droid ? [] : [['height', t('Full height'), 'high'], ['cover', t('Fill the screen'), 'cover']])];
/** The languages Shorui speaks, each by its own name. */
const LANGS = { en: 'English', de: 'Deutsch', es: 'Español', ru: 'Русский', zh: '中文', ja: '日本語', ko: '한국어' };

const box = document.getElementById('reader');
let settings = { ...DEFAULTS };
let book = null, view = null, marks = null, found = null, trail = [], leave = () => {};
let ui = {};
let opening = 0;
/** Pages of pictures can be shown larger. Not kept: the next book fits again. */
let zoom = 1;

export async function loadSettings() {
  let s = null;
  for (let i = 0; i < 3 && !s; i++) s = await api('settings').then((v) => v ?? {}, () => null); // another window may be writing them
  s = s ?? {};
  for (const k of Object.keys(DEFAULTS)) if (typeof s[k] === typeof DEFAULTS[k]) settings[k] = s[k];
  settings.colors = { ...DEFAULTS.colors, ...settings.colors };
  if (droid && !LANGS[settings.lang]) settings.lang = 'auto';
  if (!PAPERS[settings.paper]) settings.paper = DEFAULTS.paper;
  for (const [k, [a, b]] of Object.entries(RANGES)) settings[k] = Math.max(a, Math.min(b, settings[k]));
  kept = JSON.stringify(settings);
}

/** Settings of the shelf, kept with those of the reader. */
export const prefs = { get: (k) => settings[k], set: (k, v) => { settings[k] = v; keep(); } };

export const isOpen = () => !!book;

/** Opens a book, and asks for the password of a PDF as often as it takes. */
async function unlock(id) {
  let password;
  for (;;) {
    try { return await api('open', { id, password, alone: !book }); } catch (e) {
      if (e.code !== 'password') throw e;
      password = await askPassword(password != null);
      if (password == null) throw refusal(t('This PDF stays closed without its password.'));
    }
  }
}

const askPassword = (again) => new Promise((done) => {
  const input = el('input', { type: 'password', placeholder: t('Password'), 'aria-label': t('Password'), autocomplete: 'off' });
  let given = null;
  const form = el('form', { className: 'ask', onsubmit: (e) => { e.preventDefault(); given = input.value; closePopup(); } },
    el('p', {}, again ? t("That isn't the password.") : t('This PDF has a password.')), input,
    el('div', { className: 'row' }, el('button', { type: 'button', onclick: closePopup }, t('Cancel')), el('button', { className: 'main' }, t('Open||button'))));
  popup(innerWidth / 2, innerHeight / 3, form, { above: true, kind: 'high', onclose: () => done(given) });
  input.focus();
});

export async function open(id, onleave) {
  const turn = ++opening;
  let b;
  await working; // a note may just have been written
  try { b = await unlock(id); } catch (e) {
    if (turn !== opening) return; // something else was opened meanwhile
    throw e;
  }
  if (turn !== opening) return;
  if (book) shut();
  leave = onleave;
  book = b;
  book.saved = b.marks;
  book.places = new Map(b.spine.map((c, i) => [c.href, i]));
  const m = b.marks && typeof b.marks === 'object' ? b.marks : {};
  marks = { bookmarks: [], highlights: [], rtl: null, ...m };
  if (book.kind === 'images') { book.all = book.spine; lay(book.edits); }
  if (book.kind === 'pdf') {
    const n = b.spine.length, order = marks.order ? marks.order.split(',').map(Number) : null;
    Object.assign(book, { pages: order?.length === n && b.pdf.changed ? order : count(n), past: [], next: [], hidden: new Set(), known: new Set() });
    book.states = new Map([[b.pdf.seen, book.pages]]);
    // Without changes it is the file itself again.
    if (order && !b.pdf.changed) { follow(order, book.pages); marks.order = null; }
  }
  found = null;
  trail = [];
  zoom = 1;
  build();
  tell('title', { title: book.entry.title });
  const hooks = { key, moved, edge, link, selected, marked, tap, wheel, context, press: closePopup, write, touched, chosen, held, zoomed: (k) => { zoom = k; moved(true); } };
  view = new ({ flow: Flow, pdf: Sheets }[book.kind] ?? Pages)(ui.host, book, viewSettings(), hooks);
  view.mark(marks.highlights, null);
  box.focus();
  // A finished book starts over.
  const { chapter, offset, progress, finished } = book.entry;
  await view.go(finished && progress >= 0.999 ? { chapter: 0, offset: 0, quiet: true } : { chapter, offset, quiet: true });
}

function shut() {
  aloud.stop();
  picked = new Set();
  closePopup();
  hush(); // an Undo belongs to this book
  savePlace.now();
  view?.destroy();
  view = book = null;
  box.replaceChildren();
}

/** Puts the book away once everything in it is kept. A PDF whose changes can't be kept stays open,
 * unless `anyway` says that they may go. */
export async function close(anyway) {
  if (!book) return;
  const b = book, turn = ++opening;
  closePopup(); // what was typed there belongs to this book
  // Writing a large one takes a moment.
  const wait = setTimeout(() => say(t('Keeping your changes.')), 500);
  await working;
  try { await api('close', { anyway: anyway === true }); } catch (e) {
    if (turn === opening && book === b) say(e.message, { name: t('Leave without them'), do: () => close(true) });
    return;
  } finally { clearTimeout(wait); }
  if (turn !== opening || book !== b) return;
  if (droid || box.classList.contains('full')) tell('full', { on: false });
  shut();
  tell('title', { title: '' });
  await savePlace.done;
  leave();
}

/** Esc: the innermost thing that is open. */
export function back() {
  if (closePopup()) return;
  if (ui.crop) return crop(null);
  if (ui.pen) return pen(false);
  if (ui.write) return writing(false);
  if (!ui.panel.hidden) return showPanel(null);
  if (!droid && box.classList.contains('full')) return tell('full', { on: false });
  close();
}

export const setFull = (on) => box.classList.toggle('full', on);

/** By touch the page has the whole screen, and the bars come and go with a tap. */
function bars(on) {
  box.classList.toggle('bars', on);
  tell('full', { on: !on });
}

/** Android's volume buttons. */
export const turn = (by) => { if (view && !document.querySelector('.popup')) view.turn(by); };

const viewSettings = () => ({ ...settings, rtl: marks.rtl, zoom });

// ---- the frame around the pages ---------------------------------------------------------------

function build() {
  const flow = book.kind === 'flow';
  ui = {
    host: el('div', { className: 'host', oncontextmenu: (e) => !droid && context(e.clientX, e.clientY) }),
    panel: el('aside', { hidden: true }),
    title: el('div', { className: 'title' }, book.entry.title),
    mark: iconButton('mark', withKey(t('Bookmark this page'), 'Ctrl+D'), toggleBookmark),
    hot: el('div', { className: 'hot', role: 'toolbar', 'aria-label': t('Quick settings') }),
    aa: iconButton('Aa', withKey(t('Reading settings'), 'Ctrl+T'), () => showSettings()),
    where: el('span', { className: 'where' }),
    part: el('span', { className: 'part' }),
    slider: el('input', { type: 'range', min: 0, max: 1000, value: 0, 'aria-label': t('Place in the book'), onchange: (e) => jump(() => view.goProgress(e.target.value / 1000)) }),
    aloud: el('div', { className: 'aloud', hidden: true, role: 'toolbar', 'aria-label': t('Read aloud') }),
    returnTo: el('button', { className: 'return', hidden: true, onclick: goBack }, icon('back'), t('Back to where you were')),
  };
  ui.slider.addEventListener('input', () => { ui.part.textContent = percent(ui.slider.value / 1000); });
  box.replaceChildren(
    el('header', {},
      iconButton('back', withKey(t('All books'), 'Ctrl+W'), close),
      iconButton('list', withKey(t('Contents, bookmarks and notes'), 'Ctrl+B'), () => showPanel('contents')),
      canFind() && iconButton('search', withKey(t('Find in this book'), 'Ctrl+F'), () => showPanel('search')),
      ui.title,
      ui.hot,
      ui.mark,
      ui.aa,
      !droid && iconButton('full', withKey(t('Full screen'), 'F11'), toggleFull)),
    el('div', { className: 'middle' }, ui.panel, ui.host),
    ui.aloud,
    el('footer', {}, ui.where, ui.slider, ui.part),
    ui.returnTo);
  ui.hot.append(...hotbar());
  box.tabIndex = -1;
  if (droid) {
    box.classList.add('full');
    bars(false);
    tell('volume', { on: settings.volume });
  }
  colours();
}

/** Not in comics. */
const canFind = () => book.kind === 'flow' || book.kind === 'pdf';

/** Starts, or pauses and goes on. `anew`: from here, whatever is read now. */
const readAloud = (anew) => canFind() && !droid && !ui.write && aloud[anew ? 'begin' : 'toggle'](book, view, ui.aloud, () => { for (const f of ui.fresh ?? []) f(); });

function colours() {
  ui.host.dataset.light = settings.light;
  const p = book.kind === 'flow' ? PAPERS[settings.paper] : PAPERS.black;
  box.style.setProperty('--paper', p.bg);
  box.style.background = p.bg;
}

const toggleFull = () => tell('full', { on: !box.classList.contains('full') });

/** In full screen the bars come when the mouse is near an edge. */
export function nearEdge(y) {
  if (!book || !box.classList.contains('full')) return;
  box.classList.toggle('bars', y < box.querySelector('header').offsetHeight + 12 || y > innerHeight - 48 || !!document.querySelector('.popup'));
}

// ---- moving around ----------------------------------------------------------------------------

const savePlace = (() => {
  let timer = 0, next = null;
  const f = (walked) => {
    const e = book.entry;
    Object.assign(e, { chapter: view.chapter, offset: view.offset, progress: view.progress });
    next = { id: e.id, chapter: e.chapter, offset: e.offset, progress: e.progress, end: walked && view.progress === 1 };
    clearTimeout(timer);
    timer = setTimeout(f.now, 700);
  };
  f.done = Promise.resolve();
  f.now = () => {
    clearTimeout(timer);
    if (next) f.done = api('place', next).catch(() => {});
    next = null;
  };
  return f;
})();

addEventListener('pagehide', () => savePlace.now());

/** Called after every move. quiet: the window or settings changed, not your place. */
function moved(quiet) {
  if (!view || !book) return;
  settle();
  const p = view.progress, here = book.kind === 'flow' || !ui.panel.hidden ? current() : null;
  ui.slider.value = Math.round(p * 1000);
  ui.slider.style.setProperty('--done', p * 100 + '%');
  ui.part.textContent = percent(p);
  if (book.kind === 'flow') {
    const left = view.pages - 1 - view.page, name = here?.title ?? '';
    const more = settings.mode !== 'pages' || view.pages < 2 ? '' : left ? tn('{n} pages left', left, { one: '{n} page left' }) : t('last page');
    ui.where.textContent = [name, more].filter(Boolean).join(' · ');
  } else {
    const n = view.shown.map((i) => i + 1).join('–');
    ui.where.textContent = t('Page {n} of {all}', { n, all: String(view.pages) });
  }
  ui.mark.classList.toggle('on', !!bookmarkHere());
  for (const f of ui.fresh) f();
  ui.crop?.fresh();
  for (const b of ui.panel.querySelectorAll('[data-toc]')) b.classList.toggle('on', book.toc[b.dataset.toc] === here);
  // Looking something up in the notes at the end doesn't move your place, or finish the book.
  if (!quiet && !view.aside) savePlace(!jumping);
}

const chapterOf = (href) => book.places.get(href.split('#')[0]) ?? -1;

/** The line in the contents that we're in. */
function current() {
  let best = null;
  for (const t of book.toc) {
    const c = chapterOf(t.href), id = t.href.split('#')[1];
    if (c < 0 || c > view.chapter || (view.aside && c < view.chapter)) continue;
    if (c === view.chapter && id && view.idPage(id) > view.page) continue;
    best = t;
  }
  return best;
}

let jumping = 0;
async function jump(go) {
  // It covers the page you want to see.
  if (droid && !ui.panel.hidden) { hidePanel(); bars(false); }
  clearTimeout(jumping);
  jumping = -1;
  trail.push({ chapter: view.chapter, offset: view.offset });
  if (trail.length > 30) trail.shift();
  ui.returnTo.hidden = false;
  clearTimeout(ui.returnTimer);
  const { returnTo } = ui;
  ui.returnTimer = setTimeout(() => { returnTo.hidden = true; }, 12000);
  // Scrolling tells of the move a little later.
  try { await go(); } finally { jumping = setTimeout(() => { jumping = 0; }, 300); }
}

function goBack() {
  const to = trail.pop();
  ui.returnTo.hidden = !trail.length;
  if (to) view.go({ ...to, exact: true });
}

const goHref = (href) => {
  const chapter = chapterOf(href), id = href.split('#')[1];
  if (chapter < 0) return say(t("That part of the book isn't there."));
  jump(() => view.go({ chapter, id }));
};

function link(url) {
  const inside = `/book/${book.entry.id}/`;
  if (url.origin === location.origin && url.pathname.startsWith(inside)) {
    const part = (s) => { try { return decodeURIComponent(s); } catch { return s; } };
    return goHref(part(url.pathname.slice(inside.length)) + (url.hash ? '#' + part(url.hash.slice(1)) : ''));
  }
  if (!/^https?:$/.test(url.protocol) || url.origin === location.origin) return say(t("Shorui doesn't open this kind of link."));
  const go = () => { closePopup(); api('link', { url: url.href }).catch((e) => say(e.message)); };
  const ask = el('div', { className: 'ask' }, el('p', {}, t('Open this link in your browser?')), el('p', { className: 'url' }, url.href),
    el('div', { className: 'row' }, el('button', { onclick: closePopup }, t('Cancel')), el('button', { className: 'main', onclick: go }, t('Open||button'))));
  popup(innerWidth / 2, innerHeight / 2, ask, { above: true });
  // Not "Open": the next Space may have been meant to turn the page.
  ask.querySelector('button').focus();
}

function edge(d) {
  if (view.aside) return trail.length ? goBack() : view.go({ chapter: book.entry.chapter, offset: book.entry.offset });
  if (d > 0) savePlace(true);
  if (d > 0) say(t('The end.'), { name: t('All books'), do: close });
}

function tap(x) {
  const r = ui.host.getBoundingClientRect(), part = (x - r.left) / r.width;
  if (book.kind === 'pdf') return droid && !ui.pen && bars(!box.classList.contains('bars'));
  if (droid && (box.classList.contains('bars') || (part >= 0.3 && part <= 0.7))) return bars(!box.classList.contains('bars'));
  if (settings.mode === 'scroll' && book.kind === 'flow') return droid && bars(true);
  if (part < 0.3) view.turn(view.leftward ? 1 : -1);
  else if (part > 0.7) view.turn(view.leftward ? -1 : 1);
}

let rolled = 0, rolledAt = 0, turnedAt = 0;
function wheel(e, pastEnd) {
  const now = performance.now();
  if (now - rolledAt > 250 || Math.sign(rolled) !== Math.sign(e.deltaY)) rolled = 0;
  rolledAt = now;
  rolled += e.deltaY || e.deltaX;
  if (Math.abs(rolled) < (pastEnd ? 240 : 60) || now - turnedAt < (pastEnd ? 500 : 90)) return;
  const d = Math.sign(rolled);
  rolled = 0;
  turnedAt = now;
  if (e.ctrlKey) larger(-d); else view.turn(d);
}

let first = () => false;
/** Keys that go to something else first. They can be pressed inside a book's page too. */
export const onKey = (f) => { first = f; };

export function key(e) {
  if (!book || first(e)) return;
  if (!droid && e.ctrlKey && e.shiftKey && !e.altKey && e.key.toLowerCase() === 'u') { e.preventDefault(); return readAloud(); }
  if (!e.ctrlKey && !e.altKey && e.target.matches?.('input:not([type=range]), textarea, select')) {
    if (e.key === 'Escape') { e.preventDefault(); back(); }
    return;
  }
  const on = e.ctrlKey && e.key.length === 1 ? 'Ctrl+' + e.key.toLowerCase() : e.ctrlKey || e.altKey ? '' : e.shiftKey && e.key === ' ' ? 'PageUp' : e.key;
  // Buttons and sliders have keys of their own.
  if (e.target.closest?.('.popup, aside') && ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', ' ', 'Enter', 'Home', 'End'].includes(on)) return;
  if (e.target.matches?.('button') && (on === ' ' || on === 'Enter')) return;
  const scroll = settings.mode === 'scroll' && book.kind === 'flow' && !view.vertical;
  const by = (n) => () => { view.root.scrollBy({ top: n }); };
  // First along a page that is larger than the window.
  const on1 = (d, by = innerHeight * 0.8) => () => { if (!view.along?.(d, by)) view.turn(d); };
  const left = () => view.turn(view.leftward ? 1 : -1), right = () => view.turn(view.leftward ? -1 : 1);
  const f = {
    ArrowLeft: left, ArrowRight: right,
    ArrowDown: scroll ? by(80) : on1(1, 120), ArrowUp: scroll ? by(-80) : on1(-1, 120),
    PageDown: on1(1), PageUp: on1(-1), ' ': on1(1),
    Home: () => jump(() => view.go({ chapter: 0, offset: 0 })), End: () => jump(() => view.goProgress(1)),
    Enter: ui.crop && ui.crop.go, c: canCrop() && (() => crop(ui.crop ? null : [])),
    Escape: back, F11: toggleFull, Backspace: goBack,
    'Ctrl+w': close, 'Ctrl+d': toggleBookmark, 'Ctrl+b': () => showPanel('contents'), 'Ctrl+t': () => showSettings(),
    'Ctrl+f': () => canFind() && showPanel('search'), 'Ctrl+z': () => step('undo'), 'Ctrl+y': () => step('redo'), 'Ctrl+c': copySelection,
    'Ctrl++': () => larger(1), 'Ctrl+=': () => larger(1), 'Ctrl+-': () => larger(-1), 'Ctrl+0': () => larger(0),
  }[on];
  if (!f) return;
  e.preventDefault();
  f();
}

// ---- marks --------------------------------------------------------------------------------------

function showMarks() {
  view.mark(marks.highlights, found);
  moved(true);
  if (!ui.panel.hidden) showPanel(ui.panel.dataset.tab, true);
}

/** Highlights whose words are only somewhere else in the chapter go there: Shorui reads some old texts better
 * now, and a book can come again with changes. Not in one changed here: there they went along already. */
function settle() {
  const c = view.chapter, done = (book.settled = book.settled ?? new Set());
  if (book.kind !== 'flow' || !view.text || book.edits?.changed || done.has(c)) return;
  done.add(c);
  const mine = marks.highlights.filter((h) => h.chapter === c && h.text && h.text.length < 5000);
  if (!mine.length) return;
  const p = plain(view.text), { low, at } = p.simple(), bare = (s) => simple(s).low.trim();
  let any = false;
  for (const h of mine) {
    const want = bare(h.text), i = low.indexOf(want);
    if (!want || bare(p.line(p.index(h.start), p.index(h.end))) === want || i < 0 || low.indexOf(want, i + 1) >= 0) continue;
    Object.assign(h, { start: p.place(at[i]), end: p.place(at[i + want.length - 1]) + 1 });
    any = true;
  }
  if (any) saveMarks();
}

/** The same text for the same thing, whatever order its fields are in. */
const canon = (v) => JSON.stringify(v, (k, x) => (x && typeof x === 'object' && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1))) : x));

let saving = Promise.resolve();
/** One save after the other. What another window added meanwhile comes back with the answer. */
function saveMarks() {
  showMarks();
  const b = book, mine = JSON.parse(JSON.stringify(marks));
  saving = saving.then(async () => {
    try { b.saved = await api('marks', { id: b.entry.id, base: b.saved, marks: mine }); } catch (e) { return say(t("That couldn't be saved: {why}", { why: e.message })); }
    if (book !== b || canon(b.saved) === canon(mine) || canon(marks) !== canon(mine)) return;
    // Those we know stay the same objects: one may be open.
    const known = new Map([...marks.highlights, ...marks.bookmarks].map((m) => [canon(m), m]));
    marks = { ...marks, ...b.saved };
    for (const l of ['highlights', 'bookmarks']) marks[l] = marks[l].map((m) => known.get(canon(m)) ?? m);
    showMarks();
  });
}

function bookmarkHere() {
  return marks.bookmarks.find((b) => {
    if (book.kind !== 'flow') return view.shown.includes(b.chapter);
    if (b.chapter !== view.chapter || !view.text) return false;
    if (settings.mode !== 'pages') return Math.abs(b.offset - view.offset) < 200;
    const hit = b.offset > 0 && view.rectAt(b.offset);
    return (hit ? Math.floor((view.pos(hit.r) + 2) / view.step) : 0) === view.page;
  });
}

function toggleBookmark() {
  const b = bookmarkHere();
  if (b) marks.bookmarks = marks.bookmarks.filter((x) => x !== b);
  else marks.bookmarks.push({ chapter: book.kind === 'pdf' ? view.shown[0] : view.chapter, offset: book.kind === 'pdf' ? 0 : view.offset, progress: view.progress, text: view.snippet(view.offset), in: current()?.title ?? '', at: Date.now() });
  saveMarks();
}

const copySelection = () => { const s = view.selection(); if (s) copy(s.text); };
const copy = (text) => (droid ? tell('copy', { text }) : navigator.clipboard.writeText(text).then(() => say(t('Copied.')), () => say(t("It couldn't be copied."))));

const HIGHLIGHT_IN = { yellow: t('Highlight in yellow'), green: t('Highlight in green'), pink: t('Highlight in pink'), purple: t('Highlight in purple') };
const swatches = (on, pick) => Object.entries(COLORS).map(([name, c]) =>
  el('button', { className: 'swatch' + (on === name ? ' on' : ''), title: HIGHLIGHT_IN[name], 'aria-label': HIGHLIGHT_IN[name], style: `--c: rgb(${c})`, onclick: () => pick(name) }));

/** Highlights what is selected. */
function highlight(sel, color) {
  const { at, ...place } = sel;
  const h = { ...place, color, note: '', in: current()?.title ?? '', at: Date.now() };
  // One that covers others takes their place, and their notes.
  const under = (m) => m.chapter === h.chapter && m.start >= h.start && m.end <= h.end;
  h.note = inOrder(marks.highlights.filter(under)).map((m) => m.note).filter(Boolean).join('\n\n');
  marks.highlights = marks.highlights.filter((m) => !under(m));
  marks.highlights.push(h);
  localColor = color;
  closePopup();
  view.unselect();
  saveMarks();
  return h;
}

/** Text was selected: what to do with it? */
function selected(sel) {
  const add = (color) => highlight(sel, color);
  popup(sel.at.x, sel.at.y, el('div', { className: 'bar' }, swatches('', add),
    iconButton('note', t('Add a note'), () => marked(add(localColor), sel.at)),
    iconButton('copy', withKey(t('Copy'), 'Ctrl+C'), () => { copy(sel.text); closePopup(); view.unselect(); })), { above: true });
}
let localColor = 'yellow';

/** A highlight was clicked. */
function marked(h, at) {
  const text = el('textarea', { placeholder: t('Write a note'), value: h.note, rows: 3 });
  const keep = () => {
    if (!marks.highlights.includes(h) || text.value.trim() === h.note) return;
    h.note = text.value.trim();
    saveMarks();
  };
  // Also while typing, in case the window is closed.
  let pause = 0;
  text.addEventListener('input', () => { clearTimeout(pause); pause = setTimeout(keep, 600); });
  popup(at.x, at.y, el('div', { className: 'edit' }, text, el('div', { className: 'bar' },
    swatches(h.color, (c) => { h.color = localColor = c; closePopup(); saveMarks(); }),
    iconButton('copy', t('Copy'), () => { copy(h.text); closePopup(); }),
    iconButton('trash', t('Remove highlight'), () => { drop(h); closePopup(); }),
    iconButton('check', t('Done'), closePopup))), { above: true, kind: 'high', onclose: keep });
  if (!droid || !h.note) text.focus();
}

function drop(h) {
  const b = book, list = marks.highlights.includes(h) ? 'highlights' : 'bookmarks', before = marks[list];
  marks[list] = before.filter((m) => m !== h);
  saveMarks();
  say(list === 'highlights' ? t('Highlight removed.') : t('Bookmark removed.'), { name: t('Undo'), do: () => { if (book === b) { marks[list] = [...marks[list], h]; saveMarks(); } } });
}

const inOrder = (l) => [...l].sort((a, b) => a.chapter - b.chapter || (a.start ?? a.offset) - (b.start ?? b.offset));

function exportNotes() {
  const { title, author } = book.entry;
  let out = `# ${title}\n${author ? `\n${author}\n` : ''}`, part = null;
  for (const h of inOrder(marks.highlights)) {
    if (h.in !== part) { part = h.in; if (part) out += `\n## ${part}\n`; }
    out += `\n> ${h.text}\n${h.note ? `\n${h.note}\n` : ''}`;
  }
  tell('notes', { name: t('{title} notes', { title }), text: out });
}

// ---- contents, bookmarks, notes, search -------------------------------------------------------------

const TABS = { contents: t('Contents'), pages: t('Pages'), bookmarks: t('Bookmarks'), notes: t('Notes'), search: t('Find') };

function showPanel(tab, refresh) {
  const { panel } = ui;
  if (!tab || (!refresh && !panel.hidden && panel.dataset.tab === tab)) {
    hidePanel();
    if (found) { found = null; view.mark(marks.highlights, null); }
    if (view.hit) { view.hit = null; view.drawAll(); }
    return;
  }
  if (refresh && tab === 'search') return;
  panel.hidden = false;
  panel.dataset.tab = tab;
  const pdf = book.kind === 'pdf';
  const tabs = Object.entries(TABS).filter(([t]) => (t === 'pages' ? pdf || book.kind === 'images' : t === 'search' ? canFind() : book.kind === 'flow' || t !== 'notes'));
  const body = { contents: contentsList, pages: pageList, bookmarks: bookmarkList, notes: noteList, search: pdf ? pdfSearch : searchBox }[tab]();
  panel.replaceChildren(el('nav', {}, tabs.map(([t, name]) => el('button', { className: t === tab ? 'on' : '', onclick: () => t !== tab && showPanel(t) }, name))), body);
  if (refresh) return;
  const on = panel.querySelector('input') ?? panel.querySelector('.list .on');
  on?.scrollIntoView({ block: 'center' });
  (panel.querySelector('input') ?? box).focus();
}

function hidePanel() {
  ui.panel.hidden = true;
  box.focus();
}

const empty = (text) => el('p', { className: 'none' }, text);

function contentsList() {
  if (!book.toc.length) {
    if (book.kind === 'pdf') return empty(t('This PDF has no contents. "Pages" shows them all.'));
    if (book.kind === 'images') return empty(t('This comic has no contents. "Pages" shows them all.'));
    if (book.kind !== 'flow') return empty(t('This book has no contents. The slider below goes to any page.'));
    return el('div', { className: 'list' }, book.spine.map((_, i) => el('button', { onclick: () => jump(() => view.go({ chapter: i, offset: 0 })) }, t('Part {n}', { n: i + 1 }))));
  }
  const now = current();
  return el('div', { className: 'list' }, book.toc.map((t, i) =>
    el('button', { className: t === now ? 'on' : '', 'data-toc': i, style: `padding-left: ${12 + Math.min(t.depth, 6) * 16}px`, onclick: () => goHref(t.href) }, t.title)));
}

const entry = (m, go, ...inside) => el('div', { className: 'entry' }, el('button', { className: 'go', onclick: go }, inside), iconButton('close', t('Remove'), () => drop(m)));

function bookmarkList() {
  if (!marks.bookmarks.length) return empty(droid ? t('The ribbon above keeps the page you are on.') : t('Ctrl+D or the ribbon above keeps the page you are on.'));
  return el('div', { className: 'list' }, inOrder(marks.bookmarks).map((b) =>
    entry(b, () => jump(() => view.go({ chapter: b.chapter, offset: b.offset })), el('span', {}, book.kind !== 'flow' ? pageName(b.chapter) : b.text || t('Picture')), el('small', {}, [b.in, percent(b.progress ?? 0)].filter(Boolean).join(' · ')))));
}

function noteList() {
  if (!marks.highlights.length) return empty(droid ? t('Hold a word to highlight it or write a note.') : t('Select some text to highlight it or write a note.'));
  return el('div', { className: 'list' },
    el('button', { className: 'plain', onclick: exportNotes }, icon('export'), t('Save as a text file')),
    inOrder(marks.highlights).map((h) =>
      entry(h, () => jump(() => view.go({ chapter: h.chapter, offset: h.start })),
        el('span', { className: 'quote', style: `--c: rgb(${COLORS[h.color] ?? COLORS.yellow})` }, h.text), h.note && el('span', { className: 'note' }, h.note), h.in && el('small', {}, h.in))));
}

let searching = 0;
function searchBox() {
  const list = el('div', { className: 'list' }), status = el('p', { className: 'none' });
  let timer;
  const input = el('input', { type: 'search', placeholder: t('Find in this book'), spellcheck: false, oninput: () => { clearTimeout(timer); timer = setTimeout(run, 250); } });
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { clearTimeout(timer); (list.querySelector('button') ?? { click: run }).click(); } });
  async function run() {
    const me = ++searching, b = book, want = simple(input.value).low.trim();
    list.replaceChildren();
    status.textContent = want ? t('Looking') : '';
    let n = 0;
    for (let c = 0; want && c < b.spine.length && n < 500; c++) {
      const p = await chapterDoc(b, c).then((d) => plain(textOf(d)), () => null);
      if (me !== searching || book !== b) return;
      const { low, at } = p?.simple() ?? { low: '', at: [] };
      for (let i = low.indexOf(want); i >= 0 && n < 500; i = low.indexOf(want, i + want.length), n++) {
        const from = at[i], to = at[i + want.length - 1] + 1;
        const hit = { chapter: c, start: p.place(from), end: p.place(to - 1) + 1 };
        // From a whole word on, in languages with spaces.
        const before = p.line(from - 40, from), cut = from > 40 ? before.indexOf(' ') : -1;
        const end = to + 60, after = p.line(to, end);
        list.append(el('button', { onclick: (e) => {
          list.querySelector('.on')?.classList.remove('on');
          e.currentTarget.classList.add('on');
          jump(async () => { found = hit; await view.go({ chapter: c, offset: hit.start }); view.mark(marks.highlights, found); });
        } }, cut >= 0 && cut < 30 ? before.slice(cut + 1) : before.slice(from > 40 ? -20 : 0), el('mark', {}, p.line(from, to).trim()), end < p.s.length ? after.replace(/\s\S{0,15}$/, '') + '…' : after));
      }
    }
    if (me === searching) status.textContent = !want ? '' : n >= 500 ? t('The first 500 places') : n === 0 ? t('Not in this book.') : tn('{n} places', n, { one: '{n} place' });
  }
  return el('div', { className: 'find' }, input, status, list);
}

// ---- PDFs -------------------------------------------------------------------------------------------

const ask = (what, more = {}) => api(what, { id: book.entry.id, ...more });
const PEN_NAMES = { black: t('black'), red: t('red'), blue: t('blue'), green: t('green') };
const PENS = { black: '26, 24, 32', red: '225, 29, 72', blue: '37, 99, 235', green: '22, 163, 74' };
const rgb = (s) => s.split(',').map(Number);
let penColor = 'red', penWidth = 2;

/** Bookmarks go along with their pages, whose numbers in the file are `was` and then `now`. Those of
 * pages that are gone come back with them. */
function follow(was, now) {
  const at = new Map(now.map((p, i) => [p, i])), all = [...marks.bookmarks.map((m) => [m, was[m.chapter] ?? now[m.chapter]]), ...(book.gone ?? [])];
  book.gone = all.filter(([, p]) => !at.has(p));
  marks.bookmarks = all.filter(([, p]) => at.has(p)).map(([m, p]) => (at.get(p) === m.chapter ? m : { ...m, chapter: at.get(p), text: `Page ${at.get(p) + 1}` }));
}

/** The first pages of a file by their numbers. Pages put into a PDF have numbers from OTHERS on. */
const count = (n) => Array.from({ length: n }, (_, i) => i);
const OTHERS = 1e6;

/** For a PDF: the order of its pages is kept with the marks, for when it goes back to the file itself. */
function reorder(was, now) {
  const { bookmarks, order } = marks;
  follow(was, now);
  marks.order = now.every((p, i) => p === i) ? null : now.join();
  if ((order ?? null) !== marks.order || canon(bookmarks) !== canon(marks.bookmarks)) saveMarks();
}

/** A number for a page that is put in. Never one that was there before: bookmarks go by them. */
const another = () => { book.more = Math.max(book.more ?? OTHERS, ...book.pages.map((p) => p + 1)); return book.more++; };

/** What a change to the PDF did (src/books/pdf.rs, `state`). `how`: the pages after it, from those before. */
function applied(v, quiet, how = (pages) => pages) {
  if (!v || !book) return;
  // Nothing was changed, and why.
  if (v.seen == null) { if (v.said) say(v.said); return; }
  Object.assign(book.pdf, { undo: v.undo, redo: v.redo, changed: v.changed, seen: v.seen });
  const b = book, was = b.pages;
  if (how === 'undo' || how === 'redo') {
    const [from, to] = how === 'undo' ? [b.past, b.next] : [b.next, b.past];
    to.push(was);
    b.pages = from.pop() ?? was;
  } else {
    b.past.push(was);
    b.next = [];
    b.pages = how(was);
  }
  // The page that is read may be another now.
  if (String(b.pages) !== String(was)) aloud.stop();
  b.states.set(v.seen, b.pages);
  if (b.states.size > 100) b.states.delete(b.states.keys().next().value);
  if (v.sizes) { b.hidden.clear(); b.known.clear(); b.laid = v.seen; }
  if (v.spine) {
    Object.assign(book, { spine: v.spine, toc: v.toc });
    book.places = new Map(v.spine.map((c, i) => [c.href, i]));
  }
  view.changed(v);
  moved(true);
  if (v.spine && !ui.panel.hidden) showPanel(ui.panel.dataset.tab, true);
  if (v.sizes && ui.crop) ui.crop.others(canon(was) !== canon(b.pages));
  if (v.note && !quiet) say(v.said ?? v.note, v.undo && v.code !== 'undone' && { name: t('Undo'), do: () => step('undo') });
  if (v.spine && b.pages.length === v.spine.length) reorder(was, b.pages);
}

/** From the window: a PDF was put into this one. */
export const pdfNow = (e) => {
  if (book?.entry.id !== e.id) return;
  const more = (e.now?.spine?.length ?? 0) - book.pages.length;
  applied(e.now, false, (pages) => [...pages.slice(0, e.at), ...count(Math.max(0, more)).map(another), ...pages.slice(e.at)]);
};

/** A PDF isn't left before this is done. */
let working = Promise.resolve();
/** One change after the other: each has to know what the one before did to the pages. */
function inTurn(f) {
  const done = working.then(f);
  working = done.catch(() => {});
  return done;
}

/** Changes the PDF. False if it didn't work. `seen`: the state of the pages it is for, if that isn't the one now. What
 * is begun on a page goes to that page. The engine follows most of it (src/render.rs, `since`), but moving pages and
 * marking words go by the numbers it gets. */
function editPdf({ seen = book.pdf.seen, ...what }, quiet) {
  const b = book, was = b.states.get(seen) ?? b.pages;
  return inTurn(async () => {
    if (book !== b) return false;
    const now = (i) => (i === was.length ? b.pages.length : b.pages.indexOf(was[i])), gone = () => { say(t("It isn't there any more.")); return false; };
    if (what.from && seen < (b.laid ?? 0)) return gone();
    if (what.do === 'move') {
      what = { ...what, pages: what.pages.map(now), before: now(what.before) };
      if (what.before < 0 || what.pages.includes(-1)) return gone();
    }
    const out = new Set((what.pages ?? []).map((i) => (what.do === 'move' ? b.pages : was)[i])), rest = (pages) => pages.filter((p) => !out.has(p));
    const how = {
      delete: rest,
      move: (p) => [...rest(p.slice(0, what.before)), ...what.pages.map((i) => p[i]), ...rest(p.slice(what.before))],
      blank: (p) => { const at = p.indexOf(was[what.page]) + (what.after ? 1 : 0); return [...p.slice(0, at), another(), ...p.slice(at)]; },
    }[what.do];
    try {
      const v = await ask('pdf-edit', { ...what, seen });
      if (book === b) applied(v, quiet, how);
      return v?.seen != null;
    } catch (e) { say(e.message); return false; }
  });
}
const step = (way) => {
  if (book.kind !== 'pdf') return settings.editing && change({ do: way });
  const b = book;
  return inTurn(() => book === b && ask(`pdf-${way}`).then((v) => { if (book === b) applied(v, !!ui.pen, way); }, (e) => say(e.message)));
};
document.addEventListener('visibilitychange', () => { if (document.hidden && book?.kind === 'pdf') ask('pdf-keep').catch(() => {}); });

function pen(on) {
  ui.pen?.remove();
  ui.pen = null;
  view.setTool(null);
  if (!on) return moved(true);
  crop(null);
  closePopup();
  hush();
  if (!ui.panel.hidden) hidePanel();
  if (droid) bars(false);
  const pick = (how) => {
    const draws = how === 'pen';
    view.setTool(draws
      ? { draws, color: PENS[penColor], width: penWidth, drawn: (ink) => editPdf({ do: 'ink', page: ink.page, points: ink.points, color: rgb(PENS[penColor]), width: penWidth, seen: ink.seen }, true) }
      : { draws, tap: (at) => editPdf({ do: 'erase', page: at.page, at: [at.x, at.y], seen: at.seen }, true) });
    for (const b of ui.pen.querySelectorAll('[data-how]')) b.classList.toggle('on', b.dataset.how === how);
    for (const b of ui.pen.querySelectorAll('.swatch')) b.classList.toggle('on', draws && b.dataset.c === penColor);
    thick.textContent = t('{n} pt', { n: penWidth });
  };
  const thick = el('button', { className: 'now-size', title: t('Thickness'), onclick: () => { penWidth = { 1: 2, 2: 4, 4: 8, 8: 1 }[penWidth]; pick('pen'); } });
  ui.pen = el('div', { className: 'pens', role: 'toolbar', 'aria-label': t('Pen') },
    iconButton('pen', t('Pen'), () => pick('pen'), { 'data-how': 'pen' }), iconButton('rubber', t('Take marks away'), () => pick('rubber'), { 'data-how': 'rubber' }),
    Object.entries(PENS).map(([name, c]) => el('button', { className: 'swatch', title: PEN_NAMES[name], 'aria-label': PEN_NAMES[name], 'data-c': name, style: `--c: rgb(${c})`, onclick: () => { penColor = name; pick('pen'); } })), thick,
    iconButton('undo', withKey(t('Undo'), 'Ctrl+Z'), () => step('undo')), iconButton('redo', withKey(t('Redo'), 'Ctrl+Y'), () => step('redo')),
    iconButton('check', t('Done'), () => pen(false)));
  box.append(ui.pen);
  pick('pen');
}

const canCrop = () => book.kind === 'pdf' && settings.editing;

/** Finds out whether some of these pages have hidden edges, a few at a time: each has to be read for it. `go`: whether
 * anyone still wants to know. */
async function lookHidden(pages, go = () => true) {
  const b = book, { seen } = b.pdf;
  while (go() && !pages.some((p) => b.hidden.has(p))) {
    const next = pages.filter((p) => !b.known.has(p)).slice(0, 12);
    if (!next.length) return;
    const some = await ask('pdf-cropped', { pages: next }).catch(() => []);
    if (book !== b || b.pdf.seen !== seen) return;
    next.forEach((p) => b.known.add(p));
    some.forEach((p) => b.hidden.add(p));
  }
}
/** The same for a menu, which doesn't wait long for it. */
const anyHidden = async (pages) => {
  await Promise.race([lookHidden(pages), new Promise((r) => { setTimeout(r, 300); })]);
  return !!book && pages.some((p) => book.hidden?.has(p));
};

/** Cropping: a frame on the page, and below it what it is for. `chosen`: the pages picked in the list. Null ends it. */
function crop(chosen) {
  const was = ui.crop;
  ui.crop = null;
  if (was) { was.box.remove(); view.setTool(null); }
  if (!chosen) return was && moved(true);
  if (!canCrop()) return;
  pen(false);
  closePopup();
  hush();
  if (!ui.panel.hidden) hidePanel();
  if (droid) bars(false);
  let scope = chosen.length > 1 ? 'chosen' : 'this';
  const b = book, frame = new Frame(view, () => fresh());
  const here = () => (frame.sides ? frame.page : view.shown.includes(chosen[0]) ? chosen[0] : view.shown[0]);
  // Not just the page that is meant anyway.
  const some = () => chosen.some((i) => i !== here());
  const meant = () => (scope === 'all' ? count(view.pages) : scope === 'chosen' && some() ? chosen : [here()]);
  // After a click the keys belong to the page again: Enter crops.
  const pick = (which) => (e) => { scope = which; fresh(); if (e.detail) box.focus(); };
  const text = el('p', {}), choice = el('div', { className: 'choice', role: 'radiogroup', 'aria-label': t('Pages') });
  const of = { this: el('button', { role: 'radio', onclick: pick('this') }), chosen: el('button', { role: 'radio', onclick: pick('chosen') }), all: el('button', { role: 'radio', onclick: pick('all') }) };
  choice.append(of.this, of.chosen, of.all);
  const go = () => {
    if (!frame.sides || frame.held) return;
    const what = { do: 'crop', page: frame.page, frame: frame.sides, pages: meant(), seen: book.pdf.seen };
    crop(null);
    editPdf(what);
  };
  const main = el('button', { className: 'main', onclick: go }, t('Crop||button'));
  const whole = el('button', { hidden: true, onclick: () => { const pages = meant(); crop(null); editPdf({ do: 'uncrop', pages }); } }, t('Show the whole page again'));
  const me = {
    box: el('div', { className: 'crop', role: 'toolbar', 'aria-label': t('Crop pages') }, text, choice, whole, el('div', { className: 'row' }, el('button', { onclick: () => crop(null) }, t('Cancel')), main)),
    go,
    fresh,
    // After a change the frame is gone, and with other pages the choice of pages too.
    others: (moved) => { if (moved) chosen = []; fresh(); },
  };
  function fresh() {
    if (ui.crop !== me) return;
    if (scope === 'chosen' && !some()) scope = 'this';
    text.textContent = sentences(!frame.sides && t('Drag a frame on the page.'), t('Cropping only hides the edges. They stay in the file.'));
    of.this.textContent = t('This page ({n})', { n: String(here() + 1) });
    of.chosen.textContent = tn('{n} chosen pages', chosen.length, { one: '{n} chosen page' });
    of.all.textContent = tn('All {n} pages', view.pages, { one: 'All {n} page' });
    of.chosen.hidden = !some();
    of.all.hidden = view.pages < 2;
    for (const [k, b] of Object.entries(of)) b.setAttribute('aria-checked', String(k === scope));
    main.disabled = !frame.sides;
    whole.hidden = !meant().some((i) => b.hidden.has(i));
    look();
  }
  // One question at a time, as scrolling asks for a page after the other.
  let looking = false;
  async function look() {
    if (looking || !whole.hidden || meant().every((i) => b.known.has(i))) return;
    looking = true;
    const { seen } = b.pdf, now = canon(meant()), before = b.known.size;
    await lookHidden(meant(), () => ui.crop === me && canon(meant()) === now);
    looking = false;
    if (b.known.size !== before || b.pdf.seen !== seen) fresh();
  }
  ui.crop = me;
  box.insertBefore(me.box, box.querySelector('footer'));
  view.setTool({ crop: frame });
  if (chosen.length && !chosen.includes(view.shown[0])) view.go({ chapter: chosen[0], quiet: true });
  fresh();
  // What it says gets shorter. The page would get larger under the frame.
  text.style.minHeight = text.offsetHeight + 'px';
  moved(true);
  box.focus();
}

/** What can be done with a page while editing is on. */
const pageItems = async (at) => (!canCrop() ? [] : [
  '-',
  { name: t('Crop||button'), key: droid ? '' : 'C', do: () => crop([at.page]) },
  (await anyHidden([at.page])) && { name: t('Show the whole page again'), do: () => editPdf({ do: 'uncrop', pages: [at.page], seen: at.seen }) },
  { name: t('Blank page before'), do: () => editPdf({ do: 'blank', page: at.page, after: false, seen: at.seen }) },
  { name: t('Blank page after'), do: () => editPdf({ do: 'blank', page: at.page, after: true, seen: at.seen }) },
  '-',
]);

/** A note to write on a page. */
function writeNote(at, x, y) {
  const text = el('textarea', { placeholder: t('Write a note'), rows: 3 });
  let drop = false;
  const done = () => { const t = text.value.trim(); if (t && !drop) editPdf({ do: 'note', page: at.page, at: [at.x, at.y], text: t, seen: at.seen }); };
  popup(x, y, el('div', { className: 'edit' }, text, el('div', { className: 'bar' }, el('span', { className: 'gap' }), el('button', { onclick: () => { drop = true; closePopup(); } }, t('Cancel')), el('button', { className: 'main', onclick: closePopup }, t('Add')))), { above: true, kind: 'high', onclose: done });
  text.focus();
}

/** Something on a page was tapped. False if there is nothing. */
function touched(on, at, x, y) {
  const r = ui.host.getBoundingClientRect(), X = x + r.left, Y = y + r.top, by = droid ? 5 : 1;
  const remove = (hit) => iconButton('trash', t('Remove'), () => { closePopup(); editPdf({ do: 'erase', page: at.page, at: hit, seen: at.seen }); });
  const note = on.notes.find((n) => inside(n.at, at.x, at.y, by));
  if (note) {
    popup(X, Y, el('div', { className: 'edit' }, el('p', { className: 'said' }, note.text || t('An empty note.')), el('div', { className: 'bar' }, el('span', { className: 'gap' }), iconButton('copy', t('Copy'), () => { closePopup(); copy(note.text); }), remove([(note.at[0] + note.at[2]) / 2, (note.at[1] + note.at[3]) / 2]))), { above: true });
    return true;
  }
  const l = on.links.find((n) => inside(n.at, at.x, at.y, by));
  if (l) {
    let url = null;
    if (l.page != null) jump(() => view.go({ chapter: l.page }));
    else {
      try { url = new URL(l.url); } catch { /* not an address */ }
      if (url) link(url); else say(t("Shorui doesn't open this kind of link."));
    }
    return true;
  }
  if (!on.marks.some((m) => inside(m, at.x, at.y, by / 2))) return false;
  popup(X, Y, el('div', { className: 'bar' }, remove([at.x, at.y])), { above: true });
  return true;
}

/** Text was selected: what to do with it? */
function chosen(sel, at) {
  const { seen } = book.pdf, mark = (how, color) => { closePopup(); editPdf({ do: how, from: sel.from, to: sel.to, color: rgb(color), seen }); };
  popup(at.x, at.y, el('div', { className: 'bar' },
    swatches('', (name) => { localColor = name; mark('highlight', COLORS[name]); }),
    iconButton('under', t('Underline'), () => mark('underline', PENS.red)),
    iconButton('strike', t('Strike out'), () => mark('strike', PENS.red)),
    iconButton('copy', withKey(t('Copy'), 'Ctrl+C'), () => { copy(sel.text); closePopup(); view.unselect(); })), { above: true });
}

const saveCopy = (more = {}) => { say(more.print ? t('Getting it ready to print.') : t('Making the copy.')); ask('pdf-copy', more).then(hush, (e) => say(e.message)); };

/** Leaves what was done to the PDF or book, and opens the file as it is. */
function original(x, y) {
  const pdf = book.kind === 'pdf';
  popup(x, y, el('div', { className: 'ask' }, el('p', {}, pdf ? t('Throw away everything you marked and changed in this PDF? The file itself was never touched.')
    : book.kind === 'images' ? t('Throw away everything you changed in this comic? The file itself was never touched.')
    : t('Throw away everything you changed in this book? The file itself was never touched.')),
    el('div', { className: 'row' }, el('button', { onclick: closePopup }, t('Cancel')), el('button', { className: 'main', onclick: async () => {
      const b = book, { id } = b.entry, back = leave, was = new Map();
      closePopup();
      try {
        const texts = (then) => Promise.all([...new Set([...marks.highlights, ...marks.bookmarks].map((m) => m.chapter))].map(async (c) => then(c, words(textOf(await chapterDoc(b, c))))));
        await working;
        if (b.kind === 'flow') await texts((c, text) => was.set(c, text)).catch(() => {});
        await ask(pdf ? 'forget' : 'book-forget');
        if (book !== b) return;
        // What was marked stays with its words or its page.
        if (b.kind === 'flow') await texts((c, text) => was.has(c) && shift(c, was.get(c), text)).catch(() => {});
        else {
          const now = pdf ? b.pages : b.order, all = [...now, ...(b.gone ?? []).map(([, p]) => p)].filter((p) => p < OTHERS);
          reorder(now, count(Math.max(...all) + 1));
        }
        await saving;
        await open(id, back);
      } catch (e) { say(e.message); trouble(e); }
    } }, t('Throw away')))));
}

const editItem = () => ({ name: t('Editing'), on: settings.editing, do: () => {
  const on = !settings.editing, { kind } = book;
  prefs.set('editing', on);
  if (!on) { writing(false); crop(null); }
  if (kind !== 'flow' && (on ? kind === 'pdf' || !ui.panel.hidden : !ui.panel.hidden)) showPanel(on ? 'pages' : ui.panel.dataset.tab, true);
  moved(true);
  say(!on ? t('Editing is off.') : kind === 'pdf' ? t('Editing is on: pages can be moved, turned, cropped and deleted.') : t('Editing is on. The pen starts it. The file itself stays as it is.'));
} });

/** What can be done with the whole PDF. */
const pdfItems = (x, y) => [
  { name: t('Save a copy'), do: () => saveCopy() },
  { name: t('Print'), do: () => saveCopy({ print: true }) },
  editItem(),
  book.pdf.changed && { name: t('Back to the original'), danger: true, do: () => original(x, y) },
];

/** A page was held where there are no words. */
async function held(at, x, y) {
  const b = book, r = ui.host.getBoundingClientRect(), more = await pageItems(at);
  if (book !== b) return;
  hush();
  menu(x + r.left, y + r.top, [
    { name: t('Add a note here'), do: () => writeNote(at, x + r.left, y + r.top) },
    { name: t('Pen'), do: () => pen(true) },
    ...more,
    { name: t('Save this page as a PDF'), do: () => saveCopy({ pages: [at.page] }) },
  ]);
}

let picked = new Set();
/** All pages, small. With editing on they can be picked and changed. */
function pageList() {
  const { editing } = settings, n = book.spine.length, pdf = book.kind === 'pdf';
  const size = (i) => (pdf ? view.sizes[i] : [2, 3]);
  const edit = pdf ? editPdf : (v) => movePages(v);
  picked = new Set([...picked].filter((i) => editing && i < n));
  const list = el('div', { className: 'list thumbs' });
  const cell = (i) => {
    const [w, h] = size(i);
    const pic = el('div', { className: pdf ? 'thumb' : 'thumb whole', style: `padding-bottom: ${Math.min(200, (h / w) * 100)}%` });
    return el('button', { 'data-page': i, className: ((pdf ? i === view.shown[0] : view.shown.includes(i)) ? 'on' : '') + (picked.has(i) ? ' picked' : ''), 'aria-label': pageName(i), 'aria-pressed': editing && String(picked.has(i)), onclick: (e) => {
      if (!editing) return jump(() => view.go({ chapter: i }));
      if (picked.has(i)) picked.delete(i); else picked.add(i);
      e.currentTarget.classList.toggle('picked', picked.has(i));
      bar();
    } }, pic, el('small', {}, String(i + 1)));
  };
  list.append(...book.spine.map((_, i) => cell(i)));
  const show = () => {
    const top = list.scrollTop - 400, end = list.scrollTop + list.clientHeight + 400;
    for (const b of list.children) {
      const pic = b.firstChild;
      if (pic.firstChild || b.offsetTop > end || b.offsetTop + b.offsetHeight < top) continue;
      const i = +b.dataset.page;
      pic.append(el('img', { alt: '', draggable: false, src: pdf ? view.url(i, Math.min(1, 220 / size(i)[0])) : `/thumb/${book.entry.id}/${book.order[i]}` }));
    }
  };
  list.addEventListener('scroll', show);
  setTimeout(() => { list.querySelector('.on')?.scrollIntoView({ block: 'center' }); show(); }, 0);
  if (!editing) return list;

  const tools = el('div', { className: 'pagetools' });
  function bar() {
    const p = [...picked].sort((a, b) => a - b), { seen } = pdf ? book.pdf : {};
    const more = async (e) => {
      const b = book, r = e.currentTarget.getBoundingClientRect(), hidden = await anyHidden(p), blank = (page, after) => () => { picked = new Set(); edit({ do: 'blank', page, after, seen }); };
      if (book !== b || !tools.isConnected) return;
      hush(); // it would lie over the menu
      menu(r.left, r.bottom + 6, [
        hidden && { name: t('Show the whole page again'), do: () => edit({ do: 'uncrop', pages: p, seen }) },
        { name: t('Blank page before'), do: blank(p[0], false) }, { name: t('Blank page after'), do: blank(p[p.length - 1], true) },
      ]);
    };
    const move = (e) => {
      const r = e.currentTarget.getBoundingClientRect();
      askName(r.left, r.top, t('Before which page? 1 to {n}', { n: String(n + 1) }), '', (v) => {
        const to = parseInt(v, 10) - 1;
        if (!(to >= 0 && to <= n)) return say(t('There is no such page.'));
        picked = new Set();
        edit({ do: 'move', pages: p, before: to, seen });
      });
    };
    tools.replaceChildren(...(p.length ? [
      el('span', {}, p.length === 1 ? pageName(p[0]) : tn('{n} pages', p.length, { one: '{n} page' })),
      pdf && iconButton('left', t('Turn left'), () => edit({ do: 'rotate', right: false, pages: p })),
      pdf && iconButton('right', t('Turn right'), () => edit({ do: 'rotate', right: true, pages: p })),
      pdf && iconButton('crop', t('Crop||button'), () => crop(p)),
      iconButton('scroll', t('Move'), move),
      pdf && iconButton('export', t('Save as a new PDF'), () => saveCopy({ pages: p })),
      iconButton('trash', t('Delete'), () => {
        if (p.length >= n) return say(pdf ? t("A PDF can't be without pages.") : t("A comic can't be without pages."));
        picked = new Set();
        edit({ do: 'delete', pages: p }).then((ok) => ok && say(t('Deleted.'), { name: t('Undo'), do: () => step('undo') }));
      }),
    ] : [el('span', {}, droid ? t('Tap pages to change them') : t('Click pages to change them'))]).concat(!pdf ? [] : iconButton('plus', p.length ? t('Insert a PDF before page {n}', { n: String(p[0] + 1) }) : t('Insert a PDF at the end'), () => tell('insert', { at: p.length ? p[0] : n })), pdf && p.length > 0 && iconButton('more', t('More'), more)).filter(Boolean));
  }
  bar();
  return el('div', { className: 'find' }, list, tools);
}

function pdfSearch() {
  const list = el('div', { className: 'list' }), status = el('p', { className: 'none' }), b = book;
  let timer;
  const input = el('input', { type: 'search', placeholder: t('Find in this PDF'), spellcheck: false, oninput: () => { clearTimeout(timer); timer = setTimeout(run, 250); } });
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { clearTimeout(timer); (list.querySelector('button') ?? { click: run }).click(); } });
  const line = (h) => el('button', { onclick: (e) => {
    list.querySelector('.on')?.classList.remove('on');
    e.currentTarget.classList.add('on');
    jump(() => {
      view.hit = h;
      view.drawAll();
      const down = h.rects[0][1] / view.sizes[h.page][1] - 180 / view.places[h.page].h;
      return view.go({ chapter: h.page, offset: Math.max(1, Math.round(down * 1000)) });
    });
  } }, h.before, el('mark', {}, h.matched), h.after, el('small', {}, pageName(h.page)));
  async function run() {
    const me = ++searching, want = input.value.trim();
    list.replaceChildren();
    status.textContent = want ? t('Looking') : '';
    let n = 0;
    for (let from = want ? 0 : null; from != null && n < 1000;) {
      const r = await api('pdf-find', { id: b.entry.id, find: want, from }).catch(() => null);
      if (me !== searching || book !== b) return;
      if (!r) break;
      n += r.hits.length;
      list.append(...r.hits.map(line));
      from = r.next;
      if (from != null) status.textContent = n ? t('{n} so far, page {page} of {all}', { n, page: String(from), all: String(b.spine.length) }) : t('None so far, page {page} of {all}', { page: String(from), all: String(b.spine.length) });
    }
    if (me === searching) status.textContent = !want ? '' : n === 0 ? t('Not in this PDF. Scanned pages have no text to find.') : tn('{n} places', n, { one: '{n} place' });
  }
  return el('div', { className: 'find' }, input, status, list);
}

// ---- changing books and comics (src/books/edit.rs) --------------------------------------------------

const editable = () => book.kind === 'flow' || book.kind === 'images';

/** What can be done with the whole book. */
const bookItems = (x, y) => [
  editItem(),
  settings.editing && { name: book.kind === 'flow' ? t('Change the text') : t('Write on the pages'), on: !!ui.write, do: () => writing(!ui.write) },
  settings.editing && book.kind === 'images' && { name: t('Move or delete pages'), do: () => showPanel('pages', true) },
  book.edits.changed && { name: t('Save a copy with your changes'), do: saveBook },
  book.edits.changed && { name: t('Back to the original'), danger: true, do: () => original(x, y) },
].filter(Boolean);

/** Puts the pages of a comic in their order. Bookmarks go along. */
function lay(now) {
  book.edits = now;
  if (book.kind !== 'images') return;
  const was = book.order, order = now.order ?? book.all.map((_, i) => i);
  if (was && canon(was) === canon(order)) return;
  book.order = order;
  book.spine = order.map((i) => book.all[i]);
  book.places = new Map(book.spine.map((c, i) => [c.href, i]));
  if (!was) return;
  const here = order.indexOf(was[view.chapter]), { bookmarks } = marks;
  follow(was, order);
  if (canon(bookmarks) !== canon(marks.bookmarks)) saveMarks();
  return here < 0 ? Math.min(view.chapter, order.length - 1) : here;
}

const words = (text) => text.nodes.map(({ n }) => n.data).join('');

/** Marks after a change stay with their words. `a` and `b`: the text of the chapter before and now. */
function shift(chapter, a, b) {
  let start = 0, end = 0;
  const most = Math.min(a.length, b.length);
  while (start < most && a[start] === b[start]) start++;
  while (end < most - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++;
  const to = (x) => (x <= start ? x : x >= a.length - end ? x + b.length - a.length : Math.min(x, b.length - end));
  /** Where `said` is now, if `at` isn't it: between two changes words are looked for, the nearest ones that are the same. */
  const near = (said, at) => {
    if (b.substr(at, said.length) === said) return at;
    const on = b.indexOf(said, Math.max(start, at)), back = b.lastIndexOf(said, at);
    const fits = [back, on].filter((i) => i >= start && i <= b.length - end).sort((x, y) => Math.abs(x - at) - Math.abs(y - at));
    return fits.length ? fits[0] : -1;
  };
  let any = false;
  const all = (list, keys) => list.map((m) => {
    if (m.chapter !== chapter) return m;
    const [k] = keys, long = m.end - m[k] || 40, now = Object.fromEntries(keys.map((key) => [key, to(m[key])]));
    const there = near(a.substr(m[k], long), now[k]);
    if (there >= 0 && there !== now[k]) { now[k] = there; if (m.end) now.end = there + long; }
    if (keys.every((key) => now[key] === m[key])) return m;
    any = true;
    return { ...m, ...now };
  });
  const highlights = all(marks.highlights, ['start', 'end']).filter((h) => h.end > h.start), bookmarks = all(marks.bookmarks, ['offset']);
  if (any) { Object.assign(marks, { highlights, bookmarks }); saveMarks(); }
}

/** Changes something, and shows it. False if it didn't work. */
async function change(what) {
  const b = book;
  b.texts = b.texts ?? new Map();
  if (what.href && b.kind === 'flow') b.texts.set(what.href, words(view.text));
  let now;
  try { now = await ask('edit', what); } catch (e) { say(e.message); return false; }
  if (book !== b) return false;
  const page = lay(now), at = now.at ? b.places.get(now.at) ?? -1 : -1;
  if (b.kind === 'images') {
    if (page != null) { view.cache.clear(); await view.go({ chapter: page, quiet: true, exact: true }); savePlace(); }
    else if (at >= 0) {
      view.cache.delete(at);
      if (view.shown.includes(at)) await view.redraw(at); else await view.go({ chapter: at });
    }
    if (book === b && !ui.panel.hidden) showPanel(ui.panel.dataset.tab, true);
  } else if (at >= 0) {
    await view.go({ chapter: at, offset: at === view.chapter ? view.offset : 0, reload: true, quiet: true });
    if (book !== b) return false;
    const text = words(view.text), old = b.texts.get(now.at);
    if (old != null) shift(at, old, text);
    b.texts.set(now.at, text);
  }
  if (book !== b) return false;
  moved(true);
  return true;
}

/** Writing: a tap on a paragraph changes it, and on a comic you draw a box and type. */
function writing(on) {
  ui.write?.remove();
  ui.layer?.remove();
  ui.write = ui.layer = null;
  if (!on) return moved(true);
  aloud.stop();
  closePopup();
  hush();
  if (!ui.panel.hidden) hidePanel();
  if (droid) bars(false);
  const flow = book.kind === 'flow';
  const can = (way) => {
    const b = iconButton(way, way === 'undo' ? withKey(t('Undo'), 'Ctrl+Z') : withKey(t('Redo'), 'Ctrl+Y'), () => step(way));
    ui.fresh.push(() => { b.disabled = !book.edits[way]; });
    return b;
  };
  ui.write = el('div', { className: 'pens', role: 'toolbar', 'aria-label': t('Writing') },
    el('span', { className: 'how' }, flow ? (droid ? t('Tap a paragraph') : t('Click a paragraph to change it')) : droid ? t('Draw a box') : t('Draw a box over a speech bubble')),
    iconButton('back', flow ? t('Page back') : t('Page to the left'), () => view.turn(view.leftward ? 1 : -1)), iconButton('next', flow ? t('Page on') : t('Page to the right'), () => view.turn(view.leftward ? -1 : 1)),
    can('undo'), can('redo'), iconButton('check', t('Done'), () => writing(false)));
  box.append(ui.write);
  if (!flow) layer();
  moved(true);
}

/** A paragraph was clicked while writing. */
function write(e) {
  if (!ui.write) return false;
  const p = paragraph(e.target);
  if (!p) return false;
  writeParagraph(p);
  return true;
}

/** All paragraphs of the chapter that can be changed. */
const paragraphs = () => [...view.doc.querySelectorAll(BLOCKS)].filter((e) => e !== view.tail && !e.querySelector(BLOCKS) && e.textContent.trim());

async function writeParagraph(p) {
  const b = book, href = b.spine[view.chapter].href, place = { href, tag: p.tag, n: p.n, old: p.old }, i = paragraphs().indexOf(p.node);
  let got;
  try { got = await ask('edit', { do: 'get', ...place }); } catch (e) { return say(e.message); }
  if (book !== b || !ui.write) return;
  const text = editor(got.inside, got.xml), before = text.source();
  text.lang = view.doc.documentElement.lang; // the letters of the book
  let what = 'keep';
  const end = (how) => () => { what = how; closePopup(); };
  const bold = (how) => (e) => { e.preventDefault(); text.focus(); document.execCommand(how); };
  const hold = { onmousedown: (e) => e.preventDefault() }; // the selection stays
  const r = view.toWindow(p.node.getBoundingClientRect());
  text.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') { e.preventDefault(); end('keep')(); }
    if (e.key === 'Enter' && e.ctrlKey) { e.preventDefault(); end('next')(); }
  });
  popup(droid ? innerWidth / 2 : r.x, droid ? 0 : Math.max(60, r.y), el('div', { className: 'edit wide' }, text, el('div', { className: 'bar' },
    el('button', { className: 'ib', title: withKey(t('Bold'), 'Ctrl+B'), 'aria-label': t('Bold'), ...hold, onclick: bold('bold') }, el('b', {}, t('B||letter on the button for bold'))),
    el('button', { className: 'ib', title: withKey(t('Italic'), 'Ctrl+I'), 'aria-label': t('Italic'), ...hold, onclick: bold('italic') }, el('i', {}, t('I||letter on the button for italic'))),
    iconButton('plus', t('Add a paragraph after this one'), end('after')),
    iconButton('trash', t('Delete this paragraph'), end('remove')),
    el('span', { className: 'gap' }),
    ...(droid ? [iconButton('close', t('Cancel'), end('drop')), iconButton('next', t('Keep it and go to the next paragraph'), end('next'))] : [
      el('button', { onclick: end('drop') }, t('Cancel')),
      el('button', { title: withKey(t('Keep it and go to the next paragraph'), 'Ctrl+Enter'), onclick: end('next') }, t('Next'))]),
    el('button', { className: 'main', onclick: end('keep') }, t('Done')))), { above: true, kind: 'high', onclose: () => done(text.source()) });
  text.focus();
  async function done(source) {
    if (book !== b || what === 'drop') return;
    const open = (k) => {
      const node = paragraphs()[k];
      if (!node || !ui.write) return say(t('That was the last paragraph of this chapter.'));
      view.toOffset(view.placeOf(node, 0));
      moved();
      writeParagraph(paragraph(node));
    };
    if (what === 'remove') {
      if (await change({ do: 'text', ...place, how: 'remove' })) say(t('Paragraph deleted.'), { name: t('Undo'), do: () => step('undo') });
      return;
    }
    if (source !== before && !(await change({ do: 'text', ...place, how: '', new: source }))) return;
    if (book !== b) return;
    if (what === 'next') return open(i + 1);
    if (what === 'after') {
      const now = paragraph(paragraphs()[i]);
      if (now && (await change({ do: 'text', href, tag: now.tag, n: now.n, old: now.old, how: 'after', new: t('New paragraph') }))) open(i + 1);
    }
  }
}

/** Lies over the pages of a comic while you write on them. */
function layer() {
  const frame = el('i', { hidden: true });
  const node = (ui.layer = el('div', { className: 'layer' }, frame));
  const touch = !window.PointerEvent;
  let from = null;
  const at = (e) => e.changedTouches?.[0] ?? e;
  const start = (e) => {
    if (e.button || (e.isPrimary === false)) { from = null; frame.hidden = true; return; }
    const { clientX: x, clientY: y } = at(e);
    from = closePopup() ? null : { x, y, spot: view.spot(x, y) };
    if (from && node.setPointerCapture && e.pointerId != null) node.setPointerCapture(e.pointerId);
  };
  const cut = (e) => {
    const { clientX, clientY } = at(e), { r } = from.spot;
    const x = Math.max(r.left, Math.min(r.right, clientX)), y = Math.max(r.top, Math.min(r.bottom, clientY));
    return { left: Math.min(x, from.x), top: Math.min(y, from.y), width: Math.abs(x - from.x), height: Math.abs(y - from.y) };
  };
  const move = (e) => {
    if (!from?.spot || view.pinched) { frame.hidden = true; return; }
    if (e.cancelable) e.preventDefault();
    const c = cut(e), o = node.getBoundingClientRect();
    frame.hidden = c.width < 8 && c.height < 8;
    frame.style.cssText = `left:${c.left - o.left}px;top:${c.top - o.top}px;width:${c.width}px;height:${c.height}px`;
  };
  const stop = (e) => {
    const was = from;
    if (!was?.spot || view.pinched) { from = null; frame.hidden = true; return; }
    const c = cut(e), { r, i } = was.spot, { href } = book.spine[i], boxes = book.edits.boxes[href] ?? [];
    from = null;
    frame.hidden = true;
    if (c.width >= 14 && c.height >= 14) return writeBox(i, null, { x: (c.left - r.left) / r.width, y: (c.top - r.top) / r.height, w: c.width / r.width, h: c.height / r.height });
    const on = (b) => was.spot.x >= b.x && was.spot.x <= b.x + b.w && was.spot.y >= b.y && was.spot.y <= b.y + b.h;
    let hit = boxes.length - 1;
    while (hit >= 0 && !on(boxes[hit])) hit--;
    if (hit >= 0) writeBox(i, hit, boxes[hit]);
  };
  node.addEventListener(touch ? 'touchstart' : 'pointerdown', start);
  node.addEventListener(touch ? 'touchmove' : 'pointermove', move);
  node.addEventListener(touch ? 'touchend' : 'pointerup', stop);
  node.addEventListener(touch ? 'touchcancel' : 'pointercancel', () => { from = null; frame.hidden = true; });
  node.addEventListener('wheel', (e) => view.roll(e, true), { passive: false });
  if (droid) view.fingers(node, (t, type, f, o) => t.addEventListener(type, f, o), true);
  ui.host.parentNode.append(node);
  const fit = () => { const { offsetLeft: l, offsetTop: t, offsetWidth: w, offsetHeight: h } = ui.host; node.style.cssText = `left:${l}px;top:${t}px;width:${w}px;height:${h}px`; };
  ui.fresh.push(() => { if (ui.layer === node) fit(); });
  fit();
}

/** The picture of a page as it is in the file. */
const picture = (href) => new Promise((done, bad) => {
  const img = el('img', { alt: '' });
  img.onload = () => done(img);
  img.onerror = () => bad(new Error(t("This page can't be read.")));
  img.src = bookUrl(book.entry.id, href);
});

/** The text of a box on a page. `n`: which one, or null for a new one. */
async function writeBox(i, n, b) {
  const { href } = book.spine[i], own = book;
  let look = b.paper ? { paper: b.paper, ink: b.ink } : null;
  if (!look) {
    try {
      const img = await picture(href), c = written(img, []);
      look = around(c.getContext('2d'), b, c.width, c.height);
    } catch { look = { paper: '#fff', ink: '#111' }; }
  }
  if (book !== own || !ui.write) return;
  let what = 'keep', scale = b.scale ?? 1;
  const text = el('textarea', { placeholder: t('Type the text'), rows: 3, value: b.text ?? '' });
  const end = (how) => () => { what = how; closePopup(); };
  const size = el('button', { className: 'now-size', title: t('Size of the letters'), onclick: () => { scale = { 1: 0.8, 0.8: 0.6, 0.6: 1 }[scale] ?? 1; show(); } });
  const show = () => { size.textContent = percent(scale); text.style.background = look.paper; text.style.color = look.ink; };
  show();
  text.addEventListener('keydown', (e) => { if (e.key === 'Enter' && e.ctrlKey) { e.preventDefault(); e.stopPropagation(); end('keep')(); } });
  const r = ui.host.getBoundingClientRect();
  popup(r.left + r.width / 2, droid ? 0 : r.top + r.height / 2, el('div', { className: 'edit' }, text, el('div', { className: 'bar' },
    size,
    iconButton('paper', t('Black and white the other way round'), () => { look = { paper: look.ink === '#fff' ? '#fff' : '#111', ink: look.ink === '#fff' ? '#111' : '#fff' }; show(); }),
    n != null && iconButton('trash', t('Delete'), end('remove')),
    el('span', { className: 'gap' }),
    el('button', { onclick: end('drop') }, t('Cancel')), el('button', { className: 'main', onclick: end('keep') }, t('Done')))), { above: true, kind: 'high', onclose: () => {
    if (book !== own || what === 'drop') return;
    const boxes = [...(book.edits.boxes[href] ?? [])], t = text.value.trim();
    if (n == null && !t) return; // nothing was written
    const now = { x: b.x, y: b.y, w: b.w, h: b.h, text: t, scale, ...look };
    if (what === 'remove') boxes.splice(n, 1); else if (n == null) boxes.push(now); else boxes[n] = now;
    if (canon(boxes) !== canon(book.edits.boxes[href] ?? [])) change({ do: 'boxes', href, boxes });
  } });
  text.focus();
}

/** Moves or deletes pages of a comic. */
function movePages(v) {
  const gone = new Set(v.pages), part = (a, b) => book.order.slice(a, b).filter((_, i) => !gone.has(a + i));
  const order = v.do === 'delete' ? part(0) : [...part(0, v.before), ...v.pages.map((i) => book.order[i]), ...part(v.before)];
  return change({ do: 'order', order });
}

async function saveBook() {
  const b = book, { boxes } = b.edits;
  say(t('Making the copy.'));
  try {
    let fresh = true;
    for (let i = 0; b.kind === 'images' && i < b.spine.length; i++) {
      const { href } = b.spine[i];
      if (!boxes[href]) continue;
      const data = written(await picture(href), boxes[href]).toDataURL('image/jpeg', 0.93).split(',')[1];
      // In pieces: Android's page can't send much at once.
      for (let at = 0; at < data.length; at += 96000, fresh = false) await api('drawn', { id: b.entry.id, n: b.order[i], fresh, data: data.slice(at, at + 96000) });
      if (book !== b) return;
    }
    await ask('book-copy');
    hush();
  } catch (e) { say(e.message); trouble(e); }
}

// ---- reading settings -------------------------------------------------------------------------------

/** Larger letters, or pages. 0: as usual. */
function larger(d) {
  if (book.kind === 'flow') return set('size', d ? settings.size + d : DEFAULTS.size);
  if (droid) return; // two fingers do that
  if (book.kind === 'pdf') {
    view.closer(d ? view.zoomed * (d > 0 ? 1.25 : 0.8) : 1, view.W / 2, view.H / 2);
    zoom = view.zoomed;
    return moved(true);
  }
  zoom = d ? (d > 0 ? ZOOMS.find((z) => z > zoom) : ZOOMS.findLast((z) => z < zoom)) ?? zoom : 1;
  view.apply(viewSettings());
}

const fit = (how) => { zoom = 1; set('fit', how); };
const isTwo = () => (book.kind === 'pdf' ? settings.columns === '2' : book.kind === 'flow' ? settings.mode === 'pages' && view.columns === 2 : view.shown.length === 2);
function two() {
  const on = !isTwo();
  if (book.kind === 'flow' && settings.mode !== 'pages') settings.mode = 'pages';
  set('columns', on ? '2' : '1');
}

/** The papers as small dots. */
const paperDots = () => el('div', { className: 'paper-dots' }, Object.entries(PAPERS).map(([id, p]) =>
  el('button', { title: p.name, 'aria-label': p.name, 'aria-pressed': String(settings.paper === id), style: `background: ${p.bg}; color: ${p.ink}`, onclick: () => { closePopup(); set('paper', id); } }, 'a')));
const lights = () => [['normal', t('As they are')], ['dim', t('Dimmed')], ['invert', t('Inverted, for white pages at night')]].map(([v, name]) => ({ name, on: settings.light === v, do: () => set('light', v) }));

/** What you want at hand while reading. */
function hotbar() {
  ui.fresh = [];
  const quick = (name, tip, act, on) => {
    const b = iconButton(name, tip, act);
    if (on) ui.fresh.push(() => { b.classList.toggle('on', on()); b.setAttribute('aria-pressed', String(on())); });
    return b;
  };
  const below = (e) => { const r = e.currentTarget.getBoundingClientRect(); return [r.left, r.bottom + 6]; };
  const flow = book.kind === 'flow', gap = () => el('i');
  const now = el('button', { className: 'now-size', title: withKey(flow ? t('Text size. Click for the default') : t('Click to fit again'), 'Ctrl+0'), onclick: () => larger(0) });
  ui.fresh.push(() => { now.textContent = flow ? settings.size : percent(Math.round(zoom * 100) / 100); });
  const size = flow || !droid ? [quick('minus', withKey(flow ? t('Smaller text') : t('Zoom out'), 'Ctrl+-'), () => larger(-1)), now, quick('plus', withKey(flow ? t('Larger text') : t('Zoom in'), 'Ctrl++'), () => larger(1)), gap()] : [];
  const pair = quick('two', t('Two pages side by side'), two, isTwo);
  const can = (way) => {
    const b = quick(way, way === 'undo' ? withKey(t('Undo'), 'Ctrl+Z') : withKey(t('Redo'), 'Ctrl+Y'), () => step(way));
    ui.fresh.push(() => { b.hidden = !book.pdf.undo && !book.pdf.redo; b.disabled = !book.pdf[way]; });
    return b;
  };
  const write = quick('pen', flow ? t('Change the text') : t('Write on the pages'), () => writing(!ui.write), () => !!ui.write);
  ui.fresh.push(() => { write.hidden = !settings.editing || !editable(); });
  const loud = quick('aloud', withKey(t('Read aloud'), 'Ctrl+Shift+U'), () => (aloud.reading() ? aloud.stop() : readAloud()), aloud.reading);
  loud.hidden = droid || !canFind();
  const more = quick('more', t('More'), (e) => { const at = below(e); menu(...at, bookItems(...at)); });
  ui.fresh.push(() => { pair.hidden = flow && view.vertical; });
  if (book.kind === 'pdf') {
    const cut = quick('crop', withKey(t('Crop pages'), 'C'), () => crop(ui.crop ? null : []), () => !!ui.crop);
    ui.fresh.push(() => { cut.hidden = !settings.editing; });
    return [...size, ...(droid ? [] : FITS.slice(0, 2).map(([v, name, pic]) => quick(pic, name, () => fit(v), () => (settings.fit === 'page') === (v === 'page')))),
      pair, loud, gap(), quick('pen', t('Pen'), () => pen(!ui.pen), () => !!ui.pen), cut, can('undo'), can('redo'), gap(),
      quick('paper', t('Brightness'), (e) => menu(...below(e), lights())),
      quick('more', t('Save, print and edit'), (e) => { const at = below(e); menu(...at, pdfItems(...at)); })];
  }
  return [...size, ...(flow ? [
    ...(droid ? [] : [quick('wide', t('Fill the window'), () => set('fill', !settings.fill), () => settings.fill)]), // a phone has no room for it
    pair,
    quick('scroll', t('Scroll instead of turning pages'), () => set('mode', settings.mode === 'pages' ? 'scroll' : 'pages'), () => settings.mode !== 'pages'),
    gap(),
    quick('paper', t('Paper'), (e) => popup(...below(e), paperDots())),
    loud,
    write, more,
  ] : [
    ...FITS.map(([v, name, pic]) => quick(pic, name, () => fit(v), () => settings.fit === v)),
    pair,
    gap(),
    quick('paper', t('Brightness'), (e) => menu(...below(e), lights())),
    ...(editable() ? [write, more] : []),
  ])];
}

async function pdfMenu(x, y, sel) {
  const b = book, r = ui.host.getBoundingClientRect(), at = view.spot(x - r.left, y - r.top), more = await pageItems(at);
  if (book !== b) return;
  const mark = (name, how, color) => ({ name, do: () => editPdf({ do: how, from: sel.from, to: sel.to, color: rgb(color), seen: at.seen }) });
  menu(x, y, [
    ...(sel ? [{ name: t('Copy'), key: 'Ctrl+C', do: copySelection }, mark(t('Highlight||verb'), 'highlight', COLORS[localColor]), mark(t('Underline'), 'underline', PENS.red), mark(t('Strike out'), 'strike', PENS.red), !droid && japanese(sel.text) && { name: t('Look up'), do: () => lookUp(x, y, sel.text) }, !droid && { name: t('Read aloud from here'), do: () => readAloud(true) }, '-'] : []),
    { name: t('Add a note here'), do: () => writeNote(at, x, y) },
    { name: t('Pen'), do: () => pen(true) },
    { name: t('Bookmark'), on: !!bookmarkHere(), do: toggleBookmark, key: 'Ctrl+D' },
    { name: t('Find'), do: () => showPanel('search'), key: 'Ctrl+F' },
    { name: t('All pages'), do: () => showPanel('pages') },
    ...(more.length ? more : ['-']),
    ...FITS.slice(0, 2).map(([v, name]) => ({ name, on: (settings.fit === 'page') === (v === 'page'), do: () => fit(v) })),
    { name: t('Two pages side by side'), on: isTwo(), do: two },
    ...lights(),
    '-',
    ...pdfItems(x, y),
    '-',
    { name: t('Full screen'), on: box.classList.contains('full'), do: toggleFull, key: 'F11' },
    { name: t('All books'), do: close, key: 'Ctrl+W' },
  ]);
}

/** The right-click menu. */
function context(x, y) {
  const flow = book.kind === 'flow', sel = view.selection();
  if (book.kind === 'pdf') return pdfMenu(x, y, sel);
  const go = (name, f, key) => ({ name, do: f, key });
  menu(x, y, [
    ...(sel ? [go(t('Copy'), () => { copy(sel.text); view.unselect(); }, 'Ctrl+C'), go(t('Highlight||verb'), () => highlight(sel, localColor)), go(t('Add a note'), () => marked(highlight(sel, localColor), { x, y })), !droid && japanese(sel.text) && go(t('Look up'), () => lookUp(x, y, sel.text)), flow && !droid && go(t('Read aloud from here'), () => readAloud(true)), '-'] : []),
    { name: t('Bookmark'), on: !!bookmarkHere(), do: toggleBookmark, key: 'Ctrl+D' },
    go(t('Contents'), () => showPanel('contents'), 'Ctrl+B'),
    flow && go(t('Find'), () => showPanel('search'), 'Ctrl+F'),
    trail.length > 0 && go(t('Back to where you were'), goBack, 'Backspace'),
    '-',
    go(flow ? t('Larger text') : t('Zoom in'), () => larger(1), 'Ctrl++'),
    go(flow ? t('Smaller text') : t('Zoom out'), () => larger(-1), 'Ctrl+-'),
    ...(flow ? [{ name: t('Fill the window'), on: settings.fill, do: () => set('fill', !settings.fill) }] : FITS.map(([v, name]) => ({ name, on: settings.fit === v, do: () => fit(v) }))),
    !(flow && view.vertical) && { name: t('Two pages side by side'), on: isTwo(), do: two },
    ...(flow ? [
      { name: t('Scroll instead of pages'), on: settings.mode !== 'pages', do: () => set('mode', settings.mode === 'pages' ? 'scroll' : 'pages') },
      { name: t('Coloured text'), on: settings.colored, do: () => set('colored', !settings.colored) },
      paperDots(),
    ] : [
      { name: t('Right to left'), on: view.leftward, do: () => turnsLeft(!view.leftward) },
      '-',
      ...lights(),
    ]),
    '-',
    ...(editable() ? [...bookItems(x, y), '-'] : []),
    { name: t('Full screen'), on: box.classList.contains('full'), do: toggleFull, key: 'F11' },
    go(t('All reading settings'), () => showSettings(), 'Ctrl+T'),
    go(t('All books'), close, 'Ctrl+W'),
  ]);
}

const turnsLeft = (on) => { marks.rtl = on; view.apply(viewSettings()); saveMarks(); };

/** Back to how the reading settings were at first. */
function usual(kind, again) {
  const b = book, flow = kind === 'flow', keys = LOOK[flow ? 'flow' : 'pages'], rtl = marks?.rtl;
  const before = Object.fromEntries(keys.map((k) => [k, settings[k]]));
  const put = (from, way) => {
    for (const k of keys) settings[k] = from[k];
    settings.colors = { ...settings.colors };
    zoom = 1;
    if (b && !flow && marks.rtl !== way) { marks.rtl = way; saveMarks(); }
    look(true);
  };
  put(DEFAULTS, null);
  closePopup();
  again();
  say(t('The reading settings are back to their defaults.'), { name: t('Undo'), do: () => { if (book === b) put(before, rtl); } });
}

let settingsTimer;
/** The settings as they were last loaded or saved here. Only what is different from them is written. */
let kept = JSON.stringify(settings);
function set(name, value) {
  if (RANGES[name]) {
    const [a, b, step] = RANGES[name];
    value = Math.max(a, Math.min(b, +(Math.round(value / step) * step).toFixed(2)));
  }
  settings[name] = value;
  look(name === 'align' || name === 'direction');
}

/** Shows the settings in the open book, if there is one, and keeps them. */
function look(again) {
  if (book) {
    colours();
    view.apply(viewSettings(), again);
  }
  document.querySelector('.sample')?.fresh();
  keep();
}

/** A few lines as they will look, for when no book is open. */
function sample() {
  const p = el('div', { className: 'sample', 'aria-hidden': 'true' }, t('The keeper counted the ships every evening, and wrote them down in a green book.'));
  p.fresh = () => {
    const paper = PAPERS[settings.paper];
    Object.assign(p.style, { background: paper.bg, color: paper.ink, fontFamily: FONTS[settings.font]?.[1] || 'serif', fontSize: `${settings.size}px`, lineHeight: settings.line, textAlign: settings.align === 'justify' ? 'justify' : 'left', padding: `12px ${settings.fill ? 12 : Math.min(48, settings.margin)}px` });
  };
  p.fresh();
  return p;
}

/** The phone's settings, from the shelf. `rest`: what isn't about reading. `renew`: the page once more. */
export function allSettings(rest, renew) {
  const again = () => allSettings(rest, renew);
  const open = (kind) => () => { closePopup(); showSettings(kind, again); };
  popup(0, 0, el('div', { className: 'reading all' },
    el('div', { className: 'settings-title' }, el('strong', {}, t('Settings')), iconButton('close', t('Close settings'), closePopup)),
    el('h2', {}, t('Reading')),
    el('button', { className: 'go', onclick: open('flow') }, icon('paper'), el('span', {}, t('Books'), el('small', {}, t('Paper, colours, font, size and margins')))),
    el('button', { className: 'go', onclick: open('pages') }, icon('page'), el('span', {}, t('PDFs and comics'), el('small', {}, t('Brightness, and pages side by side')))),
    el('h2', {}, t('Controls')),
    language(renew),
    volumeKeys(),
    editSwitch(),
    rest), { kind: 'sheet tall' });
}

/** In another language the page comes again. No book is open then, and the settings are kept first. */
function language(renew) {
  const pick = el('select', { id: 'language', 'aria-label': t('Language'), onchange: async () => {
    const was = settings.lang;
    settings.lang = pick.value;
    try { await saveSettings(); renew(); } catch (e) { settings.lang = pick.value = was; say(e.message); }
  } }, el('option', { value: 'auto' }, t('Same as the phone')), Object.entries(LANGS).map(([v, name]) => el('option', { value: v, lang: v }, name)));
  pick.value = settings.lang;
  return el('label', { className: 'set' }, el('span', {}, t('Language')), pick);
}

const volumeKeys = () => choice(t('Volume keys'), 'volume', [[false, t('Volume||loudness')], [true, t('Turn pages')]], undefined, (v) => { prefs.set('volume', v); tell('volume', { on: v }); });
const editSwitch = () => el('div', {}, choice(t('Editing'), 'editing', [[false, t('Off')], [true, t('On')]], undefined, (v) => prefs.set('editing', v)),
  el('p', { className: 'hint' }, t('For changing the text of books, and the pages of comics and PDFs. Highlights, notes and drawing always work.')));

function keep() {
  clearTimeout(settingsTimer);
  settingsTimer = setTimeout(() => saveSettings().catch(() => {}), 400); // or with the next change
}

export async function saveSettings() {
  clearTimeout(settingsTimer);
  const now = JSON.stringify(settings);
  await api('set-settings', { settings: JSON.parse(now), base: JSON.parse(kept) });
  kept = now;
}

function choice(label, name, options, get = () => settings[name], put = (v) => set(name, v)) {
  const row = el('div', { className: 'choice', role: 'radiogroup', 'aria-label': label }, options.map(([v, text]) =>
    el('button', { role: 'radio', 'aria-checked': String(get() === v), onclick: (e) => {
      for (const b of row.children) b.setAttribute('aria-checked', String(b === e.currentTarget));
      put(v);
    } }, text)));
  return el('div', { className: 'set' }, el('span', {}, label), row);
}

function slider(label, name, show) {
  const [min, max, step] = RANGES[name];
  const now = el('output', {}, show(settings[name]));
  const input = el('input', { type: 'range', min, max, step, 'aria-label': label });
  input.value = settings[name];
  const fill = () => input.style.setProperty('--done', ((input.value - min) / (max - min)) * 100 + '%');
  fill();
  input.addEventListener('input', () => { set(name, +input.value); now.textContent = show(settings[name]); fill(); });
  return el('label', { className: 'set' }, el('span', {}, label), input, now);
}

/** A colour for each kind of text. */
function inkRows() {
  const dark = PAPERS[settings.paper].dark;
  const row = (kind) => {
    const any = el('input', { type: 'color', title: t('Any colour'), 'aria-label': t('{what}: any colour', { what: KINDS[kind] }), oninput: () => put(any.value) });
    const put = (v) => { set('colors', { ...settings.colors, [kind]: v }); show(); };
    const dot = (v, name) => el('button', { 'data-v': v, title: name, 'aria-label': t('{what}: {colour}', { what: KINDS[kind], colour: name }), style: `--c: ${inkOf(v, dark) ?? 'none'}`, onclick: () => put(v) });
    const dots = el('div', { className: 'inks' }, dot('off', t('No colour')), Object.keys(INKS).map((v) => dot(v, INK_NAMES[v])), any);
    const show = () => {
      const now = settings.colors[kind], own = !INKS[now] && !!inkOf(now, dark);
      for (const d of dots.querySelectorAll('button')) d.setAttribute('aria-pressed', String(d.dataset.v === now || (d.dataset.v === 'off' && !inkOf(now, dark))));
      any.classList.toggle('on', own);
      any.value = inkOf(now, dark) ?? '#a78bfa';
    };
    show();
    return el('div', { className: 'set' }, el('span', {}, KINDS[kind]), dots);
  };
  const rows = el('div', { className: 'kinds', hidden: !settings.colored }, Object.keys(KINDS).filter((k) => k !== 'speech' || canSpeak).map(row));
  return [choice(t('Coloured text'), 'colored', [[true, t('On')], [false, t('Off')]], undefined, (v) => { set('colored', v); rows.hidden = !v; }), rows];
}

function showSettings(kind = book.kind, again = showSettings) {
  if (document.querySelector('.reading')) return closePopup();
  const r = book ? ui.aa.getBoundingClientRect() : { right: 0, bottom: 0 };
  const papers = el('div', { className: 'papers' }, Object.entries(PAPERS).map(([id, p]) =>
    el('button', { 'aria-pressed': String(settings.paper === id), style: `background: ${p.bg}; color: ${p.ink}`, onclick: (e) => {
      for (const b of papers.children) b.setAttribute('aria-pressed', String(b === e.currentTarget));
      set('paper', id);
      inks.replaceChildren(...inkRows());
    } }, p.name)));
  const font = el('select', { 'aria-label': t('Font'), onchange: () => set('font', font.value) }, Object.entries(FONTS).map(([id, [name]]) => el('option', { value: id }, name)));
  font.value = settings.font;
  const columns = choice(t('Side by side'), 'columns', [['auto', t('Auto')], ['1', t('One||page')], ['2', t('Two||pages')]]);
  const inks = el('div', { className: 'kinds' }, kind === 'flow' && inkRows());
  const size = slider(t('Size'), 'size', (v) => v);
  const length = slider(t('Line length'), 'width', (v) => v);
  const margins = slider(t('Margins'), 'margin', (v) => v);
  length.hidden = margins.hidden = settings.fill;
  const rows = kind === 'flow' ? [
    !book && sample(),
    papers,
    droid && size, // at hand on a small screen
    inks,
    el('label', { className: 'set' }, el('span', {}, t('Font')), font),
    !droid && size,
    slider(t('Line height'), 'line', decimal),
    choice(t('Width'), 'fill', [[false, t('Comfortable')], [true, t('Fill the window')]], undefined, (v) => { set('fill', v); length.hidden = margins.hidden = v; }),
    length,
    margins,
    choice(t('Alignment'), 'align', [['book', t('Book||as it is in the book')], ['justify', t('Justified')], ['left', t('Left||alignment')]]),
    choice(t('Move by'), 'mode', [['pages', t('Pages||move by')], ['scroll', t('Scrolling||move by')]]),
    columns,
    choice(t('Lines||direction of the text'), 'direction', [['auto', t('Book||as it is in the book')], ['horizontal', t('Horizontal')], ['vertical', t('Vertical')]]),
    choice(t('Furigana'), 'furigana', [[true, t('Show')], [false, t('Hide')]]),
  ] : [
    columns,
    !(droid && kind === 'pdf') && choice(t('Fit'), 'fit', [['page', t('Page||fit')], ['width', t('Width||fit')], ...(droid || kind === 'pdf' ? [] : [['height', t('Height||fit')], ['cover', t('Fill||fit')]])], undefined, fit),
    choice(t('Pages'), 'light', [['normal', t('Normal||brightness')], ['dim', t('Dim||brightness')], ['invert', t('Invert||brightness')]]),
    book && kind !== 'pdf' && choice(t('Pages turn'), '', [[false, t('Left to right')], [true, t('Right to left')]], () => view.leftward, turnsLeft),
  ];
  if (droid && book) rows.push(volumeKeys());
  rows.push(el('button', { className: 'usual', onclick: () => usual(kind, () => showSettings(kind, again)) }, t('Reset to defaults')));
  if (!book) rows.unshift(el('button', { className: 'go', onclick: () => { closePopup(); again(); } }, icon('back'), el('span', {}, kind === 'flow' ? t('Books') : t('PDFs and comics'))));
  popup(r.right - 340, r.bottom + 8, el('div', { className: 'reading' }, rows), { kind: 'sheet', up: book ? null : again });
}
