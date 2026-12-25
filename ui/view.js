// Shows a book's pages. Two kinds: text that fits itself to the window (Flow), and pages that
// are fixed (Pages: comics, and picture books made of web pages).
//
// A place in a book is { chapter, offset }: which chapter, and how many letters into its text.
// That stays right whatever the window, letter size or columns.
//
// Book pages sit in a frame without scripts (see src/books/mod.rs). All that happens in there is
// done from here.

import { LOCK, bookUrl, droid, el, pageName, t } from './lib.js';
import { paint } from './write.js';

export const PAPERS = {
  white: { name: t('White'), bg: '#ffffff', ink: '#1a1820', link: '#5b21b6', dark: false },
  sepia: { name: t('Sepia'), bg: '#f4ead7', ink: '#3d3024', link: '#7a3e12', dark: false },
  dark: { name: t('Dark'), bg: '#14121b', ink: '#d9d4e6', link: '#a78bfa', dark: true },
  black: { name: t('Black'), bg: '#000000', ink: '#b9b4c6', link: '#a78bfa', dark: true },
};
export const FONTS = {
  book: [t("The book's own"), ''],
  serif: ['Georgia', 'Georgia, "Yu Mincho", "BIZ UDMincho", serif'],
  sitka: ['Sitka', '"Sitka Text", Sitka, Georgia, "Yu Mincho", serif'],
  sans: ['Segoe UI', '"Segoe UI", "Yu Gothic UI", "Yu Gothic", sans-serif'],
  mincho: ['游明朝 (Yu Mincho)', '"Yu Mincho", "BIZ UDMincho", serif'],
  gothic: ['游ゴシック (Yu Gothic)', '"Yu Gothic", "BIZ UDGothic", sans-serif'],
};
if (droid) {
  for (const k of Object.keys(FONTS)) delete FONTS[k];
  Object.assign(FONTS, { book: [t("The book's own"), ''], serif: [t('With serifs'), 'serif'], sans: [t('Without serifs'), 'sans-serif'], mono: [t('Typewriter'), 'monospace'] });
}
export const COLORS = { yellow: '255, 216, 77', green: '134, 239, 172', pink: '249, 168, 212', purple: '167, 139, 250' };

/** Colours for letters: on dark paper, and on light. */
export const INKS = {
  violet: ['#a78bfa', '#5b21b6'], blue: ['#7cb7ff', '#1d4ed8'], teal: ['#5eead4', '#115e59'], green: ['#86efac', '#166534'],
  amber: ['#fbbf24', '#92400e'], orange: ['#fb923c', '#9a3412'], pink: ['#f9a8d4', '#be185d'], red: ['#fb7185', '#be123c'],
};
export const INK_NAMES = { violet: t('violet'), blue: t('blue'), teal: t('teal'), green: t('green'), amber: t('amber'), orange: t('orange'), pink: t('pink'), red: t('red') };
/** What can have a colour of its own. Off, one of INKS, or any colour. */
export const KINDS = { head: t('Headings'), bold: t('Bold'), italic: t('Italic'), under: t('Underlined'), link: t('Links'), speech: t('Speech||what is said in quotation marks') };
export const inkOf = (v, dark) => INKS[v]?.[dark ? 0 : 1] ?? (/^#[0-9a-f]{6}$/i.test(v) ? v : null);

/** Browsers before 2022 can't colour words without changing the page: marks are drawn over it, and
 * speech keeps its colour. */
export const canSpeak = !!window.CSS?.highlights;
// Not every browser knows all selectors used below.
const knows = (selector) => { try { document.querySelector(selector); return true; } catch { return false; } };
const NEW = knows(':where(a)') && knows(':not(a *, b)');

const SPEECH = !canSpeak ? null : /“[^“”]{1,3000}”|„[^„“”]{1,3000}[“”]|«[^«»]{1,3000}»|「[^「」]{1,3000}」|『[^『』]{1,3000}』|"[^"]{1,3000}"|(?<![\p{L}\p{N}])‘[^‘]{1,3000}?[,.!?…—–]’/gu;

const GAP = 64;
const XHTML = 'http://www.w3.org/1999/xhtml';
const XLINK = 'http://www.w3.org/1999/xlink';

// Books that come without a look of their own: text files, FB2 and old Kindle books.
const PLAIN = `
  :where(body.made, body.kf7) :where(p) { margin: 0; text-indent: 1.4em; }
  :where(body.made:lang(ja)) :where(p), :where(p[align=center]) { text-indent: 0; }
  :where(body.made) :where(h1, h2, h3, h4, h5, .title) { margin-top: 1.2em; margin-bottom: 1.4em; text-indent: 0; font-weight: bold; }
  :where(.title) { font-size: 1.3em; } :where(.h1, .h2) { font-size: 1.6em; }
  :where(.title, .verse, .by, .gap) :where(p), :where(p.verse, p.by, p.gap) { text-indent: 0; }
  :where(p.by) { text-align: end; } :where(body.made) :where(blockquote) { margin: 1em 2em; }`;

// ---- text as a row of letters ---------------------------------------------------------------

/** All text of a page, in order, with where each piece starts. */
export function textOf(doc) {
  const walk = doc.createTreeWalker(doc.body ?? doc.documentElement, 4 /* text */);
  const nodes = [];
  let at = 0;
  for (let n = walk.nextNode(); n; n = walk.nextNode()) {
    nodes.push({ n, at });
    at += n.length;
  }
  return { nodes, length: at };
}

/** The last of `list` whose `key` is at most `v`. */
function upTo(list, key, v) {
  let a = 0, b = list.length - 1;
  while (a < b) {
    const m = (a + b + 1) >> 1;
    if (list[m][key] <= v) a = m; else b = m - 1;
  }
  return a;
}

/** A text for finding words in it: small letters, one space for any white space and where `breaks` has
 * a new paragraph, and no soft hyphens. `at`: where each letter is in `s`. */
export function simple(s, breaks = new Set()) {
  const all = s.toLowerCase(), same = all.length === s.length, at = [];
  let low = '', gap = true;
  for (let i = 0; i < s.length; i++) {
    const space = /\s/.test(s[i]);
    if ((space || breaks.has(i)) && !gap) { low += ' '; at.push(i); gap = true; }
    if (space || s[i] === '\u00ad') continue;
    gap = false;
    for (const c of same ? all[i] : s[i].toLowerCase()) { low += c; at.push(i); }
  }
  return { low, at };
}

