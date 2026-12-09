// The open book: its bars, contents, search, marks and reading settings.

import { menu, api, closePopup, droid, el, hush, icon, iconButton, percent, popup, say, tell } from './lib.js';
import { canSpeak, chapterDoc, COLORS, Flow, FONTS, INKS, inkOf, KINDS, Pages, PAPERS, plain, textOf } from './view.js';

const DEFAULTS = { font: 'book', size: 19, line: 1.6, width: 640, margin: 64, align: 'book', paper: 'dark', mode: 'pages', fill: false, columns: 'auto', direction: 'auto', furigana: true, fit: 'page', light: 'normal', sort: 'opened', side: true,
  colored: true, colors: { head: 'violet', bold: 'amber', italic: 'teal', under: 'pink', link: 'blue', speech: 'off' } };
if (droid) Object.assign(DEFAULTS, { size: 18, margin: 24, volume: false, side: false });
const RANGES = { size: [12, 40, 1], line: [1.1, 2.4, 0.1], width: [420, 1000, 20], margin: [0, 200, 8] };

/** What the reading settings change, for going back to the usual ones. */
const LOOK = { flow: ['paper', 'colored', 'colors', 'font', 'size', 'line', 'width', 'margin', 'fill', 'align', 'mode', 'columns', 'direction', 'furigana'], pages: ['columns', 'fit', 'light'] };
const ZOOMS = [0.5, 0.75, 1, 1.25, 1.5, 2, 2.5, 3, 4, 5];
const FITS = [['page', 'Whole page', 'page'], ['width', 'Full width', 'wide'], ...(droid ? [] : [['height', 'Full height', 'high'], ['cover', 'Fill the screen', 'cover']])];

const box = document.getElementById('reader');
let settings = { ...DEFAULTS };
let book = null, view = null, marks = null, found = null, trail = [], leave = () => {};
let ui = {};
let opening = 0;
/** Pages of pictures can be shown larger. Not kept: the next book fits again. */
let zoom = 1;

export async function loadSettings() {
  const s = (await api('settings').catch(() => null)) ?? {};
  for (const k of Object.keys(DEFAULTS)) if (typeof s[k] === typeof DEFAULTS[k]) settings[k] = s[k];
  settings.colors = { ...DEFAULTS.colors, ...settings.colors };
  if (!PAPERS[settings.paper]) settings.paper = DEFAULTS.paper;
  for (const [k, [a, b]] of Object.entries(RANGES)) settings[k] = Math.max(a, Math.min(b, settings[k]));
}

/** Settings of the shelf, kept with those of the reader. */
export const prefs = { get: (k) => settings[k], set: (k, v) => { settings[k] = v; keep(); } };

export const isOpen = () => !!book;

export async function open(id, onleave) {
  const turn = ++opening;
  const b = await api('open', { id });
  if (turn !== opening) return;
  if (book) shut();
  leave = onleave;
  book = b;
  book.saved = b.marks;
  book.places = new Map(b.spine.map((c, i) => [c.href, i]));
  const m = b.marks && typeof b.marks === 'object' ? b.marks : {};
  marks = { bookmarks: [], highlights: [], rtl: null, ...m };
  found = null;
  trail = [];
  zoom = 1;
  build();
  tell('title', { title: book.entry.title });
  const hooks = { key, moved, edge, link, selected, marked, tap, wheel, context, press: closePopup };
  view = new (book.kind === 'flow' ? Flow : Pages)(ui.host, book, viewSettings(), hooks);
  view.mark(marks.highlights, null);
  box.focus();
  // A finished book starts over.
  const { chapter, offset, progress, finished } = book.entry;
  await view.go(finished && progress >= 0.999 ? { chapter: 0, offset: 0, quiet: true } : { chapter, offset, quiet: true });
}

function shut() {
  closePopup();
  hush(); // an Undo belongs to this book
  savePlace.now();
  view?.destroy();
  view = book = null;
  box.replaceChildren();
}

