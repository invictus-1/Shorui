// The shelf: all books, with covers and how far you got.

import { api, askName, closePopup, droid, el, icon, iconButton, menu, percent, popup, say, tell } from './lib.js';

const box = document.getElementById('shelf');
const FILTERS = { all: 'All', reading: 'Reading', unread: 'Not started', finished: 'Finished' };
const SORTS = { opened: 'Last read', added: 'Last added', title: 'Title', author: 'Author' };

let allSettings, withPdfs = [], books = [], folders = [], missing = new Set(), read = () => {}, prefs;
// `tag` or `dir`: only the books of one category or folder.
let show = { filter: 'all', find: '', tag: null, dir: null };
let busy = null;
let ui = null;
let typing = 0;
/** The books to show, how many of them are there already, and what was chosen for that. */
let list = [], cards = 0, chosen = '';
const SOME = 200;

const state = (b) => (b.finished ? 'finished' : b.progress > 0 ? 'reading' : 'unread');
const order = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

export function start(onread, settings, all) {
  read = onread;
  allSettings = all;
  prefs = settings;
  const input = el('input', { type: 'search', placeholder: 'Find a book', 'aria-label': 'Find a book', spellcheck: false, oninput: () => { show.find = input.value; clearTimeout(typing); typing = setTimeout(() => draw(true), 150); } });
  const sort = el('select', { 'aria-label': 'Sort by', onchange: () => { prefs.set('sort', sort.value); draw(); } }, Object.entries(SORTS).map(([v, t]) => el('option', { value: v }, t)));
  sort.value = prefs.get('sort') in SORTS ? prefs.get('sort') : 'opened';
  box.classList.toggle('sideless', !prefs.get('side'));
  ui = {
    input,
    filters: el('div', { className: 'choice', role: 'radiogroup', 'aria-label': 'Show' }, Object.entries(FILTERS).map(([v, t]) =>
      el('button', { role: 'radio', 'data-v': v, onclick: () => { show.filter = v; draw(); } }, t))),
    tools: el('div', { className: 'tools' }),
    recovery: el('aside', { className: 'shelf-recovery', role: 'status', hidden: true }),
    status: el('p', { className: 'status', role: 'status' }),
    body: el('div', { className: 'body' }),
    side: el('nav', { className: 'side', 'aria-label': 'Categories and folders' }),
  };
  ui.tools.append(iconButton('side', 'Categories and folders', toggleSide), input, ui.filters, sort, el('span', { className: 'gap' }),
    el('button', { onclick: (e) => { const r = e.currentTarget.getBoundingClientRect(); folderMenu(r); } }, icon('folder'), 'Folders'),
    el('button', { className: 'main', onclick: () => tell('files') }, icon('plus'), 'Add books'));
  ui.across = el('div', { className: 'across' }, ui.side, ui.body);
  box.replaceChildren(ui.tools, ui.recovery, ui.status, ui.across);
  ui.body.addEventListener('scroll', more);
  addEventListener('resize', more);
  if (droid) {
    ui.home = el('div', { className: 'shelf-home' });
    ui.brand = el('h1', {}, el('i', { className: 'volume', 'aria-hidden': 'true' }, el('i')), 'Shorui');
    ui.return = el('button', { onclick: () => page(true) }, icon('back'), 'Home');
    ui.head = el('div', { className: 'shelf-head' }, ui.brand, ui.return,
      iconButton('gear', 'Settings', () => allSettings(about())));
    box.insertBefore(ui.head, ui.tools);
    box.append(ui.home);
    page(true);
  }
}

function page(home) {
  ui.home.hidden = !home;
  ui.tools.hidden = ui.across.hidden = home;
  ui.brand.hidden = !home;
  ui.return.hidden = home;
  ui.head.classList.toggle('compact', !home);
  if (home) drawHome();
  else draw();
}