/** The text as it's read, without furigana, and a way back to places. */
export function plain(text) {
  let s = '', last = null;
  const parts = [], breaks = new Set(), turns = [];
  for (const { n, at } of text.nodes) {
    if (n.parentElement?.closest('rt, rp, script, style')) continue;
    const block = n.parentElement?.closest('p, div, li, dt, dd, td, th, h1, h2, h3, h4, h5, h6, blockquote, section, body');
    if (block !== last) breaks.add(s.length);
    else if (/^br$/i.test(n.previousSibling?.nodeName)) turns.push(s.length);
    last = block;
    parts.push({ from: s.length, at });
    s += n.data;
  }
  return {
    s,
    /** Where a paragraph or a new line starts. */
    starts: [...breaks, ...turns],
    simple: () => simple(s, breaks),
    /** Whether a new paragraph starts inside this piece. */
    broken: (a, b) => { for (let i = a + 1; i < b; i++) if (breaks.has(i)) return true; return false; },
    /** A piece of it on one line, with a space between paragraphs. */
    line: (a, b) => {
      let out = '';
      for (let i = Math.max(0, a); i < Math.min(b, s.length); i++) out += (breaks.has(i) ? ' ' : '') + s[i];
      return out.replace(/\s+/g, ' ');
    },
    place: (i) => { const p = parts[upTo(parts, 'from', i)]; return p ? p.at + i - p.from : 0; },
    index: (o) => {
      const k = upTo(parts, 'at', o), p = parts[k];
      if (!p) return 0;
      return Math.max(0, Math.min(p.from + o - p.at, parts[k + 1]?.from ?? s.length));
    },
  };
}

/** A chapter as a document that isn't shown, for searching. */
export async function chapterDoc(book, i) {
  const url = bookUrl(book.entry.id, book.spine[i].href);
  const get = async (q, type) => new DOMParser().parseFromString(await (await fetch(url + q)).text(), type);
  const d = await get('', 'application/xhtml+xml');
  return d.querySelector('parsererror') ? get('?html', 'text/html') : d;
}

function firstRect(node) {
  return [...node.getClientRects()].find((x) => x.width || x.height) ?? node.parentElement?.getClientRects()[0];
}

/** Where a click in a book's page leads, if it was on a link. */
function linkAt(e, doc) {
  // Through the element's own class: a form can have a field called "closest".
  const own = Element.prototype;
  const a = (e.composedPath?.() ?? e.path).find((n) => n.nodeType === 1 && own.matches.call(n, 'a, area'));
  const href = a && (own.getAttribute.call(a, 'href') ?? own.getAttributeNS.call(a, XLINK, 'href'));
  if (href == null) return null;
  e.preventDefault();
  try { return new URL(href, doc.baseURI); } catch { return null; }
}

/** The same for every book page: our keys, and nothing that leads away from it. */
function tame(doc, hooks) {
  // Before 2016 there was only touch.
  if (!window.PointerEvent) for (const [t, p] of [['touchstart', 'pointerdown'], ['touchend', 'pointerup']]) doc.addEventListener(t, (e) => {
    const x = new Event(p, { bubbles: true }), at = e.changedTouches[0];
    e.target.dispatchEvent(Object.assign(x, { clientX: at.clientX, clientY: at.clientY }));
  });
  doc.addEventListener('keydown', hooks.key);
  for (const e of ['contextmenu', 'dragstart', 'submit', 'auxclick']) doc.addEventListener(e, (x) => x.preventDefault());
  if (!droid) doc.addEventListener('contextmenu', (e) => {
    const f = doc.defaultView?.frameElement, r = f?.getBoundingClientRect();
    // A page can be shown smaller or larger than it is.
    if (f) hooks.context(r.left + (e.clientX * r.width) / f.offsetWidth, r.top + (e.clientY * r.height) / f.offsetHeight);
  });
}

/** Listens until `off` is called. */
function listener() {
  const all = [];
  return {
    on: (t, type, f, options) => { t.addEventListener(type, f, options); all.push(() => t.removeEventListener(type, f, options)); },
    off: () => { for (const f of all) f(); },
  };
}

/** A finger drawn across the page turns it. `still`: not now. */
function swipe(doc, turn, still) {
  let from = null;
  doc.addEventListener('touchstart', (e) => { const t = e.touches[0]; from = e.touches.length === 1 ? { x: t.screenX, y: t.screenY, at: performance.now() } : null; }, { passive: true });
  doc.addEventListener('touchend', (e) => {
    const t = e.changedTouches[0], was = from;
    from = null;
    if (!was || performance.now() - was.at > 800 || still()) return;
    const x = t.screenX - was.x, y = t.screenY - was.y;
    if (Math.abs(x) > 40 && Math.abs(x) > Math.abs(y) * 1.5) turn(x < 0);
  });
}

// ---- text that flows ----------------------------------------------------------------------------

export class Flow {
  constructor(host, book, settings, hooks) {
    Object.assign(this, { host, book, settings, hooks, chapter: -1, offset: 0, page: 0, pages: 1, highlights: [] });
    // Chapters that only links lead to come after these.
    this.main = book.spine.filter((c) => !c.aside).length;
    this.before = [0];
    for (const c of book.spine) this.before.push(this.before.at(-1) + c.size);
    this.resized = new ResizeObserver(() => this.relayout());
    this.resized.observe(host);
    // The margins around the page.
    this.off = listener();
    const { on } = this.off;
    let busy = false;
    on(host, 'wheel', (e) => { e.preventDefault(); hooks.wheel(e); }, { passive: false });
    on(host, window.PointerEvent ? 'pointerdown' : 'touchstart', () => { busy = hooks.press(); });
    on(host, 'click', (e) => { if (!busy) this.tap(e.clientX); });
  }

  tap(x) {
    this.tapped = performance.now();
    this.hooks.tap(x);
  }

  destroy() {
    this.resized.disconnect();
    this.off.off();
    this.token = {};
    this.host.replaceChildren();
  }

  /** place: a chapter, and an offset, an id, a part (0 to 1) or its end. */
  async go(place) {
    const chapter = Math.max(0, Math.min(this.book.spine.length - 1, place.chapter));
    if (chapter !== this.chapter || !this.doc || place.reload) {
      const token = (this.token = {});
      if (!(await this.load(chapter, token))) return;
    }
    if (place.end) this.setPage(this.pages - 1);
    else if (place.part != null) this.setPage(Math.min(this.pages - 1, Math.floor(place.part * this.pages)));
    else if (place.id) {
      const t = this.doc.getElementById(place.id) ?? this.doc.getElementsByName?.(place.id)[0];
      const r = t && firstRect(t);
      if (r) this.toPos(this.pos(r)); else this.setPage(0);
    } else this.toOffset(place.offset ?? 0);
    this.frame.style.visibility = '';
    this.hooks.moved(!!place.quiet);
  }