export async function close() {
  if (!book) return;
  opening++;
  if (droid || box.classList.contains('full')) tell('full', { on: false });
  shut();
  tell('title', { title: '' });
  await savePlace.done;
  api('close');
  leave();
}

/** Esc: the innermost thing that is open. */
export function back() {
  if (closePopup()) return;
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
    mark: iconButton('mark', 'Bookmark this page  Ctrl+D', toggleBookmark),
    hot: el('div', { className: 'hot', role: 'toolbar', 'aria-label': 'Quick settings' }),
    aa: iconButton('Aa', 'Reading settings  Ctrl+T', showSettings),
    where: el('span', { className: 'where' }),
    part: el('span', { className: 'part' }),
    slider: el('input', { type: 'range', min: 0, max: 1000, value: 0, 'aria-label': 'Place in the book', onchange: (e) => jump(() => view.goProgress(e.target.value / 1000)) }),
    returnTo: el('button', { className: 'return', hidden: true, onclick: goBack }, icon('back'), 'Back to where you were'),
  };
  ui.slider.addEventListener('input', () => { ui.part.textContent = percent(ui.slider.value / 1000); });
  box.replaceChildren(
    el('header', {},
      iconButton('back', 'All books  Ctrl+W', close),
      iconButton('list', 'Contents, bookmarks and notes  Ctrl+B', () => showPanel('contents')),
      flow && iconButton('search', 'Find in this book  Ctrl+F', () => showPanel('search')),
      ui.title,
      ui.hot,
      ui.mark,
      ui.aa,
      !droid && iconButton('full', 'Full screen  F11', toggleFull)),
    el('div', { className: 'middle' }, ui.panel, ui.host),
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

function colours() {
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
  const p = view.progress, here = book.kind === 'flow' || !ui.panel.hidden ? current() : null;
  ui.slider.value = Math.round(p * 1000);
  ui.slider.style.setProperty('--done', p * 100 + '%');
  ui.part.textContent = percent(p);
  if (book.kind === 'flow') {
    const left = view.pages - 1 - view.page, name = here?.title ?? '';
    const more = settings.mode !== 'pages' || view.pages < 2 ? '' : left ? `${left} ${left === 1 ? 'page' : 'pages'} left` : 'last page';
    ui.where.textContent = [name, more].filter(Boolean).join(' · ');
  } else {
    const n = view.shown.map((i) => i + 1).join('–');
    ui.where.textContent = `Page ${n} of ${view.pages}`;
  }
  ui.mark.classList.toggle('on', !!bookmarkHere());
  for (const f of ui.fresh) f();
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
  if (chapter < 0) return say("That part of the book isn't there.");
  jump(() => view.go({ chapter, id }));
};

function link(url) {
  const inside = `/book/${book.entry.id}/`;
  if (url.origin === location.origin && url.pathname.startsWith(inside)) {
    const part = (s) => { try { return decodeURIComponent(s); } catch { return s; } };
    return goHref(part(url.pathname.slice(inside.length)) + (url.hash ? '#' + part(url.hash.slice(1)) : ''));
  }
  if (!/^https?:$/.test(url.protocol) || url.origin === location.origin) return say("Shorui doesn't open this kind of link.");
  const go = () => { closePopup(); api('link', { url: url.href }).catch((e) => say(e.message)); };
  const ask = el('div', { className: 'ask' }, el('p', {}, 'Open this link in your browser?'), el('p', { className: 'url' }, url.href),
    el('div', { className: 'row' }, el('button', { onclick: closePopup }, 'Cancel'), el('button', { className: 'main', onclick: go }, 'Open')));
  popup(innerWidth / 2, innerHeight / 2, ask, { above: true });
  // Not "Open": the next Space may have been meant to turn the page.
  ask.querySelector('button').focus();
}

function edge(d) {
  if (view.aside) return trail.length ? goBack() : view.go({ chapter: book.entry.chapter, offset: book.entry.offset });
  if (d > 0) savePlace(true);
  if (d > 0) say('The end.', { name: 'All books', do: close });
}

function tap(x) {
  const r = ui.host.getBoundingClientRect(), part = (x - r.left) / r.width;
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
  const step = (d, by = innerHeight * 0.8) => () => { if (!view.along?.(d, by)) view.turn(d); };
  const left = () => view.turn(view.leftward ? 1 : -1), right = () => view.turn(view.leftward ? -1 : 1);
  const f = {
    ArrowLeft: left, ArrowRight: right,
    ArrowDown: scroll ? by(80) : step(1, 120), ArrowUp: scroll ? by(-80) : step(-1, 120),
    PageDown: step(1), PageUp: step(-1), ' ': step(1),
    Home: () => jump(() => view.go({ chapter: 0, offset: 0 })), End: () => jump(() => view.goProgress(1)),
    Escape: back, F11: toggleFull, Backspace: goBack,
    'Ctrl+w': close, 'Ctrl+d': toggleBookmark, 'Ctrl+b': () => showPanel('contents'), 'Ctrl+t': () => showSettings(),
    'Ctrl+f': () => book.kind === 'flow' && showPanel('search'), 'Ctrl+c': copySelection,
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

/** The same text for the same thing, whatever order its fields are in. */
const canon = (v) => JSON.stringify(v, (k, x) => (x && typeof x === 'object' && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1))) : x));