function drawHome() {
  ui.status.textContent = busy ?? '';
  const recent = books.filter(b => b.opened > 0).sort((a,b) => b.opened - a.opened).slice(0, 8);
  const cards = recent.map((b,i) => {
    const hint = missing.has(b.id) ? 'File not found' : b.finished ? 'Finished' :
      b.progress > 0 ? percent(b.progress) + ' read' : 'Just opened';
    const art = cover(b);
    if (!b.cover) {
      art.dataset.hue = String(parseInt(b.id.slice(-2), 16) % 4);
      art.setAttribute('aria-hidden','true');
    }
    return el('button', { className: 'last' + (i ? '' : ' lead'), title: facts(b), onclick: () => read(b.id) },
      art, el('div', { className: 'details' },
        el('small', {}, b.format.toUpperCase()),
        el('span', { className: 'name' }, b.title),
        b.author && el('small', {}, b.author),
        b.progress > 0 && !missing.has(b.id) && bar(b),
        el('small', {}, hint)), icon('next'));
  });
  const pickFiles = el('div', { className: 'bring' },
    el('button', { className: 'main', onclick: () => tell('files') }, icon('plus'), 'Add books'),
    el('button', { onclick: () => tell('folder') }, icon('folder'), 'Add a folder'));
  ui.home.replaceChildren(el('div', { className: 'collection' }, pickFiles,
    el('div', { className: 'recent-title' }, el('h2', {}, 'Recent'),
      el('button', { 'aria-label': 'Bookshelf', onclick: () => page(false) }, 'Bookshelf', books.length ? ' · ' + books.length : '', icon('next'))),
    cards.length ? el('div', { className: 'recent-list' }, cards) :
      el('div', { className: 'begin' }, icon('mark'),
        el('h2', {}, books.length ? 'Pick a book from your shelf' : 'Your first book'),
        el('p', {}, books.length ? 'When you open a book, it will appear here.' :
          'Add a book to keep a copy here, or add a folder to read its files where they are.'),
        !books.length && el('small', {}, 'EPUB, PDF, comics, documents and more'))));
}

/** On a narrow window the list is away until it's asked for. */
function toggleSide() {
  const on = !ui.side.offsetWidth;
  box.classList.toggle('sideless', !on);
  box.classList.toggle('sided', on);
  prefs.set('side', on);
}

// ---- categories and folders -----------------------------------------------------------------------

const low = (s) => s.toLowerCase();
const SLASH = droid ? '/' : '\\';
const bare = (dir) => (dir.endsWith(SLASH) ? dir.slice(0, -1) : dir);
/** A path to show. On Android it comes after the address (android/core/src/files.rs), and books
 * that were added one by one are copies. */
const shown = (path) => (!droid ? path : path.includes('#') ? path.slice(path.indexOf('#') + 1) : '/Added here/' + path.split('/').pop());
const dirOf = (b) => shown(b.path).slice(0, shown(b.path).lastIndexOf(SLASH));
const within = (dir, of) => low(dir) === low(of) || low(dir).startsWith(low(bare(of) + SLASH));
const inPlace = (b) => (show.tag === null || b.tags.includes(show.tag)) && (show.dir === null || within(dirOf(b), show.dir));
const tagList = () => [...new Set(books.flatMap((b) => b.tags))].sort(order.compare);

/** Android's back button: from a category or folder to all books. */
export function back() {
  if (droid && !ui.home.hidden) return false;
  if (box.classList.contains('sided')) toggleSide();
  else if (show.tag !== null || show.dir !== null) pick(null, null);
  else if (droid) page(true);
  else return false;
  return true;
}

function pick(tag, dir) {
  Object.assign(show, { tag, dir });
  if (droid && box.classList.contains('sided')) toggleSide();
  draw();
  ui.body.scrollTop = 0;
  ui.side.querySelector('.on')?.focus();
}

/** Watched folders, and the folders of books added one by one. */
function roots() {
  const out = [];
  for (const f of [...folders.map(shown), ...new Set(books.map(dirOf))].sort((a, b) => a.length - b.length)) if (!out.some((r) => within(f, r))) out.push(f);
  return out.filter((r) => books.some((b) => within(dirOf(b), r))).sort((a, b) => order.compare(leaf(a), leaf(b)));
}
const leaf = (dir) => bare(dir).split(SLASH).pop();