  async load(chapter, token) {
    const make = () => {
      const f = el('iframe', { sandbox: LOCK, title: t('Book page'), tabIndex: -1 });
      f.style.visibility = 'hidden';
      return f;
    };
    let frame = make();
    const url = bookUrl(this.book.entry.id, this.book.spine[chapter].href);
    const show = (src) => new Promise((done) => {
      frame.onload = done;
      frame.src = src;
      if (!frame.isConnected) this.host.append(frame);
    });
    const empty = () => !frame.contentDocument?.documentElement;
    await show(url);
    if (token !== this.token) { frame.remove(); return false; }
    // Broken, or nothing at all, which a page with a style sheet of the XSL kind comes to.
    if (empty() || frame.contentDocument.querySelector('parsererror')) await show(url + '?html');
    if (token !== this.token) { frame.remove(); return false; }
    // Still nothing: an empty page, so the chapters after it can be reached.
    if (empty()) {
      frame.remove();
      frame = make();
      this.host.append(frame);
    }
    const doc = frame.contentDocument, win = frame.contentWindow, root = doc.documentElement;
    if (!root.lang && this.book.entry.language) root.setAttribute('lang', this.book.entry.language);
    const body = doc.body ?? root;
    const own = win.getComputedStyle(body), outer = win.getComputedStyle(root).writingMode;
    Object.assign(this, { frame, doc, win, chapter, own: own.writingMode !== 'horizontal-tb' ? own.writingMode : outer, dir: own.direction });
    this.align();
    this.style = doc.createElementNS(XHTML, 'style');
    (doc.head ?? root).appendChild(this.style);
    this.text = textOf(doc);
    this.speech = null;
    this.inks();
    // A cover, say: one picture and no words.
    this.picture = !this.text.nodes.some(({ n }) => n.data.trim()) && doc.querySelectorAll('img, svg').length === 1;
    this.tail = doc.createElementNS(XHTML, 'div');
    body.appendChild(this.tail);
    this.listen();
    this.restyle();
    // The book's own fonts change how much fits on a page.
    await Promise.race([doc.fonts.ready, new Promise((r) => setTimeout(r, 1500))]);
    if (token !== this.token) { frame.remove(); return false; }
    for (const f of this.host.querySelectorAll('iframe')) if (f !== frame) f.remove();
    this.measure();
    this.paint();
    return true;
  }

  get aside() { return this.chapter >= this.main; }

  /** Notes which words are headings, bold and so on, for their colours. */
  inks() {
    const { win } = this, count = { bold: 0, italic: 0, under: 0 }, seen = new Map();
    const base = parseFloat(win.getComputedStyle(this.doc.body ?? this.doc.documentElement).fontSize) || 16;
    const inline = (e) => win.getComputedStyle(e).display.startsWith('inline');
    let letters = 0;
    for (const { n } of this.text.nodes) {
      const e = n.parentElement, size = n.data.trim().length;
      if (!size || !e) continue;
      letters += size;
      if (!seen.has(e)) {
        const s = win.getComputedStyle(e);
        let kind = e.closest('a[href]') ? 'link' : e.closest('h1, h2, h3, h4, h5, h6') ? 'head'
          : !inline(e) && size > 1 && e.textContent.length < 160 && parseFloat(s.fontSize) >= base * 1.25 ? 'head'
          : s.fontWeight >= 600 || s.fontWeight === 'bold' ? 'bold' : s.fontStyle !== 'normal' ? 'italic' : null;
        // A line under the words belongs to the element that draws it.
        for (let u = e; !kind && u && inline(u); u = u.parentElement) if ((win.getComputedStyle(u).textDecorationLine ?? win.getComputedStyle(u).textDecoration).includes('underline')) kind = 'under';
        seen.set(e, kind);
      }
      const kind = seen.get(e);
      if (kind in count) count[kind] += size;
    }
    for (const [e, kind] of seen) {
      // Where most of a chapter is bold, that's just how it looks.
      if (kind && !(count[kind] > letters / 2)) e.setAttribute('data-shorui-ink', kind);
      else if (e.parentElement?.closest('[data-shorui-ink]')) e.setAttribute('data-shorui-ink', 'none');
    }
  }

  inkStyle(paper) {
    const { colored, colors } = this.settings;
    const is = (kind, ink) => `html body [data-shorui-ink=${kind}][data-shorui-ink] { color: ${ink} !important; }`;
    if (!colored) return '';
    const on = Object.keys(KINDS).map((k) => [k, inkOf(colors[k], paper.dark)]).filter(([, ink]) => ink);
    return is('none', paper.ink) + on.map(([k, ink]) => (k === 'speech' ? `::highlight(m-speech) { color: ${ink}; }` : is(k, ink))).join(' ');
  }

  /** Everything said aloud: in quotation marks, within one paragraph. */
  said() {
    if (!SPEECH || !this.settings.colored || !inkOf(this.settings.colors.speech, true)) return [];
    if (this.speech) return this.speech;
    const p = plain(this.text);
    this.speech = [];
    SPEECH.lastIndex = 0;
    for (let m = SPEECH.exec(p.s); m; m = SPEECH.exec(p.s)) {
      if (p.broken(m.index, m.index + m[0].length) || this.speech.length >= 5000) continue;
      this.speech.push(this.range(p.place(m.index), p.place(m.index + m[0].length - 1) + 1));
    }
    return this.speech;
  }

  align() {
    const want = this.settings.align;
    if (want === 'book') return;
    for (const p of this.doc.querySelectorAll('p, div, li, dd, blockquote')) {
      const is = this.win.getComputedStyle(p).textAlign;
      if (want === 'justify' ? is === 'start' || is === 'left' : is === 'justify') p.style.textAlign = want === 'justify' ? 'justify' : 'start';
    }
  }

  get vertical() {
    const d = this.settings.direction;
    return d === 'auto' ? this.book.vertical || (this.own ?? 'horizontal-tb') !== 'horizontal-tb' : d === 'vertical';
  }

  /** Whether the next page is to the left. */
  get leftward() { return this.vertical || this.dir === 'rtl'; }