let saving = Promise.resolve();
/** One save after the other. What another window added meanwhile comes back with the answer. */
function saveMarks() {
  showMarks();
  const b = book, mine = JSON.parse(JSON.stringify(marks));
  saving = saving.then(async () => {
    try { b.saved = await api('marks', { id: b.entry.id, base: b.saved, marks: mine }); } catch (e) { return say(`That couldn't be saved: ${e.message}`); }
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
  else marks.bookmarks.push({ chapter: view.chapter, offset: view.offset, progress: view.progress, text: view.snippet(view.offset), in: current()?.title ?? '', at: Date.now() });
  saveMarks();
}

const copySelection = () => { const s = view.selection(); if (s) copy(s.text); };
const copy = (text) => (droid ? tell('copy', { text }) : navigator.clipboard.writeText(text).then(() => say('Copied.'), () => say("It couldn't be copied.")));

const swatches = (on, pick) => Object.entries(COLORS).map(([name, c]) =>
  el('button', { className: 'swatch' + (on === name ? ' on' : ''), title: `Highlight in ${name}`, 'aria-label': `Highlight in ${name}`, style: `--c: rgb(${c})`, onclick: () => pick(name) }));

/** Highlights what is selected. */
function highlight(sel, color) {
  const { at, ...place } = sel;
  const h = { ...place, color, note: '', in: current()?.title ?? '', at: Date.now() };
  // One that covers others takes their place.
  marks.highlights = marks.highlights.filter((m) => m.chapter !== h.chapter || m.start < h.start || m.end > h.end);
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
    iconButton('note', 'Add a note', () => marked(add(localColor), sel.at)),
    iconButton('copy', 'Copy  Ctrl+C', () => { copy(sel.text); closePopup(); view.unselect(); })), { above: true });
}
let localColor = 'yellow';

/** A highlight was clicked. */
function marked(h, at) {
  const text = el('textarea', { placeholder: 'Write a note', value: h.note, rows: 3 });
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
    iconButton('copy', 'Copy', () => { copy(h.text); closePopup(); }),
    iconButton('trash', 'Remove highlight', () => { drop(h); closePopup(); }),
    iconButton('check', 'Done', closePopup))), { above: true, kind: 'high', onclose: keep });
  if (!droid || !h.note) text.focus();
}

function drop(h) {
  const b = book, list = marks.highlights.includes(h) ? 'highlights' : 'bookmarks', before = marks[list];
  marks[list] = before.filter((m) => m !== h);
  saveMarks();
  say(list === 'highlights' ? 'Highlight removed.' : 'Bookmark removed.', { name: 'Undo', do: () => { if (book === b) { marks[list] = [...marks[list], h]; saveMarks(); } } });
}