function drawSide() {
  const row = (name, count, on, go, options, depth = 0, tip = name) => el('button', {
    className: on ? 'on' : '', 'aria-current': on && 'true', title: tip, style: `padding-left: ${10 + Math.min(depth, 6) * 14}px`, onclick: go,
    oncontextmenu: (e) => { e.preventDefault(); if (options) { const r = e.currentTarget.getBoundingClientRect(); options(e.clientX || r.left, e.clientY || r.bottom); } },
  }, el('span', {}, name), el('small', {}, String(count)));
  const tops = roots(), only = tops.length === 1 && tops[0];
  const folder = (dir, inside, depth) => {
    const open = only === dir || (show.dir !== null && within(show.dir, dir));
    const start = bare(dir).length + 1;
    const kids = new Map();
    for (const b of open ? inside : []) {
      const d = dirOf(b) + SLASH;
      if (d.length <= start) continue;
      const kid = d.slice(0, d.indexOf(SLASH, start));
      if (!kids.has(low(kid))) kids.set(low(kid), [kid, []]);
      kids.get(low(kid))[1].push(b);
    }
    return [row(leaf(dir), inside.length, show.dir !== null && low(show.dir) === low(dir), () => pick(null, dir), (x, y) => menu(x, y, [
      { name: 'Put these books in a category', do: () => categories(inside, x, y) },
      !droid && { name: 'Convert these books', do: () => convert(inside) },
      !droid && { name: 'Copy these books to a Kindle', do: () => toKindle(inside) },
    ]), depth, dir), ...[...kids.values()].sort((a, b) => order.compare(a[0], b[0])).flatMap(([k, list]) => folder(k, list, depth + 1))];
  };
  const tags = tagList();
  ui.side.replaceChildren(
    row('All books', books.length, show.tag === null && show.dir === null, () => pick(null, null)),
    el('h2', {}, 'Categories'),
    ...tags.map((t) => row(t, books.filter((b) => b.tags.includes(t)).length, show.tag === t, () => pick(t, null), (x, y) => menu(x, y, [
      { name: 'Rename', do: () => askName(x, y, 'New name', t, (to) => retag(t, to)) },
      !droid && { name: 'Convert these books', do: () => convert(books.filter((b) => b.tags.includes(t))) },
      !droid && { name: 'Copy these books to a Kindle', do: () => toKindle(books.filter((b) => b.tags.includes(t))) },
      { name: 'Remove this category', danger: true, do: () => retag(t, '') },
    ]))),
    ...(tags.length ? [] : [el('p', {}, droid ? 'Hold a book to put it in a category.' : 'Right-click a book to put it in a category.')]),
    el('h2', {}, 'Folders'),
    ...tops.flatMap((r) => folder(r, books.filter((b) => within(dirOf(b), r)), 0)));
}

async function retag(from, to) {
  const had = books.filter((b) => b.tags.includes(from)).map((b) => b.id);
  await api('retag', { from, to });
  if (show.tag === from) show.tag = to || null;
  await refresh();
  if (!to) say('Category removed. The books are still on the shelf.', { name: 'Undo', do: async () => { await api('tag', { ids: had, tag: from, on: true }); refresh(); } });
}

/** Ticks for every category, and a field for a new one. */
function categories(list, x, y) {
  const ids = list.map((b) => b.id);
  const put = async (tag, on) => {
    try { await api('tag', { ids, tag, on }); } catch (e) { say(e.message); }
    await refresh();
  };
  const fresh = el('input', { type: 'text', placeholder: 'New category', 'aria-label': 'New category', maxLength: 60, spellcheck: false });
  popup(x, y, el('form', { className: 'naming tags', onsubmit: async (e) => {
    e.preventDefault();
    const tag = fresh.value.trim();
    closePopup();
    if (tag) await put(tag, true);
  } },
  el('div', { className: 'ticks' }, tagList().map((t) => {
    const n = list.filter((b) => b.tags.includes(t)).length;
    const tick = el('input', { type: 'checkbox', checked: n === list.length, indeterminate: n > 0 && n < list.length, onchange: () => put(t, tick.checked) });
    return el('label', {}, tick, el('span', {}, t));
  })), fresh, el('button', { className: 'main' }, 'OK')), { kind: 'high' });
  if (!droid) fresh.focus();
}