  /** Letter size, columns and colours, all in one style sheet. */
  restyle() {
    const s = this.settings, paper = PAPERS[s.paper], paged = s.mode === 'pages', upright = this.vertical;
    const mode = upright ? (this.own === 'vertical-lr' ? 'vertical-lr' : 'vertical-rl') : 'horizontal-tb';
    const hw = this.host.clientWidth, hh = this.host.clientHeight;
    const side = s.fill ? Math.min(24, hw * 0.04) : Math.min(s.margin, hw * 0.12), top = paged ? Math.round(Math.min(s.fill ? 16 : 36, hh * 0.06)) : 0;
    // As many letters a line whatever their size.
    const longest = s.fill ? hw : Math.round(s.width * (s.size / 19));
    let w = hw, h = hh - 2 * top, column = 0, layout;
    this.columns = 1;
    if (paged && upright) {
      w = Math.round(Math.min(hw - 2 * side, s.fill ? hw : 1500));
      column = h;
      this.step = h + GAP;
    } else if (paged) {
      const room = hw - 2 * side;
      if (this.picture) column = room;
      else if (s.columns === '2' || (s.columns === 'auto' && room >= 2 * 400 + GAP && room > hh * 1.15)) this.columns = 2;
      column ||= Math.floor(Math.min(longest, (room - (this.columns - 1) * GAP) / this.columns));
      w = this.columns * column + (this.columns - 1) * GAP;
      this.step = w + GAP;
    }
    if (paged) layout = `column-width: ${column}px !important; column-gap: ${GAP}px !important; column-fill: auto !important; overflow: hidden !important; width: ${w}px !important; height: ${h}px !important; touch-action: none;`;
    else layout = upright ? `overflow-x: auto !important; overflow-y: hidden !important; height: ${h}px !important;` : 'overflow-x: hidden !important; overflow-y: auto !important;';
    if (paged) [this.axis, this.sign] = upright ? ['y', 1] : ['x', this.dir === 'rtl' ? -1 : 1];
    else [this.axis, this.sign] = upright ? ['x', mode === 'vertical-lr' ? 1 : -1] : ['y', 1];
    this.size = { w, h };
    Object.assign(this.frame.style, { width: w + 'px', height: h + 'px', left: Math.round((hw - w) / 2) + 'px', top: top + 'px' });

    const line = paged ? (upright ? w : column) : upright ? w - 96 : Math.min(longest, hw - 2 * side);
    const body = paged ? 'margin: 0 !important; padding: 0 !important; width: auto !important; height: auto !important;'
      : upright ? 'margin: 0 !important; padding: 36px 48px !important; box-sizing: border-box !important; width: auto !important; height: 100% !important;'
      : `margin: 0 auto !important; padding: 48px 0 96px !important; box-sizing: content-box !important; width: ${line}px !important; height: auto !important;`;
    const font = FONTS[s.font]?.[1];
    const centred = paged && this.picture ? 'html body { display: flex !important; flex-direction: column; align-items: center; justify-content: center; height: 100% !important; } body * { text-align: center !important; text-indent: 0 !important; margin: 0 auto !important; } body img, body svg { display: block !important; }' : '';
    const faint = NEW ? 'color-mix(in srgb, currentColor 40%, transparent)' : 'rgba(128, 128, 128, .5)';
    // Without :where a book without a look of its own is asked a little more firmly.
    this.style.textContent = `${NEW ? PLAIN : PLAIN.replace(/:where/g, ':-webkit-any').replace(/^.*:lang.*$/m, '')}
      html { writing-mode: ${mode} !important; direction: ${this.dir}; box-sizing: border-box !important; margin: 0 !important; padding: 0 !important; border: 0 !important;
        min-width: 0 !important; min-height: 0 !important; max-width: none !important; max-height: none !important; background: ${paper.bg} !important; color: ${paper.ink};
        font-size: ${s.size}px !important; scroll-behavior: auto !important; -webkit-text-size-adjust: none; color-scheme: ${paper.dark ? 'dark' : 'light'}; ${layout} }
      body { writing-mode: ${mode} !important; ${body} font-size: 1em !important; max-width: none !important; max-height: none !important; min-width: 0 !important; min-height: 0 !important;
        columns: auto !important; overflow: visible !important; position: static !important; float: none !important; display: block !important; background: none !important; color: inherit; }
      body, p, li, dd, dt, div, blockquote { line-height: ${s.line} !important; }
      p, li, dd, blockquote { hyphens: auto; orphans: 2; widows: 2; overflow-wrap: break-word; }
      h1, h2, h3, h4 { break-after: avoid; line-height: 1.3; }
      pre { white-space: pre-wrap; }
      img, svg, video { max-width: ${line}px !important; max-height: ${Math.round(this.picture ? h : h - (paged ? s.size * 1.2 : 80))}px !important; object-fit: contain; break-inside: avoid; box-sizing: border-box; }
      ${centred}
      iframe { display: none !important; }
      a:-webkit-any-link { color: ${paper.link}; }
      rt { font-size: .5em; -webkit-user-select: none; user-select: none; }
      ${font ? `body, body *${NEW ? ':not(pre, code, kbd, samp, pre *, code *)' : ':not(pre):not(code):not(kbd):not(samp)'} { font-family: ${font} !important; }` : `${NEW ? ':where(html)' : 'html'} { font-family: ${FONTS.serif[1]}; }`}
      ${s.furigana ? '' : 'rt, rp { display: none !important; }'}
      ${s.paper === 'white' ? '' : `body, body *${NEW ? ':not(svg *, a:any-link, a:any-link *)' : ':not(:-webkit-any-link)'} { color: inherit !important; }
        body *${NEW ? ':not(svg *, img)' : ':not(img)'} { background-color: transparent !important; border-color: ${faint} !important; }`}
      ${this.inkStyle(paper)}
      ::selection { background: rgba(124, 58, 237, .45); }
      ${Object.entries(COLORS).map(([n, c]) => `::highlight(m-${n}) { background-color: rgba(${c}, ${paper.dark ? 0.32 : 0.6}); }`).join(' ')}
      ::highlight(m-note) { text-decoration: underline 2px ${paper.link}; }
      ::highlight(m-found) { background-color: #7c3aed; color: #fff; }
      ::highlight(m-aloud) { background-color: rgba(167, 139, 250, .3); text-decoration: underline 2px #a78bfa; }`;
  }

  get root() { return this.doc.scrollingElement ?? this.doc.documentElement; }
  get scrolled() { return Math.abs(this.axis === 'x' ? this.root.scrollLeft : this.root.scrollTop); }
  get long() { return this.axis === 'x' ? this.root.scrollWidth : this.root.scrollHeight; }

  measure() {
    this.tail.removeAttribute('style');
    if (this.settings.mode !== 'pages') {
      this.step = Math.round((this.axis === 'x' ? this.size.w : this.size.h) * 0.9);
      this.pages = Math.max(1, Math.ceil(this.long / this.step));
      return;
    }
    if (this.picture) { this.pages = 1; return; }
    // An odd last column needs an empty one beside it, or its page can't be scrolled to.
    if (this.columns === 2 && Math.round((this.long + GAP) / (this.step / 2)) % 2) this.tail.style.cssText = 'break-before: column; height: 1px;';
    this.pages = Math.max(1, Math.round((this.long + GAP) / this.step));
  }

  relayout() {
    if (!this.text || !this.host.clientWidth) return;
    this.restyle();
    this.paint();
    this.measure();
    this.toOffset(this.offset, true);
    this.hooks.moved(true);
  }

  /** New settings. Some need the page as it came. */
  async apply(settings, fresh) {
    this.settings = settings;
    if (!this.doc) return;
    if (fresh) await this.go({ chapter: this.chapter, offset: this.offset, reload: true, quiet: true });
    else this.relayout();
  }

  // ---- places

  /** How far along the chapter something is, in pixels. */
  pos(r) {
    return this.scrolled + (this.axis === 'y' ? r.top : this.sign > 0 ? r.left : this.size.w - r.right);
  }

  /** The first letter from `offset` on that can be seen, and where it is. */
  rectAt(offset) {
    const { nodes } = this.text;
    const range = this.doc.createRange();
    for (let i = upTo(nodes, 'at', offset), tries = 0; i < nodes.length && tries < 400; i++) {
      const { n, at } = nodes[i];
      for (let k = Math.max(0, offset - at); k < n.length && tries < 400; k++) {
        if (!n.data[k].trim()) continue;
        tries++;
        range.setStart(n, k);
        range.setEnd(n, k + 1);
        const r = range.getClientRects()[0];
        if (r && (r.width || r.height)) return { r, offset: at + k };
        if (n.data.charCodeAt(k) < 0xd800) break; // hidden
      }
    }
    return null;
  }

  /** The first letter on the page you see. */
  firstOffset() {
    const from = (this.settings.mode === 'pages' ? this.page * this.step : this.scrolled) - 2;
    let a = 0, b = this.text.length;
    while (a < b) {
      const m = (a + b) >> 1, hit = this.rectAt(m);
      if (!hit || this.pos(hit.r) >= from) b = m; else a = m + 1;
    }
    return this.rectAt(a)?.offset ?? a;
  }