const inOrder = (l) => [...l].sort((a, b) => a.chapter - b.chapter || (a.start ?? a.offset) - (b.start ?? b.offset));

function exportNotes() {
  const { title, author } = book.entry;
  let out = `# ${title}\n${author ? `\n${author}\n` : ''}`, part = null;
  for (const h of inOrder(marks.highlights)) {
    if (h.in !== part) { part = h.in; if (part) out += `\n## ${part}\n`; }
    out += `\n> ${h.text}\n${h.note ? `\n${h.note}\n` : ''}`;
  }
  tell('notes', { name: `${title} notes`, text: out });
}

// ---- contents, bookmarks, notes, search -------------------------------------------------------------

const TABS = { contents: 'Contents', bookmarks: 'Bookmarks', notes: 'Notes', search: 'Find' };

function showPanel(tab, refresh) {
  const { panel } = ui;
  if (!tab || (!refresh && !panel.hidden && panel.dataset.tab === tab)) {
    hidePanel();
    if (found) { found = null; view.mark(marks.highlights, null); }
    return;
  }
  if (refresh && tab === 'search') return;
  panel.hidden = false;
  panel.dataset.tab = tab;
  const tabs = Object.entries(TABS).filter(([t]) => book.kind === 'flow' || t === 'contents' || t === 'bookmarks');
  const body = { contents: contentsList, bookmarks: bookmarkList, notes: noteList, search: searchBox }[tab]();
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
    if (book.kind !== 'flow') return empty('This book has no contents. The slider below goes to any page.');
    return el('div', { className: 'list' }, book.spine.map((_, i) => el('button', { onclick: () => jump(() => view.go({ chapter: i, offset: 0 })) }, `Part ${i + 1}`)));
  }
  const now = current();
  return el('div', { className: 'list' }, book.toc.map((t, i) =>
    el('button', { className: t === now ? 'on' : '', 'data-toc': i, style: `padding-left: ${12 + Math.min(t.depth, 6) * 16}px`, onclick: () => goHref(t.href) }, t.title)));
}

const entry = (m, go, ...inside) => el('div', { className: 'entry' }, el('button', { className: 'go', onclick: go }, inside), iconButton('close', 'Remove', () => drop(m)));

function bookmarkList() {
  if (!marks.bookmarks.length) return empty(droid ? 'The ribbon above keeps the page you are on.' : 'Ctrl+D or the ribbon above keeps the page you are on.');
  return el('div', { className: 'list' }, inOrder(marks.bookmarks).map((b) =>
    entry(b, () => jump(() => view.go({ chapter: b.chapter, offset: b.offset })), el('span', {}, b.text || 'Picture'), el('small', {}, [b.in, percent(b.progress ?? 0)].filter(Boolean).join(' · ')))));
}

function noteList() {
  if (!marks.highlights.length) return empty(droid ? 'Hold a word to highlight it or write a note.' : 'Select some text to highlight it or write a note.');
  return el('div', { className: 'list' },
    el('button', { className: 'plain', onclick: exportNotes }, icon('export'), 'Save as a text file'),
    inOrder(marks.highlights).map((h) =>
      entry(h, () => jump(() => view.go({ chapter: h.chapter, offset: h.start })),
        el('span', { className: 'quote', style: `--c: rgb(${COLORS[h.color] ?? COLORS.yellow})` }, h.text), h.note && el('span', { className: 'note' }, h.note), h.in && el('small', {}, h.in))));
}