/** For what takes the file as it is on the PC: asks first if something was changed on the shelf. */
async function plainly(what, data) {
  try { if (!(await api(what, data))?.changed) return; } catch (e) { return say(e.message); }
  const go = () => { closePopup(); api(what, { ...data, anyway: true }).catch((e) => say(e.message)); };
  popup(innerWidth / 2, innerHeight / 2, el('div', { className: 'ask' },
    el('p', {}, "What you changed on the shelf isn't in the file itself. To take your changes along, open the book, save a copy, and use that copy."),
    el('div', { className: 'row' }, el('button', { onclick: closePopup }, 'Cancel'), el('button', { className: 'main', onclick: go }, 'Go on without them'))), { above: true });
}

/** Opens the converter with these books in it. */
const convert = (list) => plainly('convert', { ids: list.map((b) => b.id) });

/** Puts books on a Kindle that is plugged in. */
async function toKindle(list) {
  let done = 0, plain = false;
  const bad = [];
  for (const b of list) {
    busy = list.length > 1 ? `Copying to your Kindle: ${done + bad.length + 1} of ${list.length}` : `Copying ${b.title} to your Kindle`;
    ui.status.textContent = busy;
    try { plain = (await api('kindle', { id: b.id })).plain || plain; done++; } catch (e) {
      bad.push(e.message);
      if (/Kindle/.test(e.message) && !/too large/.test(e.message)) break; // it's gone, or full
    }
  }
  busy = null;
  ui.status.textContent = '';
  const good = done && `${done === 1 ? 'The book is' : `${done} books are`} on your Kindle. Eject it in Windows before you unplug it.`;
  const without = plain ? " What you changed on a comic's pages isn't in the copy." : '';
  say((bad.length ? `${done ? `${done} of ${list.length} copied. ` : ''}${bad[0]}` : good) + without);
}

function folderMenu(r) {
  menu(r.left, r.bottom + 6, [
    { name: 'Add a folder', do: () => tell('folder') },
    ...folders.map((f) => ({
      name: `PDFs from ${shown(f)}`,
      on: withPdfs.includes(f),
      do: async () => {
        await api('folder-pdfs', { folder: f, on: !withPdfs.includes(f) });
        await look();
      },
    })),
    folders.length > 0 && '-',
    ...folders.map((f) => ({
      name: `Stop watching ${shown(f)}`,
      do: async () => {
        await api('drop-folder', { folder: f });
        await refresh();
        say('New books in that folder are no longer added. Those on the shelf stay.');
      },
    })),
  ]);
}

function recovery(report) {
  ui.recovery.hidden = !report;
  if (!report) return ui.recovery.replaceChildren();
  const count = n => n === 1 ? '1 book' : n + ' books';
  const reason = {
    missing: 'The bookshelf file is missing.',
    unavailable: 'The bookshelf could not be read.',
    older: 'This bookshelf differs from the last save.',
    empty: 'This bookshelf is empty.',
    waiting: 'Some copies are waiting to return.',
    unchecked: 'The last bookshelf save could not be verified.',
  }[report.reason];
  const fallback = ['unavailable', 'missing'].includes(report.reason);
  const state = fallback ? (report.shown ? 'Showing the backup.' : 'Showing an empty shelf.') : '';
  const see = () => {
    const page = el('div', { className: 'reading compare' },
      el('strong', {}, 'Compare bookshelves'),
      el('p', {}, reason + ' ' + state),
      el('p', {}, 'Visible now — ' + count(report.shown)),
      el('p', {}, 'In the daily backup and missing here — ' + count(report.backup)),
      el('p', {}, 'In the last save and missing here — ' + count(report.later)),
      report.waiting > 0 && el('p', {}, 'Copies awaiting recovery — ' + report.waiting),
      el('p', { className: 'hint' }, 'These groups may overlap. The backup lists books and their locations. It cannot replace a missing file. Viewing these counts changes nothing.'),
      el('button', { onclick: closePopup }, 'Close'));
    popup(20, 64, page, { kind: 'sheet' });
  };
  ui.recovery.replaceChildren(el('span', {}, reason + ' ' + state), el('button', { onclick: see }, 'Compare'));
}