  toOffset(offset, keep) {
    const hit = offset > 0 && this.rectAt(offset);
    if (hit) this.toPos(this.pos(hit.r), keep); else this.setPage(0, keep);
    this.offset = offset;
  }

  toPos(p, keep) {
    if (this.settings.mode === 'pages') return this.setPage(Math.floor((p + 2) / this.step), keep);
    this.scrollTo(Math.max(0, p - 40));
    this.seen();
  }

  scrollTo(p) {
    this.root[this.axis === 'x' ? 'scrollLeft' : 'scrollTop'] = this.axis === 'x' ? this.sign * p : p;
    this.moved = this.scrolled;
    this.draw();
  }

  setPage(n, keep) {
    this.page = Math.max(0, Math.min(this.pages - 1, n));
    this.scrollTo(this.page * this.step);
    if (!keep) this.offset = this.page ? this.firstOffset() : 0;
  }

  /** After scrolling: where are we now? */
  seen() {
    this.page = Math.min(this.pages - 1, Math.floor((this.scrolled + 2) / this.step));
    this.offset = this.scrolled < 4 ? 0 : this.firstOffset();
  }

  get atEnd() {
    if (this.settings.mode === 'pages') return this.page >= this.pages - 1;
    return this.scrolled + (this.axis === 'x' ? this.root.clientWidth : this.root.clientHeight) >= this.long - 3;
  }
  get atStart() { return this.settings.mode === 'pages' ? this.page === 0 : this.scrolled < 3; }

  async turn(d) {
    if (!this.doc || this.busy) return;
    if (d > 0 ? this.atEnd : this.atStart) {
      const to = this.chapter + d;
      if (this.aside || to < 0 || to >= this.main) return this.hooks.edge(d);
      this.busy = true;
      try { await this.go(d > 0 ? { chapter: to, offset: 0 } : { chapter: to, end: true }); } finally { this.busy = false; }
      return;
    }
    if (this.settings.mode === 'pages') this.setPage(this.page + d);
    else { this.scrollTo(Math.max(0, this.scrolled + d * this.step)); this.seen(); }
    this.hooks.moved();
  }

  get progress() {
    if (this.aside) return this.was ?? 0;
    return (this.was = this.chapter === this.main - 1 && this.atEnd ? 1 : this.through);
  }
  get through() {
    const part = this.settings.mode === 'pages' ? this.page / this.pages : this.scrolled / Math.max(1, this.long);
    return Math.min(0.999, (this.before[this.chapter] + this.book.spine[this.chapter].size * part) / (this.before.at(-1) || 1));
  }

  goProgress(p) {
    const at = p * this.before.at(-1), c = this.before.findIndex((b) => at < b) - 1;
    if (c < 0) return this.go({ chapter: this.main - 1, end: true });
    return this.go({ chapter: c, part: (at - this.before[c]) / Math.max(1, this.book.spine[c].size) });
  }

  /** The page in this chapter an id is on, for the contents. */
  idPage(id) {
    const t = this.doc?.getElementById(id), r = t && firstRect(t);
    return r ? Math.floor((this.pos(r) + 2) / this.step) : 0;
  }

  snippet(offset, length = 90) {
    const p = plain(this.text), i = p.index(offset);
    return p.line(i, i + length * 2).trim().slice(0, length);
  }

  // ---- marks

  range(start, end) {
    const { nodes } = this.text;
    if (!nodes.length) return null;
    const a = nodes[upTo(nodes, 'at', start)], b = nodes[upTo(nodes, 'at', Math.max(0, end - 1))];
    const r = this.doc.createRange();
    r.setStart(a.n, Math.min(a.n.length, start - a.at));
    r.setEnd(b.n, Math.max(0, Math.min(b.n.length, end - b.at)));
    return r;
  }

  /** The place of a point in the page (a node, and how far into it). */
  placeOf(node, offset) {
    if (node.nodeType === 3) {
      const hit = this.text.nodes.find(({ n }) => n === node);
      return hit ? hit.at + offset : this.text.length;
    }
    // Between elements: the first text after it.
    const spot = this.doc.createRange();
    spot.setStart(node, offset);
    return this.text.nodes.find(({ n }) => spot.comparePoint(n, 0) >= 0)?.at ?? this.text.length;
  }

  mark(highlights, found) {
    this.highlights = highlights;
    this.found = found;
    this.paint();
  }

  paint() {
    const sets = this.win?.CSS?.highlights;
    if (!sets) this.draw();
    if (!sets || !this.text) return;
    sets.clear();
    const put = (name, marks, priority) => {
      const ranges = marks.filter((h) => h?.chapter === this.chapter).map((h) => this.range(h.start, h.end)).filter(Boolean);
      if (!ranges.length) return;
      const h = new this.win.Highlight(...ranges);
      h.priority = priority;
      sets.set(name, h);
    };
    const said = this.said();
    if (said.length) sets.set('m-speech', new this.win.Highlight(...said));
    for (const c of Object.keys(COLORS)) put('m-' + c, this.highlights.filter((h) => h.color === c), 0);
    put('m-note', this.highlights.filter((h) => h.note), 1);
    put('m-found', [this.found], 2);
    put('m-aloud', [this.aloud], 3);
  }

  /** The sentence that is read aloud. */
  speaks(mark) {
    this.aloud = mark;
    this.paint();
  }

  /** Whether a mark begins on the page you see. */
  sees(m) {
    const hit = m.chapter === this.chapter && this.text && this.rectAt(m.start);
    if (!hit) return false;
    const p = this.pos(hit.r);
    if (this.settings.mode === 'pages') return Math.floor((p + 2) / this.step) === this.page;
    return p >= this.scrolled - 2 && p < this.scrolled + (this.axis === 'x' ? this.size.w : this.size.h) - 40;
  }

  follow(m) { return this.go({ chapter: m.chapter, offset: m.start }); }

  snippetOf(m) {
    if (m?.chapter !== this.chapter || !this.text) return '';
    const p = plain(this.text);
    return p.line(p.index(m.start), Math.min(p.index(m.end - 1) + 1, p.index(m.start) + 300)).trim();
  }

  /** Marks for browsers that can't (see canSpeak): coloured boxes over what you see of the page. */
  draw() {
    if (canSpeak || !this.text || !this.frame) return;
    const over = el('div', { className: 'over' }), { left, top, width, height } = this.frame.style;
    Object.assign(over.style, { left, top, width, height });
    const { w, h } = this.size, soft = PAPERS[this.settings.paper].dark ? 0.32 : 0.45;
    const box = (m, color, line) => {
      for (const r of m?.chapter === this.chapter ? this.range(m.start, m.end)?.getClientRects() ?? [] : []) {
        if (r.right < 0 || r.bottom < 0 || r.left > w || r.top > h || !r.width) continue;
        const b = el('i');
        b.style.cssText = `left:${r.left}px;top:${line ? r.bottom - 2 : r.top}px;width:${r.width}px;height:${line ? 2 : r.height}px;background:${color}`;
        over.append(b);
      }
    };
    for (const m of this.highlights) {
      box(m, `rgba(${COLORS[m.color] ?? COLORS.yellow}, ${soft})`);
      if (m.note) box(m, PAPERS[this.settings.paper].link, true);
    }
    box(this.found, 'rgba(124,58,237,.5)');
    this.host.querySelector('.over')?.remove();
    if (over.firstChild) this.host.append(over);
  }