let searching = 0;
function searchBox() {
  const list = el('div', { className: 'list' }), status = el('p', { className: 'none' });
  let timer;
  const input = el('input', { type: 'search', placeholder: 'Find in this book', spellcheck: false, oninput: () => { clearTimeout(timer); timer = setTimeout(run, 250); } });
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { clearTimeout(timer); (list.querySelector('button') ?? { click: run }).click(); } });
  async function run() {
    const me = ++searching, b = book, want = input.value.trim().toLowerCase();
    list.replaceChildren();
    status.textContent = want ? 'Looking' : '';
    let n = 0;
    for (let c = 0; want && c < b.spine.length && n < 500; c++) {
      const p = await chapterDoc(b, c).then((d) => plain(textOf(d)), () => null);
      if (me !== searching || book !== b) return;
      const low = p?.s.toLowerCase() ?? '';
      for (let i = low.indexOf(want); i >= 0 && n < 500; i = low.indexOf(want, i + want.length), n++) {
        const hit = { chapter: c, start: p.place(i), end: p.place(i + want.length - 1) + 1 };
        // From a whole word on, in languages with spaces.
        const before = p.line(i - 40, i), cut = i > 40 ? before.indexOf(' ') : -1;
        const end = i + want.length + 60, after = p.line(i + want.length, end);
        list.append(el('button', { onclick: (e) => {
          list.querySelector('.on')?.classList.remove('on');
          e.currentTarget.classList.add('on');
          jump(async () => { found = hit; await view.go({ chapter: c, offset: hit.start }); view.mark(marks.highlights, found); });
        } }, cut >= 0 && cut < 30 ? before.slice(cut + 1) : before.slice(i > 40 ? -20 : 0), el('mark', {}, p.s.slice(i, i + want.length)), end < p.s.length ? after.replace(/\s\S{0,15}$/, '') + '…' : after));
      }
    }
    if (me === searching) status.textContent = !want ? '' : n >= 500 ? 'The first 500 places' : n === 0 ? 'Not in this book.' : n === 1 ? '1 place' : `${n} places`;
  }
  return el('div', { className: 'find' }, input, status, list);
}

// ---- reading settings -------------------------------------------------------------------------------

/** Larger letters, or pages. 0: as usual. */
function larger(d) {
  if (book.kind === 'flow') return set('size', d ? settings.size + d : DEFAULTS.size);
  if (droid) return; // two fingers do that
  zoom = d ? (d > 0 ? ZOOMS.find((z) => z > zoom) : ZOOMS.findLast((z) => z < zoom)) ?? zoom : 1;
  view.apply(viewSettings());
}

const fit = (how) => { zoom = 1; set('fit', how); };
const isTwo = () => (book.kind === 'flow' ? settings.mode === 'pages' && view.columns === 2 : view.shown.length === 2);
function two() {
  const on = !isTwo();
  if (book.kind === 'flow' && settings.mode !== 'pages') settings.mode = 'pages';
  set('columns', on ? '2' : '1');
}

/** The papers as small dots. */
const paperDots = () => el('div', { className: 'paper-dots' }, Object.entries(PAPERS).map(([id, p]) =>
  el('button', { title: p.name, 'aria-label': p.name, 'aria-pressed': String(settings.paper === id), style: `background: ${p.bg}; color: ${p.ink}`, onclick: () => { closePopup(); set('paper', id); } }, 'a')));
const lights = () => [['normal', 'As they are'], ['dim', 'Dimmed'], ['invert', 'Inverted, for white pages at night']].map(([v, name]) => ({ name, on: settings.light === v, do: () => set('light', v) }));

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
  const now = el('button', { className: 'now-size', title: flow ? 'Text size. Click for the default  Ctrl+0' : 'Click to fit again  Ctrl+0', onclick: () => larger(0) });
  ui.fresh.push(() => { now.textContent = flow ? settings.size : Math.round(zoom * 100) + '%'; });
  const size = flow || !droid ? [quick('minus', flow ? 'Smaller text  Ctrl+-' : 'Zoom out  Ctrl+-', () => larger(-1)), now, quick('plus', flow ? 'Larger text  Ctrl++' : 'Zoom in  Ctrl++', () => larger(1)), gap()] : [];
  const pair = quick('two', 'Two pages side by side', two, isTwo);
  ui.fresh.push(() => { pair.hidden = flow && view.vertical; });
  return [...size, ...(flow ? [
    quick('wide', 'Fill the window', () => set('fill', !settings.fill), () => settings.fill),
    pair,
    quick('scroll', 'Scroll instead of turning pages', () => set('mode', settings.mode === 'pages' ? 'scroll' : 'pages'), () => settings.mode !== 'pages'),
    gap(),
    quick('paper', 'Paper', (e) => popup(...below(e), paperDots())),
  ] : [
    ...FITS.map(([v, name, pic]) => quick(pic, name, () => fit(v), () => settings.fit === v)),
    pair,
    gap(),
    quick('paper', 'Brightness', (e) => menu(...below(e), lights())),
  ])];
}