export async function refresh() {
  const s = await api('shelf');
  books = s.books;
  recovery(s.comparison);
  folders = s.folders;
  withPdfs = s.with_pdfs;
  draw();
}

/** Looks for new books in the folders, and for books whose file is gone. */
export async function look() {
  const r = await api('look').catch(() => null);
  if (!r) return;
  missing = new Set(r.missing);
  if (r.new) say(r.new === 1 ? 'One new book.' : `${r.new} new books.`);
  await refresh();
}

/** News from the threads that add books. */
export async function news(e) {
  busy = e.of > 0 ? `Adding books: ${e.done} of ${e.of}` : null;
  await refresh();
  if (e.empty) say('There are no books in that folder yet. New ones will be added when they come.');
  if (!e.bad?.length) return;
  say(e.bad.length === 1 ? e.bad[0] : `${e.bad.length} files couldn't be added. The first: ${e.bad[0]}`);
}

export const focus = () => (box.querySelector(droid && !ui.home.hidden ? '.last' : '.card') ?? box).focus();
export const find = () => { if (droid) page(false); ui.input.focus(); ui.input.select(); };

/** More cards when their end comes near. */
function more() {
  const grid = ui.body.querySelector('.grid');
  while (grid && cards < list.length && ui.body.scrollTop + 3 * ui.body.clientHeight > ui.body.scrollHeight) {
    grid.append(...list.slice(cards, cards + SOME).map(card));
    cards += SOME;
  }
}

/** `found`: only what is looked for has changed. */
function draw(found) {
  clearTimeout(typing);
  if (droid && !ui.home.hidden) return drawHome();
  ui.status.textContent = busy ?? '';
  ui.tools.classList.toggle('bare', !books.length);
  ui.side.hidden = !books.length;
  for (const b of ui.filters.children) b.setAttribute('aria-checked', String(b.dataset.v === show.filter));
  if (!books.length) {
    ui.body.replaceChildren(el('div', { className: 'empty' },
      el('h1', {}, droid ? 'Your books go here' : 'Drop books anywhere'),
      el('p', {}, 'EPUB, MOBI, AZW3, FB2, comics, PDF, Word, PowerPoint, Excel, web pages and text'),
      el('div', { className: 'row' }, el('button', { className: 'main', onclick: () => tell('files') }, 'Add books'), el('button', { onclick: () => tell('folder') }, 'Add a folder')),
      el('p', { className: 'small' }, `${droid ? 'Books you add are copied. Those in a folder stay where they are.' : 'Books stay where they are on your PC.'} Copy-protected ones only open in the shop's own app.`)));
    return;
  }
  // The last book of a category or folder may have gone.
  if (!books.some(inPlace)) Object.assign(show, { tag: null, dir: null });
  if (!found) drawSide();
  const words = show.find.toLowerCase().split(/\s+/).filter(Boolean);
  const plain = !words.length && show.filter === 'all' && show.tag === null && show.dir === null;
  list = books.filter((b) => {
    const text = `${b.title} ${b.author} ${b.series} ${b.tags.join(' ')}`.toLowerCase();
    return inPlace(b) && (show.filter === 'all' || state(b) === show.filter) && words.every((w) => text.includes(w));
  });
  const by = {
    opened: (a, b) => b.opened - a.opened || b.added - a.added || order.compare(a.title, b.title),
    added: (a, b) => b.added - a.added || order.compare(a.title, b.title),
    title: (a, b) => order.compare(a.title, b.title),
    author: (a, b) => order.compare(a.author || '￿', b.author || '￿') || order.compare(a.series, b.series) || a.number - b.number || order.compare(a.title, b.title),
  }[prefs.get('sort')] ?? ((a, b) => b.opened - a.opened);
  list.sort(by);
  // What is there stays there when the same is drawn again.
  const what = JSON.stringify([show, prefs.get('sort')]);
  if (what !== chosen) cards = 0;
  chosen = what;
  cards = Math.max(SOME, cards);
  const now = plain ? books.filter((b) => state(b) === 'reading').sort((a, b) => b.opened - a.opened).slice(0, 3) : [];
  ui.body.replaceChildren(...[
    now.length && el('h2', {}, 'Continue reading'),
    now.length && el('div', { className: 'now' }, now.map(big)),
    now.length && el('h2', {}, 'All books'),
    list.length ? el('div', { className: 'grid' }, list.slice(0, cards).map(card)) : el('p', { className: 'none' }, 'No books like that.'),
  ].filter(Boolean));
  more();
}