  /** The selected text, as a mark. */
  selection() {
    const s = this.doc?.getSelection();
    if (!s || s.isCollapsed || !s.rangeCount) return null;
    const r = s.getRangeAt(0);
    const start = this.placeOf(r.startContainer, r.startOffset), end = this.placeOf(r.endContainer, r.endOffset);
    const p = plain(this.text);
    const text = p.line(p.index(start), Math.min(p.index(end), p.index(start) + 6000)).trim();
    if (end <= start || !text) return null;
    return { chapter: this.chapter, start, end, text: text.slice(0, 5000), at: this.toWindow(r.getClientRects()[0] ?? r.getBoundingClientRect()) };
  }
  unselect() { this.doc?.getSelection()?.removeAllRanges(); }

  toWindow(r) {
    const f = this.frame.getBoundingClientRect();
    return { x: f.left + r.left + r.width / 2, y: f.top + r.top };
  }

  listen() {
    const { doc, hooks, frame } = this;
    tame(doc, hooks);
    doc.addEventListener('wheel', (e) => {
      if (e.ctrlKey || this.settings.mode === 'pages') { e.preventDefault(); hooks.wheel(e); return; }
      if (this.vertical) { e.preventDefault(); this.root.scrollBy({ left: this.sign * e.deltaY }); }
      // Scrolling on at the end of a chapter goes to the next.
      if (e.deltaY > 0 ? this.atEnd : this.atStart) hooks.wheel(e, true);
    }, { passive: false });
    let timer;
    doc.addEventListener('scroll', () => {
      if (this.frame !== frame) return;
      if (this.settings.mode === 'pages') {
        // Dragging a selection can push the page out of place.
        if (Math.abs(this.scrolled - this.moved) > 1) this.scrollTo(this.page * this.step);
        return;
      }
      this.draw();
      clearTimeout(timer);
      timer = setTimeout(() => {
        if (this.frame !== frame || Math.abs(this.scrolled - this.moved) < 2) return;
        this.moved = this.scrolled;
        this.seen();
        hooks.moved();
      }, 120);
    });
    if (droid) {
      swipe(doc, (left) => { if (this.settings.mode === 'pages') this.turn(left === this.leftward ? -1 : 1); }, () => !!this.selection());
      // Android moves the ends of a selection itself, without telling the page of any touch.
      let pause;
      doc.addEventListener('selectionchange', () => {
        clearTimeout(pause);
        pause = setTimeout(() => { const sel = this.frame === frame && this.selection(); if (sel) hooks.selected(sel); }, 350);
      });
    }
    let down = null, waiting;
    doc.addEventListener('pointerdown', (e) => { clearTimeout(waiting); down = { x: e.clientX, y: e.clientY, busy: hooks.press() }; });
    // Turning pages quickly is no double click on whatever word ends up under the mouse.
    doc.addEventListener('mousedown', (e) => { if (e.detail > 1 && performance.now() - this.tapped < 600) e.preventDefault(); });
    doc.addEventListener('click', (e) => {
      if (!this.selection() && !down?.busy && hooks.write(e)) return e.preventDefault();
      const link = linkAt(e, doc);
      if (link) return hooks.link(link);
      const sel = this.selection();
      if (sel) return droid ? this.unselect() : hooks.selected(sel);
      if (!down || down.busy || Math.hypot(e.clientX - down.x, e.clientY - down.y) > 6) return;
      const r = !doc.caretPositionFromPoint && doc.caretRangeFromPoint(e.clientX, e.clientY);
      const c = r ? { offsetNode: r.startContainer, offset: r.startOffset } : doc.caretPositionFromPoint?.(e.clientX, e.clientY);
      const at = c?.offsetNode?.nodeType === 3 ? this.placeOf(c.offsetNode, c.offset) : -1;
      const h = this.highlights.find((m) => m.chapter === this.chapter && m.start <= at && at <= m.end);
      const on = (r) => e.clientX >= r.left - 2 && e.clientX <= r.right + 2 && e.clientY >= r.top - 2 && e.clientY <= r.bottom + 2;
      const p = this.toWindow({ left: e.clientX, top: e.clientY, width: 0 });
      if (h && [...this.range(h.start, h.end).getClientRects()].some(on)) return hooks.marked(h, { x: p.x, y: p.y - 10 });
      if (droid) return this.tap(p.x);
      // A click on a word may be the first half of a double click, which selects it.
      const word = doc.createRange();
      if (c?.offsetNode?.nodeType === 3) {
        word.setStart(c.offsetNode, Math.max(0, c.offset - 1));
        word.setEnd(c.offsetNode, Math.min(c.offsetNode.length, c.offset + 1));
      }
      if (![...word.getClientRects()].some(on) || performance.now() - this.tapped < 600) return this.tap(p.x);
      waiting = setTimeout(() => this.frame === frame && this.tap(p.x), 300);
    });
    // Selections that end outside the page don't click it.
    if (!droid) doc.addEventListener('pointerup', (e) => e.button !== 2 && setTimeout(() => { const sel = this.frame === frame && this.selection(); if (sel) hooks.selected(sel); }, 0));
  }
}

// ---- pages that are fixed -------------------------------------------------------------------------

/** A page with your text on it. */
export function written(img, boxes) {
  const c = el('canvas', { width: img.naturalWidth, height: img.naturalHeight, role: 'img', 'aria-label': img.alt }), x = c.getContext('2d');
  x.fillStyle = '#fff';
  x.fillRect(0, 0, c.width, c.height);
  x.drawImage(img, 0, 0);
  paint(x, c.width, c.height, boxes);
  return c;
}

/** A drawn page as a picture. Old WebViews don't always show what is on a canvas. */
const shown = (canvas, alt) => new Promise((done) => {
  const img = el('img', { alt, draggable: false });
  img.onload = () => done(img);
  img.onerror = () => done(canvas);
  img.src = canvas.toDataURL('image/jpeg', 0.93);
});

export class Pages {
  constructor(host, book, settings, hooks) {
    Object.assign(this, { host, book, settings, hooks, chapter: 0, offset: 0, shown: [], cache: new Map() });
    this.resized = new ResizeObserver(() => this.shown.length && this.draw(true));
    this.resized.observe(host);
    this.off = listener();
    const { on } = this.off;
    on(host, 'wheel', (e) => this.roll(e), { passive: false });
    let busy = false;
    on(host, window.PointerEvent ? 'pointerdown' : 'touchstart', () => { busy = hooks.press(); });
    on(host, 'click', (e) => { if (!busy && !this.from?.far) this.tap(e.clientX, e.clientY); });
    if (!droid) this.pull(host, host, on);
    this.near = { k: 1, x: 0, y: 0 };
    if (droid) this.fingers(host, on);
  }