/** The right-click menu. */
function context(x, y) {
  const flow = book.kind === 'flow', sel = view.selection();
  const go = (name, f, key) => ({ name, do: f, key });
  menu(x, y, [
    ...(sel ? [go('Copy', () => { copy(sel.text); view.unselect(); }, 'Ctrl+C'), go('Highlight', () => highlight(sel, localColor)), go('Add a note', () => marked(highlight(sel, localColor), { x, y })), '-'] : []),
    { name: 'Bookmark', on: !!bookmarkHere(), do: toggleBookmark, key: 'Ctrl+D' },
    go('Contents', () => showPanel('contents'), 'Ctrl+B'),
    flow && go('Find', () => showPanel('search'), 'Ctrl+F'),
    trail.length > 0 && go('Back to where you were', goBack, 'Backspace'),
    '-',
    go(flow ? 'Larger text' : 'Zoom in', () => larger(1), 'Ctrl++'),
    go(flow ? 'Smaller text' : 'Zoom out', () => larger(-1), 'Ctrl+-'),
    ...(flow ? [{ name: 'Fill the window', on: settings.fill, do: () => set('fill', !settings.fill) }] : FITS.map(([v, name]) => ({ name, on: settings.fit === v, do: () => fit(v) }))),
    !(flow && view.vertical) && { name: 'Two pages side by side', on: isTwo(), do: two },
    ...(flow ? [
      { name: 'Scroll instead of pages', on: settings.mode !== 'pages', do: () => set('mode', settings.mode === 'pages' ? 'scroll' : 'pages') },
      { name: 'Coloured text', on: settings.colored, do: () => set('colored', !settings.colored) },
      paperDots(),
    ] : [
      { name: 'Right to left', on: view.leftward, do: () => turnsLeft(!view.leftward) },
      '-',
      ...lights(),
    ]),
    '-',
    { name: 'Full screen', on: box.classList.contains('full'), do: toggleFull, key: 'F11' },
    go('All reading settings', () => showSettings(), 'Ctrl+T'),
    go('All books', close, 'Ctrl+W'),
  ]);
}

const turnsLeft = (on) => { marks.rtl = on; view.apply(viewSettings()); saveMarks(); };

/** Back to how the reading settings were at first. */
function usual() {
  const b = book, flow = b.kind === 'flow', keys = LOOK[flow ? 'flow' : 'pages'], rtl = marks.rtl;
  const before = Object.fromEntries(keys.map((k) => [k, settings[k]]));
  const put = (from, way) => {
    for (const k of keys) settings[k] = from[k];
    settings.colors = { ...settings.colors };
    zoom = 1;
    if (!flow && marks.rtl !== way) { marks.rtl = way; saveMarks(); }
    colours();
    view.apply(viewSettings(), true);
    keep();
  };
  put(DEFAULTS, null);
  closePopup();
  showSettings();
  say('The reading settings are back to their defaults.', { name: 'Undo', do: () => { if (book === b) put(before, rtl); } });
}

let settingsTimer;
function set(name, value) {
  if (RANGES[name]) {
    const [a, b, step] = RANGES[name];
    value = Math.max(a, Math.min(b, +(Math.round(value / step) * step).toFixed(2)));
  }
  settings[name] = value;
  colours();
  view.apply(viewSettings(), name === 'align' || name === 'direction');
  keep();
}