function cover(b) {
  if (b.cover) return el('img', { className: 'cover', src: `/cover/${b.id}`, alt: '', loading: 'lazy', draggable: false });
  return el('div', { className: 'cover made', 'data-hue': parseInt(b.id[0], 16) % 4 }, el('strong', {}, b.title), el('span', {}, b.author));
}

const bar = (b) => {
  const p = el('div', { className: 'bar-line' }, el('i', {}));
  p.firstChild.style.width = percent(b.progress);
  return p;
};

function meta(b) {
  if (missing.has(b.id)) return 'File not found';
  return { finished: 'Finished', reading: percent(b.progress), unread: b.format.toUpperCase() }[state(b)];
}

function facts(b) {
  const series = b.series ? `${b.series}${b.number ? ` ${b.number}` : ''}` : '';
  return [b.title, b.author, series, shown(b.path)].filter(Boolean).join('\n');
}

function options(b, x, y) {
  const done = async (on) => { await api('finished', { id: b.id, on }); refresh(); };
  menu(x, y, [
    { name: b.progress > 0 && !b.finished ? 'Continue reading' : 'Read', do: () => read(b.id) },
    b.finished ? { name: 'Mark as not finished', do: () => done(false) } : { name: 'Mark as finished', do: () => done(true) },
    { name: 'Categories', do: () => categories([b], x, y) },
    !droid && { name: 'Convert', do: () => convert([b]) },
    !droid && { name: 'Copy to a Kindle', do: () => toKindle([b]) },
    !droid && b.format === 'pdf' && { name: 'Open in a PDF tab', do: () => plainly('tab', { id: b.id }) },
    !droid && { name: 'Show in folder', do: () => api('show', { id: b.id }).catch((e) => say(e.message)) },
    { name: 'Remove from the shelf', danger: true, do: async () => {
      await api('remove', { id: b.id });
      await refresh();
      say(droid && !b.path.includes('#') ? 'Removed from the shelf.' : 'Removed from the shelf. The file itself is still there.', { name: 'Undo', do: async () => { await api('restore', { id: b.id }); refresh(); } });
    } },
  ]);
}

function card(b) {
  return el('div', { className: 'book' + (missing.has(b.id) ? ' missing' : '') },
    el('button', { className: 'card', title: facts(b), onclick: () => read(b.id), oncontextmenu: (e) => { e.preventDefault(); options(b, e.clientX, e.clientY); } },
      el('div', { className: 'slot' }, el('div', { className: 'stand' }, cover(b), state(b) === 'reading' && bar(b))),
      el('span', { className: 'name' }, b.title),
      el('small', {}, [b.author, meta(b)].filter(Boolean).join(' · '))),
    iconButton('more', 'Options', (e) => { const r = e.currentTarget.getBoundingClientRect(); options(b, r.left, r.bottom + 4); }));
}

function big(b) {
  return el('button', { className: 'big', title: facts(b), onclick: () => read(b.id), oncontextmenu: (e) => { e.preventDefault(); options(b, e.clientX, e.clientY); } },
    cover(b), el('div', {}, el('span', { className: 'name' }, b.title), el('small', {}, b.author), bar(b), el('small', {}, meta(b))));
}

// ---- Shorui for Android: its version and updates ----------------------------------------------------

let version = { text: '' };
/** News from android/app/.../Updater.kt. `found` is a version that can be installed. */
export function update(e) {
  Object.assign(version, e);
  const line = box.parentNode.querySelector('.about output');
  if (line) {
    line.textContent = version.text;
    line.parentNode.querySelector('.main').textContent = version.found ? 'Update' : 'Look now';
    line.parentNode.querySelector('strong').textContent = 'Shorui ' + (version.version ?? '');
  }
  if (e.offer) say(`Shorui ${e.found} is out.`, { name: 'Update', do: () => tell('install') });
}