  /** The mouse can pull a page about that is larger than the window. `holder` keeps hold of the mouse. */
  pull(target, holder, on) {
    const { host } = this;
    on(target, 'pointerdown', (e) => {
      // Not on the scroll bars.
      const inside = target !== host || (e.offsetX < host.clientWidth && e.offsetY < host.clientHeight) || e.target !== host;
      this.from = inside && e.button === 0 && e.pointerType === 'mouse' && host.classList.contains('grab') ? { x: e.screenX, y: e.screenY, left: host.scrollLeft, top: host.scrollTop } : null;
    });
    on(target, 'mousedown', (e) => { if (this.from) e.preventDefault(); });
    on(target, 'pointermove', (e) => {
      const { from } = this;
      if (!from || !(e.buttons & 1)) return;
      const x = e.screenX - from.x, y = e.screenY - from.y;
      if (!from.far && Math.hypot(x, y) < 6) return;
      if (!from.far) holder.setPointerCapture(e.pointerId);
      from.far = true;
      host.scrollTo(from.left - x, from.top - y);
    });
  }

  /** How far a page that is larger than the window can still be moved. Down, or to the next side. */
  room(d) {
    const h = this.host, y = h.scrollHeight - h.clientHeight, x = h.scrollWidth - h.clientWidth;
    if (y > 2) return { top: d > 0 ? y - h.scrollTop : -h.scrollTop };
    if (x <= 2) return null;
    const left = d > 0 !== this.leftward;
    return { left: left ? x - h.scrollLeft : -h.scrollLeft };
  }

  /** Moves along such a page. False at its end. */
  along(d, by, behavior = 'smooth') {
    const r = this.room(d), n = r && (r.top ?? r.left);
    if (!n || Math.abs(n) < 2) return false;
    this.host.scrollBy({ [r.top == null ? 'left' : 'top']: Math.sign(n) * by, behavior });
    return true;
  }

  roll(e, inside) {
    const r = !e.ctrlKey && this.room(Math.sign(e.deltaY));
    if (!r) { e.preventDefault(); return this.hooks.wheel(e); }
    if (e.shiftKey && !inside) return;
    if (inside || r.top == null) {
      e.preventDefault();
      if (this.along(Math.sign(e.deltaY), Math.abs(e.deltaY), 'auto')) return;
    }
    if (Math.abs(r.top ?? r.left) < 2) this.hooks.wheel(e, true);
  }

  // ---- closer, by touch

  /** A tap in the middle may be the first half of a double tap, which zooms. */
  tap(x, y) {
    if (!droid) return this.hooks.tap(x);
    const r = this.host.getBoundingClientRect(), part = (x - r.left) / r.width;
    if (this.waiting) {
      this.waiting = clearTimeout(this.waiting);
      return this.zoom(this.near.k > 1 ? 1 : 2.5, x - r.left, y - r.top);
    }
    if (this.near.k === 1 && (part < 0.3 || part > 0.7)) return this.hooks.tap(x);
    this.waiting = setTimeout(() => { this.waiting = 0; this.hooks.tap(r.left + r.width / 2); }, 260);
  }

  /** k times as large, with what is at (x, y) staying there. */
  zoom(k, x, y) {
    const n = this.near, f = k / n.k;
    this.put(k, x - (x - n.x) * f, y - (y - n.y) * f);
  }

  put(k, x, y) {
    const { clientWidth: w, clientHeight: h } = this.host, s = this.host.querySelector('.spread');
    if (!s) return;
    const high = s.offsetHeight;
    if (k <= 1.02) [k, x, y] = [1, 0, 0];
    this.near = { k, x: Math.max(w - w * k, Math.min(0, x)), y: Math.max(Math.min(0, h - high * k), Math.min(0, y)) };
    s.style.transformOrigin = '0 0';
    s.style.transform = k === 1 ? '' : `translate(${this.near.x}px, ${this.near.y}px) scale(${k})`;
    this.host.classList.toggle('near', k > 1);
  }

  /** Two fingers zoom; one moves a page that is zoomed, and turns one that isn't. */
  fingers(doc, on, onlyTwo) {
    let was = null;
    const at = (e) => {
      const [a, b = a] = e.touches, r = this.host.getBoundingClientRect();
      // Positions on the screen, because a page can be a frame of its own.
      return { n: e.touches.length, x: (a.screenX + b.screenX) / 2 - r.left, y: (a.screenY + b.screenY) / 2 - r.top, wide: Math.hypot(a.screenX - b.screenX, a.screenY - b.screenY) };
    };
    on(doc, 'touchstart', (e) => { was = at(e); if (was.n > 1) this.pinched = true; }, { passive: true });
    on(doc, 'touchmove', (e) => {
      const now = at(e), n = this.near;
      if (!was || was.n !== now.n || (now.n === 1 && (onlyTwo || n.k === 1))) return;
      if (e.cancelable) e.preventDefault();
      if (now.n > 1) this.zoom(Math.max(1, Math.min(6, (n.k * now.wide) / (was.wide || 1))), was.x, was.y);
      this.put(this.near.k, this.near.x + now.x - was.x, this.near.y + now.y - was.y);
      was = now;
    }, { passive: false });
    on(doc, 'touchend', (e) => { was = e.touches.length ? at(e) : null; if (!was) setTimeout(() => { this.pinched = false; }, 0); });
    if (!onlyTwo) swipe(doc, (left) => this.turn(left === this.leftward ? -1 : 1), () => this.near.k > 1 || this.pinched);
  }

  destroy() {
    this.resized.disconnect();
    clearTimeout(this.waiting);
    this.off.off();
    this.host.classList.remove('tall');
    this.token = {};
    this.host.replaceChildren();
  }

  get leftward() { return this.settings.rtl ?? this.book.rtl; }
  get pages() { return this.book.spine.length; }
  get page() { return this.chapter; }
  get vertical() { return false; }

  /** One page: something to show, and its size. The latest few are kept. */
  get(i) {
    if (i < 0 || i >= this.pages) return Promise.resolve(null);
    const p = this.cache.get(i) ?? (this.book.kind === 'images' ? this.picture(i) : this.webPage(i));
    this.cache.delete(i);
    this.cache.set(i, p);
    // Phones have less memory.
    while (this.cache.size > (droid ? 5 : 12)) this.cache.delete(this.cache.keys().next().value);
    return p;
  }

  async picture(i) {
    const img = el('img', { alt: pageName(i), draggable: false, src: bookUrl(this.book.entry.id, this.book.spine[i].href) });
    try { await (img.decode ? img.decode() : new Promise((done, bad) => { img.onload = done; img.onerror = bad; })); } catch { return { node: el('div', { className: 'broken' }, t("This page can't be shown.")), w: 700, h: 1000 }; }
    const boxes = this.book.edits?.boxes[this.book.spine[i].href];
    return { node: boxes ? await shown(written(img, boxes), img.alt) : img, w: img.naturalWidth || 700, h: img.naturalHeight || 1000 };
  }

  /** Pages that look different now: one, or all. */
  redraw(i) {
    if (i == null) this.cache.clear(); else this.cache.delete(i);
    return this.draw(true);
  }