function keep() {
  clearTimeout(settingsTimer);
  settingsTimer = setTimeout(() => api('set-settings', { settings }).catch(() => {}), 400);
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
    const any = el('input', { type: 'color', title: 'Any colour', 'aria-label': `${KINDS[kind]}: any colour`, oninput: () => put(any.value) });
    const put = (v) => { set('colors', { ...settings.colors, [kind]: v }); show(); };
    const dot = (v, name) => el('button', { 'data-v': v, title: name, 'aria-label': `${KINDS[kind]}: ${name}`, style: `--c: ${inkOf(v, dark) ?? 'none'}`, onclick: () => put(v) });
    const dots = el('div', { className: 'inks' }, dot('off', 'No colour'), Object.keys(INKS).map((v) => dot(v, v)), any);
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
  return [choice('Coloured text', 'colored', [[true, 'On'], [false, 'Off']], undefined, (v) => { set('colored', v); rows.hidden = !v; }), rows];
}

function showSettings() {
  if (document.querySelector('.reading')) return closePopup();
  const r = ui.aa.getBoundingClientRect();
  const papers = el('div', { className: 'papers' }, Object.entries(PAPERS).map(([id, p]) =>
    el('button', { 'aria-pressed': String(settings.paper === id), style: `background: ${p.bg}; color: ${p.ink}`, onclick: (e) => {
      for (const b of papers.children) b.setAttribute('aria-pressed', String(b === e.currentTarget));
      set('paper', id);
      inks.replaceChildren(...inkRows());
    } }, p.name)));
  const font = el('select', { 'aria-label': 'Font', onchange: () => set('font', font.value) }, Object.entries(FONTS).map(([id, [name]]) => el('option', { value: id }, name)));
  font.value = settings.font;
  const columns = choice('Side by side', 'columns', [['auto', 'Auto'], ['1', 'One'], ['2', 'Two']]);
  const inks = el('div', { className: 'kinds' }, book.kind === 'flow' && inkRows());
  const size = slider('Size', 'size', (v) => v);
  const length = slider('Line length', 'width', (v) => v);
  const margins = slider('Margins', 'margin', (v) => v);
  length.hidden = margins.hidden = settings.fill;
  const rows = book.kind === 'flow' ? [
    papers,
    droid && size, // at hand on a small screen
    inks,
    el('label', { className: 'set' }, el('span', {}, 'Font'), font),
    !droid && size,
    slider('Line height', 'line', (v) => v.toFixed(1)),
    choice('Width', 'fill', [[false, 'Comfortable'], [true, 'Fill the window']], undefined, (v) => { set('fill', v); length.hidden = margins.hidden = v; }),
    length,
    margins,
    choice('Alignment', 'align', [['book', 'Book'], ['justify', 'Justified'], ['left', 'Left']]),
    choice('Move by', 'mode', [['pages', 'Pages'], ['scroll', 'Scrolling']]),
    columns,
    choice('Lines', 'direction', [['auto', 'Book'], ['horizontal', 'Horizontal'], ['vertical', 'Vertical']]),
    choice('Furigana', 'furigana', [[true, 'Show'], [false, 'Hide']]),
  ] : [
    columns,
    choice('Fit', 'fit', [['page', 'Page'], ['width', 'Width'], ...(droid ? [] : [['height', 'Height'], ['cover', 'Fill']])], undefined, fit),
    choice('Pages', 'light', [['normal', 'Normal'], ['dim', 'Dim'], ['invert', 'Invert']]),
    choice('Pages turn', '', [[false, 'Left to right'], [true, 'Right to left']], () => view.leftward, turnsLeft),
  ];
  if (droid) rows.push(choice('Volume keys', 'volume', [[false, 'Volume'], [true, 'Turn pages']], undefined, (v) => { prefs.set('volume', v); tell('volume', { on: v }); }));
  rows.push(el('button', { className: 'usual', onclick: usual }, 'Reset to defaults'));
  popup(r.right - 340, r.bottom + 8, el('div', { className: 'reading' }, rows), { kind: 'sheet' });
}