function about() {
  const daily = el('input', { type: 'checkbox', checked: version.daily !== false, onchange: () => { version.daily = daily.checked; tell('daily', { on: daily.checked }); } });
  return el('div', { className: 'support' },
    el('h2', {}, 'Help'),
    el('button', { className: 'go', onclick: problems }, icon('list'), 'Problems'),
    el('h2', {}, 'About'),
    el('div', { className: 'about' }, el('strong', {}, `Shorui ${version.version ?? ''}`), el('output', {}, version.text),
    el('label', {}, daily, 'Look for updates once a day'),
    el('div', { className: 'row' },
      el('button', { onclick: () => tell('licences') }, 'Licences'),
      el('button', { className: 'main', onclick: () => tell(version.found ? 'install' : 'check') }, version.found ? 'Update' : 'Look now'))));
}

// ---- Shorui for Android: what went wrong lately ------------------------------------------------------
// On Windows this is in Settings (src/problem_page.rs). The list is the problem log's (problems/).

const STUCK = "That didn't work, so nothing has changed. Wait a moment and try again.";

/** "2026-12-12 16:40" in UTC, as the clock here says it. */
function local(when) {
  const t = when.match(/^(\d+)-(\d+)-(\d+) (\d+):(\d+)$/);
  if (!t) return when;
  const d = new Date(Date.UTC(t[1], t[2] - 1, t[3], t[4], t[5]));
  const two = (n) => ('0' + n).slice(-2);
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
}

async function problems() {
  const page = el('div', { className: 'reading problems' });
  let now = await api('problems').catch(() => null);
  const draw = (said = '') => page.replaceChildren(...[
    el('button', { className: 'go', onclick: () => allSettings(about()) }, icon('back'), el('span', {}, 'Problems')),
    el('p', { className: 'hint' }, "When something goes wrong, Shorui writes down what, when, and in which part of the app, so it's easier to fix. It never writes down names of files or folders, what is in them, or anything you typed. Most problems are written down only once in a few days, however often they happen. The list stays on this device, and entries older than 30 days are removed."),
    ...(now ? all(now) : [el('p', {}, "The list can't be shown right now. Close Shorui and open it again.")]),
    el('p', { className: said === STUCK ? 'did failed' : 'did', role: 'status' }, said),
  ]);
  const ask = async (wish, done) => {
    const r = await api('problems', { do: wish }).catch(() => null);
    if (r) now = r;
    draw(r && r.done ? done : STUCK);
    page.querySelector('.did').scrollIntoView(false);
  };
  const all = ({ on, list, report }) => {
    const keep = el('input', { type: 'checkbox', checked: on, onchange: () => ask(keep.checked ? 'on' : 'off', !keep.checked && list.length ? 'Deleted.' : '') });
    return [
      !list.length && el('p', {}, on ? 'Nothing has gone wrong lately.' : 'Recording is off.'),
      ...list.map((e) => el('div', { className: 'entry-box' }, el('strong', {}, e.place),
        el('small', {}, local(e.when) + (e.times > 1 ? ` · ${e.times} times` : '')),
        el('p', {}, e.what), el('p', { className: 'fix' }, e.fix),
        el('small', {}, [`code ${e.code}`, e.detail, e.spot, `Shorui ${e.version}`].filter(Boolean).join(' · ')))),
      ...(list.length ? [
        el('strong', {}, 'Report'),
        el('p', { className: 'hint' }, 'This is all that gets copied. Shorui never sends it: paste it wherever you ask for help.'),
        el('pre', {}, report.trim()),
        el('div', { className: 'row' },
          el('button', { className: 'main', onclick: () => tell('copy', { text: report }) }, 'Copy report'),
          el('button', { onclick: () => ask('clear', 'Deleted.') }, 'Delete all')),
      ] : []),
      el('label', {}, keep, el('span', {}, 'Keep a list of problems', el('small', {}, 'Turning it off also deletes the list.'))),
    ].filter(Boolean);
  };
  draw();
  popup(0, 0, page, { kind: 'sheet tall', up: () => allSettings(about()) });
}