  /** Which page is at a point in the window, and where on it (0 to 1). */
  spot(x, y) {
    const pages = [...this.host.querySelectorAll('.page')].map((node, n) => ({ r: node.getBoundingClientRect(), i: (this.leftward ? [...this.shown].reverse() : this.shown)[n] }));
    const p = pages.find(({ r }) => x >= r.left && x <= r.right && y >= r.top && y <= r.bottom);
    return p && { ...p, x: (x - p.r.left) / p.r.width, y: (y - p.r.top) / p.r.height };
  }

  async webPage(i) {
    const d = await chapterDoc(this.book, i);
    const view = d.querySelector('meta[name=viewport]')?.getAttribute('content') ?? '';
    const n = (k) => parseFloat(view.match(new RegExp(k + '\\s*=\\s*([\\d.]+)'))?.[1]);
    const box = d.querySelector('svg')?.getAttribute('viewBox')?.trim().split(/[\s,]+/).map(Number);
    const w = n('width') || box?.[2] || 1200, h = n('height') || box?.[3] || 1600;
    const src = bookUrl(this.book.entry.id, this.book.spine[i].href) + (d.contentType === 'text/html' ? '?html' : '');
    // A frame that is moved loads again, so it's only made when it's shown.
    const make = () => {
      const f = el('iframe', { sandbox: LOCK, title: pageName(i), tabIndex: -1, src });
      f.style.cssText = `width:${w}px;height:${h}px;transform-origin:0 0;background:#fff`;
      f.onload = () => {
        const doc = f.contentDocument;
        const st = doc.createElementNS(XHTML, 'style');
        st.textContent = 'html, body { margin: 0 !important; overflow: hidden !important; }';
        (doc.head ?? doc.documentElement).appendChild(st);
        tame(doc, this.hooks);
        let busy = false;
        doc.addEventListener('wheel', (e) => this.roll(e, true), { passive: false });
        doc.addEventListener('pointerdown', () => { busy = this.hooks.press(); });
        doc.addEventListener('click', (e) => {
          const link = linkAt(e, doc), r = f.getBoundingClientRect();
          if (this.from?.far) return e.preventDefault();
          if (link) this.hooks.link(link); else if (!busy) this.tap(r.left + (e.clientX / w) * r.width, r.top + (e.clientY / h) * r.height);
        });
        const on = (t, type, f, o) => t.addEventListener(type, f, o);
        if (droid) this.fingers(doc, on); else this.pull(doc, doc.documentElement, on);
      };
      return f;
    };
    return { make, w, h };
  }

  /** Whether page i is shown together with the one after it. */
  async pairs(i) {
    const s = this.settings.columns;
    if (i < 0 || i + 1 >= this.pages || s === '1' || (s === 'auto' && this.host.clientWidth < this.host.clientHeight * 1.05)) return false;
    const a = this.book.spine[i].spread, b = this.book.spine[i + 1].spread;
    const [one, two] = this.book.rtl ? ['right', 'left'] : ['left', 'right'];
    if (a || b) return (a ?? one) === one && (b ?? two) === two;
    if (i === 0) return false;
    const [x, y] = await Promise.all([this.get(i), this.get(i + 1)]);
    return x.w < x.h && y.w < y.h;
  }

  async go(place) {
    const i = Math.max(0, Math.min(this.pages - 1, place.chapter));
    // From the contents or the slider: the cover is alone, then 2 and 3, 4 and 5.
    this.chapter = !place.exact && i % 2 === 0 && (await this.pairs(i - 1)) ? i - 1 : i;
    await this.draw(!!place.quiet);
  }

  async draw(quiet) {
    const token = (this.token = {}), i = this.chapter, two = await this.pairs(i);
    const got = (await Promise.all([this.get(i), two ? this.get(i + 1) : null])).filter(Boolean);
    if (token !== this.token || !this.host.clientWidth) return;
    this.shown = two ? [i, i + 1] : [i];
    const { fit, zoom = 1 } = this.settings, tall = fit === 'width', { host } = this;
    // Where its middle is, to stay there.
    const x = (host.scrollLeft + host.clientWidth / 2) / host.scrollWidth, y = host.scrollTop ? (host.scrollTop + host.clientHeight / 2) / host.scrollHeight : 0;
    host.style.overflow = '';
    host.classList.toggle('tall', tall);
    const W = host.clientWidth, H = host.clientHeight, high = got[0].h;
    // Both as high as the first.
    const widths = got.map((p) => (p.w / p.h) * high);
    const total = widths.reduce((a, b) => a + b);
    // The scroll bar takes its part.
    const BAR = droid ? 0 : 12, a = W / total, b = H / high;
    let k = tall ? a : fit === 'height' ? (total * b > W + 1 ? (H - BAR) / high : b) : fit !== 'cover' ? Math.min(a, b) : a > b ? (W - BAR) / total : b > a ? (H - BAR) / high : a;
    k *= zoom;
    const wider = total * k > W + 1, longer = high * k > H + 1;
    if (!tall || wider) host.style.overflow = `${wider ? 'auto' : 'hidden'} ${tall ? 'scroll' : longer ? 'auto' : 'hidden'}`;
    host.classList.toggle('grab', wider || longer);
    const nodes = got.map((p, n) => {
      const w = widths[n] * k, h = high * k, node = p.node ?? p.make();
      if (p.make) node.style.transform = `scale(${w / p.w}, ${h / p.h})`;
      const box = el('div', { className: 'page' }, node);
      box.style.cssText = `width:${w}px;height:${h}px`;
      return box;
    });
    this.host.replaceChildren(el('div', { className: `spread ${this.settings.light}` }, this.leftward ? nodes.reverse() : nodes));
    host.scrollLeft = quiet ? x * host.scrollWidth - host.clientWidth / 2 : this.leftward ? host.scrollWidth : 0;
    host.scrollTop = quiet && y ? y * host.scrollHeight - host.clientHeight / 2 : 0;
    // The same page again stays as near as it was.
    const { k: near, x: nx, y: ny } = this.near;
    if (quiet) this.put(near, nx, ny); else this.put(1, 0, 0);
    this.hooks.moved(quiet);
    for (const n of droid ? [1, 2] : [1, 2, 3, 4]) this.get(i + (two ? 1 : 0) + n);
    for (const n of droid ? [1] : [1, 2]) this.get(i - n);
  }

  async turn(d) {
    const to = d > 0 ? this.shown.at(-1) + 1 : this.chapter - 1;
    if (this.busy || !this.shown.length) return;
    if (to < 0 || to >= this.pages) return this.hooks.edge(d);
    this.busy = true;
    try { await this.go({ chapter: d < 0 && (await this.pairs(to - 1)) ? to - 1 : to, exact: true }); } finally { this.busy = false; }
  }

  get atEnd() { return this.shown.at(-1) === this.pages - 1; }
  get progress() { return this.atEnd ? 1 : this.chapter / this.pages; }
  goProgress(p) { return this.go({ chapter: Math.min(this.pages - 1, Math.floor(p * this.pages)) }); }
  async apply(settings) { this.settings = settings; await this.draw(true); }
  mark() {}
  selection() { return null; }
  unselect() {}
  idPage() { return 0; }
  /** Kept with a bookmark, so always English. */
  snippet() { return `Page ${this.chapter + 1}`; }
}
