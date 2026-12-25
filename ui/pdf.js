// Shows a PDF: its pages below each other, as pictures from src/books/pdf.rs, with their text beside
// them for selecting. Places on a page are in points from its top left corner.

import { api, closePopup, droid, el, pageName } from './lib.js';

const GAP = 10;
/** Dots per point of the first picture of a page. Closer up, what is in sight gets a sharper one. */
const DOTS = droid ? 2.6e6 : 5e6;
const now = () => performance.now();
const clamp = (v, a, b) => Math.max(a, Math.min(b, v));

/** What belongs together when a word is picked: Latin letters and digits, kanji, kana. */
function kindOf(c) {
  const n = c.codePointAt(0);
  if (n >= 0x3041 && n <= 0x309f) return 'hiragana';
  if ((n >= 0x30a0 && n <= 0x30ff) || (n >= 0xff66 && n <= 0xff9f)) return 'katakana';
  if ((n >= 0x3400 && n <= 0x9fff) || (n >= 0xf900 && n <= 0xfaff) || n === 0x3005 || (n >= 0x20000 && n < 0x32000)) return 'kanji';
  if (n < 0x21 || n === 0xa0 || (n >= 0x2000 && n <= 0x200b) || (n >= 0x3000 && n <= 0x303f) || n >= 0xfffe) return '';
  if (n < 0x80) return /[A-Za-z0-9_'-]/.test(c) ? 'word' : '';
  return (n >= 0x2010 && n <= 0x2bff && n !== 0x2019) || (n >= 0xff01 && n <= 0xff0f) ? '' : 'word';
}

/** One box per line of letters. Lines can run down the page, too. */
export function lines(boxes) {
  const out = [];
  let down = null;
  for (const b of boxes) {
    const w = b[2] - b[0], h = b[3] - b[1];
    if (w <= 0 || h <= 0) continue;
    const c = out[out.length - 1];
    if (c) {
      const over = Math.min(c[3], b[3]) - Math.max(c[1], b[1]), side = Math.min(c[2], b[2]) - Math.max(c[0], b[0]);
      const high = Math.min(c[3] - c[1], h), wide = Math.min(c[2] - c[0], w);
      const across = down !== true && over > 0.5 * high && b[0] >= c[0] - high;
      const below = !across && down !== false && side > 0.7 * wide && -over < 0.6 * wide;
      if (across || below) {
        down = below;
        c[0] = Math.min(c[0], b[0]); c[1] = Math.min(c[1], b[1]); c[2] = Math.max(c[2], b[2]); c[3] = Math.max(c[3], b[3]);
        continue;
      }
    }
    down = null;
    out.push(b.slice());
  }
  return out;
}

const before = (a, b) => a[0] < b[0] || (a[0] === b[0] && a[1] <= b[1]);
const inside = (r, x, y, by = 0) => x >= r[0] - by && x <= r[2] + by && y >= r[1] - by && y <= r[3] + by;

export class Sheets {
  constructor(host, book, settings, hooks) {
    Object.assign(this, { host, book, settings, hooks, chapter: 0, offset: 0, shown: [0], zoomed: 1, texts: new Map(), rev: [], places: [], live: new Map(), loading: 0, hit: null, tool: null });
    this.sizes = book.pdf.sizes;
    this.sheet = el('div', { className: 'sheets' });
    host.classList.add('pdf');
    host.replaceChildren(this.sheet);
    this.offs = [];
    this.on(host, 'scroll', () => this.scrolled());
    this.resized = new ResizeObserver(() => { if (this.W !== host.clientWidth || this.H !== host.clientHeight) this.relay(); });
    this.resized.observe(host);
    this.touch();
    if (!droid) this.mouse();
  }

  on(target, type, f, o) {
    target.addEventListener(type, f, o);
    this.offs.push(() => target.removeEventListener(type, f, o));
  }

  destroy() {
    this.gone = true;
    this.resized.disconnect();
    for (const f of this.offs) f();
    clearTimeout(this.settle);
    clearTimeout(this.hold);
    clearTimeout(this.waiting);
    this.host.classList.remove('pdf', 'drawing');
    this.host.replaceChildren();
  }

  // ---- what the reader asks of every view

  get pages() { return this.sizes.length; }
  get page() { return this.chapter; }
  get leftward() { return false; }
  get vertical() { return false; }
  get atEnd() { const h = this.host; return h.scrollTop + h.clientHeight >= h.scrollHeight - 4; }
  get progress() { return this.atEnd ? 1 : clamp((this.chapter + this.offset / 1000) / this.pages, 0, 0.999); }
  goProgress(p) { const at = p * this.pages, i = Math.min(this.pages - 1, Math.floor(at)); return this.go({ chapter: i, offset: p >= 1 ? 1000 : Math.round((at - i) * 1000) }); }
  mark() {}
  idPage() { return 0; }
  /** Kept with a bookmark, so always English. */
  snippet() { return `Page ${this.shown[0] + 1}`; }

  /** offset: how far down the page, in thousandths. */
  async go({ chapter, offset = 0, quiet }) {
    if (!this.places.length) this.lay();
    const i = clamp(chapter, 0, this.pages - 1), p = this.places[i];
    this.quiet = !!quiet;
    this.host.scrollTop = p.y - (offset ? 0 : GAP / 2) + (offset / 1000) * p.h;
    this.scrolled(true);
  }

  turn(d) {
    if (d > 0 && this.atEnd) return this.hooks.edge(d);
    this.host.scrollBy({ top: d * this.host.clientHeight * 0.9, behavior: 'smooth' });
  }

  along(d, by) { this.host.scrollBy({ top: d * by, behavior: 'smooth' }); return !(d > 0 && this.atEnd); }

  async apply(settings) {
    const paper = this.settings.light !== settings.light, close = this.settings.zoom !== settings.zoom;
    const fit = this.settings.fit !== settings.fit || this.settings.columns !== settings.columns;
    this.settings = settings;
    if (paper) this.refresh();
    if (fit) this.zoomed = 1;
    if (close && !droid) return this.closer(settings.zoom, this.host.clientWidth / 2, this.host.clientHeight / 2);
    this.relay();
  }

  // ---- where the pages are

  lay() {
    const { host, sizes } = this, W = (this.W = host.clientWidth), H = (this.H = host.clientHeight);
    if (!W || !H) return;
    // By touch a page is cropped as a whole: one finger is for the frame then.
    const two = this.settings.columns === '2', whole = droid ? !!this.tool?.crop : this.settings.fit === 'page', k = this.zoomed;
    this.places = [];
    let y = GAP / 2, wide = W;
    for (let i = 0; i < sizes.length;) {
      // With two side by side, the first stands alone, as in a book.
      const row = two && i > 0 && i + 1 < sizes.length ? [i, i + 1] : [i];
      const all = row.reduce((a, n) => a + sizes[n][0], 0) * (two && row.length === 1 ? 2 : 1), tall = Math.max(...row.map((n) => sizes[n][1]));
      const gaps = (row.length - 1) * GAP;
      let s = (W - gaps) / all;
      if (whole) s = Math.min(s, (H - GAP) / tall);
      s *= k;
      const full = row.reduce((a, n) => a + sizes[n][0], 0) * s + gaps;
      let x = Math.max(0, (W - full) / 2);
      for (const n of row) {
        this.places.push({ x, y: y + ((tall - sizes[n][1]) * s) / 2, w: sizes[n][0] * s, h: sizes[n][1] * s, s });
        x += sizes[n][0] * s + gaps;
      }
      wide = Math.max(wide, full);
      y += tall * s + GAP;
      i += row.length;
    }
    this.sheet.style.width = wide + 'px';
    this.sheet.style.height = Math.max(H, y - GAP / 2) + 'px';
    for (const [i, l] of this.live) this.put(i, l);
    this.tool?.crop?.show();
  }

  /** Lays the pages out again, with what is at (x, y) in the window staying there. */
  relay(x = 0, y = 0) {
    if (this.gone || !this.host.clientWidth) return;
    const { host } = this, at = this.places.length && this.spot(x, y);
    this.lay();
    if (at) {
      const p = this.places[Math.min(at.page, this.pages - 1)];
      host.scrollLeft = p.x + at.x * p.s - x;
      host.scrollTop = p.y + at.y * p.s - y;
    }
    this.scrolled(true);
  }

  /** The page nearest to a place in the window, and where on it, in points. `seen`: the state of the pages it is
   * for. What is begun there stays on that page, whatever happens to the pages meanwhile. */
  spot(x, y) {
    const X = x + this.host.scrollLeft, Y = y + this.host.scrollTop;
    let best = 0, far = Infinity;
    for (let i = Math.max(0, this.first(Y) - 2); i < this.pages; i++) {
      const p = this.places[i], d = Math.hypot(Math.max(p.x - X, 0, X - p.x - p.w), Math.max(p.y - Y, 0, Y - p.y - p.h));
      if (d < far) { best = i; far = d; }
      if (p.y > Y && d > far) break;
    }
    const p = this.places[best];
    return { page: best, x: (X - p.x) / p.s, y: (Y - p.y) / p.s, on: far === 0, seen: this.book.pdf.seen };
  }

  /** The first page that ends below this height. */
  first(y) {
    let a = 0, b = this.places.length - 1;
    while (a < b) { const m = (a + b) >> 1; if (this.places[m].y + this.places[m].h < y) a = m + 1; else b = m; }
    return a;
  }

  seen(more = 0) {
    const t = this.host.scrollTop, out = [];
    for (let i = Math.max(0, this.first(t - more) - 1); i < this.pages && this.places[i].y < t + this.H + more; i++) if (this.places[i].y + this.places[i].h > t - more) out.push(i);
    return out;
  }

  scrolled(quiet) {
    if (this.gone || !this.places.length || this.pinching) return;
    const t = this.host.scrollTop, mid = t + this.H * 0.4, seen = this.seen();
    const here = seen.find((i) => this.places[i].y + this.places[i].h > mid) ?? seen[0] ?? 0, top = this.first(t + 1), p = this.places[top];
    this.shown = [here];
    // Your place is what is at the top of the window.
    this.chapter = top;
    this.offset = clamp(Math.round(((t - p.y) / p.h) * 1000), 0, 999);
    this.paint();
    clearTimeout(this.settle);
    this.settle = setTimeout(() => { this.sharpen(); this.hooks.still?.(); }, 140);
    this.hooks.moved(this.quiet || quiet === true);
    this.quiet = false;
  }

  // ---- pictures

  get night() { return this.settings.light === 'invert'; }
  url(i, scale, part = '') { return `/page/${this.book.entry.id}/${i}/${scale.toFixed(4)}${part}?${this.rev[i] ?? 0}${this.night ? 'night' : ''}`; }

  put(i, l) {
    const p = this.places[i];
    if (p) l.box.style.cssText = `left:${p.x}px;top:${p.y}px;width:${p.w}px;height:${p.h}px`;
    l.over.setAttribute('viewBox', `0 0 ${this.sizes[i][0]} ${this.sizes[i][1]}`);
  }

  paint() {
    const near = this.seen(this.H), want = new Set(near);
    for (const [i, l] of this.live) if (!want.has(i)) { l.box.remove(); this.live.delete(i); }
    for (const i of near) {
      if (this.live.has(i)) continue;
      const over = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
      over.setAttribute('preserveAspectRatio', 'none');
      const l = { box: el('div', { className: 'leaf', role: 'img', 'aria-label': pageName(i) }), over, has: 0 };
      l.box.append(over);
      this.live.set(i, l);
      this.put(i, l);
      this.sheet.append(l.box);
      this.draw(i);
    }
    this.load();
  }

  /** The nearest pages first, two at a time. */
  load() {
    const mid = this.host.scrollTop + this.H / 2;
    const todo = [...this.live].filter(([i, l]) => !l.busy && l.stale !== false).map(([i, l]) => ({ i, l, far: Math.abs(this.places[i].y + this.places[i].h / 2 - mid) })).sort((a, b) => a.far - b.far);
    for (const { i, l } of todo) {
      if (this.loading >= 2) return;
      const [w, h] = this.sizes[i], fits = (this.places[i].s / this.zoomed) * (window.devicePixelRatio || 1);
      const scale = Math.min(fits * (droid ? 1 : Math.max(1, Math.min(2, this.zoomed))), Math.sqrt(DOTS / (w * h)));
      const img = new Image(), url = this.url(i, scale);
      this.loading++;
      l.busy = true;
      const done = (ok) => {
        this.loading--;
        l.busy = false;
        // Changed while it was drawn: once more.
        l.stale = url !== this.url(i, scale);
        if (this.gone) return;
        if (ok) {
          l.img?.remove();
          l.img = img;
          l.has = scale;
          l.box.insertBefore(img, l.box.firstChild);
        } else l.box.classList.add('broken-page');
        this.load();
        this.sharpen();
      };
      img.onload = () => done(true);
      img.onerror = () => done(false);
      img.draggable = false;
      img.alt = '';
      img.src = url;
    }
  }

  /** When the pages are closer than their pictures are good for, what is in sight is drawn again. */
  sharpen() {
    if (this.gone || this.pinching || !this.places.length) return;
    const dpr = window.devicePixelRatio || 1, { scrollLeft: X, scrollTop: Y } = this.host;
    for (const [i, l] of this.live) {
      const p = this.places[i], s = p.s * dpr;
      const x0 = Math.max(0, X - p.x), y0 = Math.max(0, Y - p.y), x1 = Math.min(p.w, X + this.W - p.x), y1 = Math.min(p.h, Y + this.H - p.y);
      if (!l.has || s < l.has * 1.15 || x1 - x0 < 2 || y1 - y0 < 2) { if (s < l.has * 1.15) { l.part?.remove(); l.part = null; l.partOf = ''; } continue; }
      const r = [x0 * dpr, y0 * dpr, (x1 - x0) * dpr, (y1 - y0) * dpr].map(Math.floor), url = this.url(i, s, '/' + r.join('/'));
      if (l.partOf === url) continue;
      l.partOf = url;
      const img = new Image();
      img.alt = '';
      img.draggable = false;
      img.className = 'part-of';
      img.style.cssText = `left:${(r[0] / dpr / p.w) * 100}%;top:${(r[1] / dpr / p.h) * 100}%;width:${(r[2] / dpr / p.w) * 100}%;height:${(r[3] / dpr / p.h) * 100}%`;
      img.onload = () => { if (l.partOf !== url) return; l.part?.remove(); l.part = img; l.box.insertBefore(img, l.over); };
      img.src = url;
    }
  }

  /** Draws pages anew: all, or some. */
  refresh(some) {
    for (const i of some ?? this.sizes.keys()) {
      this.rev[i] = (this.rev[i] ?? 0) + 1;
      this.texts.delete(i);
      const l = this.live.get(i);
      if (l) { l.stale = true; l.partOf = ''; l.part?.remove(); l.part = null; }
    }
    this.load();
  }

  /** After a change (src/books/pdf.rs, `state`). */
  changed(v) {
    this.unselect();
    this.hit = null;
    if (v.sizes) {
      this.sizes = v.sizes;
      this.tool?.crop?.forget();
      for (const l of this.live.values()) l.box.remove();
      this.live.clear();
      this.refresh();
      this.relay();
    } else this.refresh(v.pages);
  }

  // ---- text

  text(i) {
    if (!this.texts.has(i)) {
      const p = api('pdf-text', { id: this.book.entry.id, page: i }).then((t) => {
        const r = (a) => a.map((n) => n / 10), boxes = [];
        for (let n = 0; n < t.boxes.length; n += 4) boxes.push(r(t.boxes.slice(n, n + 4)));
        const all = (l) => l.map((x) => ({ ...x, at: r(x.at) }));
        return { chars: Array.from(t.text), boxes, marks: t.marks.map(r), notes: all(t.notes), links: all(t.links) };
      });
      // A scanned page may have its text a little later.
      p.then((t) => { if (!t.chars.length) setTimeout(() => this.texts.delete(i), 4000); }, () => this.texts.delete(i));
      this.texts.set(i, p);
      if (this.texts.size > 60) this.texts.delete(this.texts.keys().next().value);
    }
    return this.texts.get(i);
  }

  /** The letter nearest to a place, or none if it's too far. */
  letter(t, x, y, most = Infinity) {
    let best = -1, far = most;
    for (let i = 0; i < t.boxes.length; i++) {
      const b = t.boxes[i];
      if (b[2] <= b[0] || b[3] <= b[1]) continue;
      const dx = Math.max(b[0] - x, 0, x - b[2]), dy = Math.max(b[1] - y, 0, y - b[3]), d = dx + dy * 3;
      if (d < far) { far = d; best = i; }
    }
    return best;
  }

  async word(at) {
    const t = await this.text(at.page);
    let i = this.letter(t, at.x, at.y, 14);
    if (i < 0) return null;
    if (!kindOf(t.chars[i])) { // between two words: the nearer one
      const off = (j) => (j < 0 || j >= t.chars.length || !kindOf(t.chars[j]) ? Infinity : Math.abs((t.boxes[j][0] + t.boxes[j][2]) / 2 - at.x));
      const l = off(i - 1), r = off(i + 1);
      if (l < Infinity || r < Infinity) i = l <= r ? i - 1 : i + 1;
    }
    const k = kindOf(t.chars[i]);
    let a = i, b = i;
    while (k && a > 0 && kindOf(t.chars[a - 1]) === k) a--;
    while (k && b + 1 < t.chars.length && kindOf(t.chars[b + 1]) === k) b++;
    return { from: [at.page, a], to: [at.page, b] };
  }

  /** Selects from `fixed` (one place, or a whole word) to where the finger is. */
  async reach(fixed, at) {
    const t = await this.text(at.page), i = this.letter(t, at.x, at.y);
    if (i < 0 || this.gone) return;
    const here = [at.page, i];
    this.sel = { from: before(here, fixed.from) ? here : fixed.from, to: before(fixed.to, here) ? here : fixed.to };
    this.drawAll();
  }

  selection() {
    const s = this.sel;
    return s && this.selText ? { ...s, text: this.selText } : null;
  }

  async readSelection() {
    const { from, to } = this.sel ?? {};
    if (!from) return null;
    let out = '';
    for (let p = from[0]; p <= to[0]; p++) {
      const t = await this.text(p);
      out += t.chars.slice(p === from[0] ? from[1] : 0, p === to[0] ? to[1] + 1 : undefined).filter((c) => c !== '￾' && c !== '￿').join('') + (p < to[0] ? '\n' : '');
    }
    this.selText = out.replace(/\r\n?/g, '\n');
    return this.selection();
  }

  unselect() {
    if (!this.sel) return;
    this.sel = null;
    this.selText = '';
    this.drawAll();
  }

  /** Where the selection is in the window, for the bar above it. */
  async place() {
    const { from, to } = this.sel, t = await this.text(from[0]), p = this.places[from[0]], b = lines(t.boxes.slice(from[1], from[0] === to[0] ? to[1] + 1 : undefined))[0] ?? [0, 0, 0, 0];
    const h = this.host.getBoundingClientRect();
    return { x: h.left + p.x - this.host.scrollLeft + ((b[0] + b[2]) / 2) * p.s, y: Math.max(h.top + 60, h.top + p.y - this.host.scrollTop + b[1] * p.s) };
  }

  get main() { return this.pages; }

  /** The sentence that is read aloud: the page, and which of its letters. */
  speaks(mark) {
    this.aloud = mark;
    this.drawAll();
  }

  /** Where it is, from the top of all pages. Its text is there: it was just read. */
  linesOf(m) {
    const p = this.places[m.chapter], t = this.texts.get(m.chapter);
    return p && t?.boxes ? lines(t.boxes.slice(m.start, m.end)).map((b) => [p.y + b[1] * p.s, p.y + b[3] * p.s]) : [];
  }

  sees(m) {
    const all = this.linesOf(m), top = this.host.scrollTop;
    return !all.length || (all[0][0] >= top && all[all.length - 1][1] <= top + this.host.clientHeight);
  }

  follow(m) {
    const first = this.linesOf(m)[0];
    if (first) this.host.scrollTop = first[0] - this.host.clientHeight * 0.25;
  }

  drawAll() { for (const i of this.live.keys()) this.draw(i); }

  /** What lies over a page: the selection with its two ends, a place that was searched for, the pen. */
  async draw(i) {
    const l = this.live.get(i);
    if (!l) return;
    const me = (l.drawing = {}), { sel, hit } = this, out = [];
    const make = (tag, props) => { const e = document.createElementNS('http://www.w3.org/2000/svg', tag); for (const k of Object.keys(props)) e.setAttribute(k, props[k]); out.push(e); };
    const rect = (r, cls) => make('rect', { x: r[0], y: r[1], width: r[2] - r[0], height: r[3] - r[1], class: cls });
    if (hit?.page === i) for (const r of hit.rects) rect([r[0] - 1, r[1] - 1, r[2] + 1, r[3] + 1], 'hit');
    if (this.aloud?.chapter === i) {
      const { start, end } = this.aloud, t = await this.text(i).catch(() => null);
      if (!t || l.drawing !== me) return;
      for (const r of lines(t.boxes.slice(start, end))) rect(r, 'aloud');
    }
    if (sel && i >= sel.from[0] && i <= sel.to[0]) {
      const t = await this.text(i).catch(() => null);
      if (!t || l.drawing !== me) return;
      const all = lines(t.boxes.slice(i === sel.from[0] ? sel.from[1] : 0, i === sel.to[0] ? sel.to[1] + 1 : undefined));
      for (const r of all) rect(r, 'sel');
      const r = 9 / (this.places[i]?.s || 1);
      if (droid && all.length && i === sel.from[0]) make('circle', { cx: all[0][0], cy: all[0][3] + r, r, class: 'end' });
      if (droid && all.length && i === sel.to[0]) make('circle', { cx: all[all.length - 1][2], cy: all[all.length - 1][3] + r, r, class: 'end' });
    }
    if (this.ink?.page === i) make('polyline', { points: this.ink.points.map((p) => p.join(',')).join(' '), class: 'ink', stroke: `rgb(${this.tool?.color})`, 'stroke-width': this.tool?.width ?? 2 });
    while (l.over.firstChild) l.over.removeChild(l.over.firstChild);
    for (const e of out) l.over.appendChild(e);
  }

  // ---- fingers

  local(t) { const r = this.host.getBoundingClientRect(); return [t.clientX - r.left, t.clientY - r.top]; }

  /** Which end of the selection is under a finger. */
  async grip(x, y) {
    if (!this.sel) return null;
    const { from, to } = this.sel;
    let best = null, far = 34;
    for (const [end, place] of [['from', from], ['to', to]]) {
      const t = await this.text(place[0]), b = t.boxes[place[1]], p = this.places[place[0]];
      if (!b) continue;
      const X = p.x + (end === 'from' ? b[0] : b[2]) * p.s - this.host.scrollLeft, Y = p.y + b[3] * p.s + 9 - this.host.scrollTop, d = Math.hypot(X - x, Y - y);
      if (d < far) { far = d; best = end; }
    }
    return best;
  }

  touch() {
    const { host } = this;
    let start = null, mode = '', fixed = null, pinch = null;
    const two = (e) => { const [a, b] = [...e.touches].map((t) => this.local(t)); return { x: (a[0] + b[0]) / 2, y: (a[1] + b[1]) / 2, d: Math.hypot(a[0] - b[0], a[1] - b[1]) || 1 }; };
    this.on(host, 'touchstart', (e) => {
      clearTimeout(this.hold);
      if (e.touches.length === 2) {
        mode = 'pinch';
        if (this.ink) { this.ink = null; this.drawAll(); } // it was meant as a pinch
        this.tool?.crop?.drop(true);
        pinch = { ...two(e), k: 1 };
        this.pinching = true;
        return;
      }
      if (e.touches.length > 2) return;
      const [x, y] = this.local(e.touches[0]);
      start = { x, y, at: now(), closed: closePopup() };
      mode = '';
      if (this.tool?.crop) { mode = 'crop'; return this.tool.crop.grab(x, y, 24); }
      if (this.tool?.draws) { mode = 'ink'; return this.inkDown(x, y); }
      const s = start;
      if (this.sel) this.grip(x, y).then((end) => {
        if (end && start === s && !mode) { mode = 'select'; s.grip = true; fixed = end === 'from' ? { from: this.sel.to, to: this.sel.to } : { from: this.sel.from, to: this.sel.from }; clearTimeout(this.hold); }
      });
      this.hold = setTimeout(async () => {
        if (start !== s || mode || this.tool) return;
        const w = await this.word(this.spot(x, y)).catch(() => null);
        if (start !== s || mode) return;
        if (!w) { mode = 'held'; return this.hooks.held?.(this.spot(x, y), x, y); }
        mode = 'select';
        fixed = w;
        this.sel = w;
        this.drawAll();
      }, 380);
    }, { passive: true });
    this.on(host, 'touchmove', (e) => {
      if (mode === 'pinch') {
        if (e.cancelable) e.preventDefault();
        if (e.touches.length < 2) return;
        const t = two(e), most = 8 / this.zoomed, least = 1 / this.zoomed;
        pinch.k = clamp(t.d / pinch.d, least * 0.85, most);
        pinch.dx = t.x - pinch.x;
        pinch.dy = t.y - pinch.y;
        this.sheet.style.transformOrigin = `${pinch.x + host.scrollLeft}px ${pinch.y + host.scrollTop}px`;
        this.sheet.style.transform = `translate(${pinch.dx}px, ${pinch.dy}px) scale(${pinch.k})`;
        return;
      }
      if (!start || e.touches.length !== 1) return;
      const [x, y] = this.local(e.touches[0]);
      if (mode === 'crop') { if (e.cancelable) e.preventDefault(); return this.tool?.crop?.drag(x, y); }
      if (mode === 'ink') { if (e.cancelable) e.preventDefault(); return this.inkMove(x, y); }
      if (mode === 'select') { if (e.cancelable) e.preventDefault(); start.far = true; return void this.reach(fixed, this.spot(x, y - (start.grip ? 24 : 0))); }
      if (Math.hypot(x - start.x, y - start.y) > 10) { clearTimeout(this.hold); start.far = true; }
    }, { passive: false });
    const end = (e) => {
      clearTimeout(this.hold);
      if (mode === 'pinch') {
        if (e.touches.length) return;
        this.pinching = false;
        mode = '';
        const { x, y, k, dx = 0, dy = 0 } = pinch;
        this.sheet.style.transform = '';
        return this.closer(this.zoomed * k, x, y, dx, dy);
      }
      const s = start;
      start = null;
      if (!s) return;
      if (mode === 'crop') { if (e.cancelable) e.preventDefault(); return this.tool?.crop?.drop(e.type === 'touchcancel'); }
      if (mode === 'ink') return this.inkUp();
      if (mode === 'select') return this.chosen();
      if (mode === 'held' || e.type === 'touchcancel' || s.far || now() - s.at > 360) return;
      if (e.cancelable) e.preventDefault(); // no click after it
      this.tapped(s.x, s.y, s.closed);
    };
    this.on(host, 'touchend', end, { passive: false });
    this.on(host, 'touchcancel', end);
  }

  /** k times as large as fitting, around a place in the window. */
  closer(k, x, y, dx = 0, dy = 0) {
    const { host } = this, at = this.spot(x, y);
    this.zoomed = clamp(k < 1.04 && droid ? 1 : k, droid ? 1 : 0.1, 8);
    this.lay();
    const p = this.places[at.page];
    host.scrollLeft = p.x + at.x * p.s - x - dx;
    host.scrollTop = p.y + at.y * p.s - y - dy;
    this.scrolled(true);
  }

  async chosen() {
    const s = await this.readSelection().catch(() => null);
    if (s && this.sel) this.hooks.chosen(s, await this.place());
  }

  /** A tap: on a link, a note or a mark, or nowhere. Twice is closer. */
  async tapped(x, y, closed) {
    const at = this.spot(x, y);
    if (this.tool) return at.on && this.tool.tap?.(at, x, y);
    if (this.sel) return this.unselect();
    if (closed) return;
    if (this.waiting) {
      this.waiting = clearTimeout(this.waiting);
      return this.closer(this.zoomed > 1.05 ? 1 : 2.5, x, y);
    }
    const t = at.on ? await this.text(at.page).catch(() => null) : null;
    if (t && this.hooks.touched(t, at, x, y)) return;
    if (droid) this.waiting = setTimeout(() => { this.waiting = 0; this.hooks.tap(this.host.getBoundingClientRect().left + this.W / 2); }, 230);
  }

  // ---- the mouse

  mouse() {
    const { host } = this;
    let from = null, fixed = null, mode = '', last = 0;
    this.on(host, 'wheel', (e) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      const [x, y] = this.local(e);
      this.closer(this.zoomed * Math.exp(-e.deltaY / 500), x, y);
      this.hooks.zoomed?.(this.zoomed);
    }, { passive: false });
    this.on(host, 'mousedown', async (e) => {
      if (e.button !== 0 || e.offsetX > host.clientWidth && e.target === host) return;
      e.preventDefault();
      const [x, y] = this.local(e), closed = closePopup();
      const me = (from = { x, y, closed, left: host.scrollLeft, top: host.scrollTop });
      fixed = null;
      mode = '';
      if (this.tool?.crop) { mode = 'crop'; return this.tool.crop.grab(x, y, 8); }
      if (this.tool?.draws) { mode = 'ink'; return this.inkDown(x, y); }
      const at = this.spot(x, y), t = await this.text(at.page).catch(() => null);
      if (from !== me) return;
      const i = t && at.on ? this.letter(t, at.x, at.y, 8) : -1;
      if (i >= 0) { mode = 'text'; fixed = { from: [at.page, i], to: [at.page, i] }; } else mode = 'pull';
    });
    this.on(window, 'mousemove', (e) => {
      const [x, y] = this.local(e);
      if (this.tool?.crop && (mode === 'crop' || !from)) this.tool.crop.point(x, y);
      if (!from) return;
      if (mode === 'crop') return this.tool?.crop?.drag(x, y);
      if (mode === 'ink') return this.inkMove(x, y);
      if (!from.far && Math.hypot(x - from.x, y - from.y) < 4) return;
      from.far = true;
      if (mode === 'text') this.reach(fixed, this.spot(x, y));
      else if (mode === 'pull') host.scrollTo(from.left - x + from.x, from.top - y + from.y);
    });
    this.on(window, 'mouseup', async () => {
      const f = from;
      from = null;
      if (!f) return;
      if (mode === 'crop') return this.tool?.crop?.drop();
      if (mode === 'ink') return this.inkUp();
      if (f.far) return mode === 'text' && this.chosen();
      if (now() - last < 350 && !this.tool) {
        last = 0;
        this.sel = await this.word(this.spot(f.x, f.y)).catch(() => null);
        this.drawAll();
        return this.sel && this.chosen();
      }
      last = now();
      this.tapped(f.x, f.y, f.closed);
    });
  }

  // ---- the pen

  setTool(t) {
    const was = this.tool;
    this.tool = t;
    this.unselect();
    this.host.classList.toggle('drawing', !!t?.draws || !!t?.crop);
    was?.crop?.end();
    this.host.style.cursor = '';
    // Laid out differently while a page is cropped.
    if (droid && (was?.crop || t?.crop)) {
      const { chapter, shown } = this;
      this.zoomed = 1;
      this.lay();
      this.go({ chapter: t?.crop ? shown[0] : chapter, quiet: true });
    }
  }

  inkDown(x, y) {
    const at = this.spot(x, y);
    this.ink = at.on ? { page: at.page, points: [[at.x, at.y]], seen: at.seen } : null;
  }

  inkMove(x, y) {
    if (!this.ink) return;
    const p = this.places[this.ink.page], [w, h] = this.sizes[this.ink.page], pts = this.ink.points, last = pts[pts.length - 1];
    const q = [clamp((x + this.host.scrollLeft - p.x) / p.s, 0, w), clamp((y + this.host.scrollTop - p.y) / p.s, 0, h)];
    if (Math.hypot(q[0] - last[0], q[1] - last[1]) * p.s < 2) return;
    pts.push(q);
    this.draw(this.ink.page);
  }

  /** The line stays on the screen until the page with it comes. */
  async inkUp() {
    const { ink } = this;
    if (!ink) return;
    // A dot.
    if (ink.points.length === 1) ink.points.push([ink.points[0][0] + 0.2, ink.points[0][1] + 0.2]);
    await this.tool?.drawn(ink);
    const l = this.live.get(ink.page), wait = () => { if (this.ink !== ink) return; if (l && (l.busy || l.stale)) setTimeout(wait, 60); else { this.ink = null; this.draw(ink.page); } };
    wait();
  }
}

/** Cropping leaves at least this much of a page each way: about 1 cm (LEAST in src/render.rs). */
const LEAST = 28.35;
const ALL = [true, true, true, true];

/** The frame for cropping, over a page. The same rules as in src/crop.rs. */
export class Frame {
  /** `changed`: another page, or a frame where there was none, or none any more. */
  constructor(view, changed) {
    Object.assign(this, { view, changed, page: -1, sides: null, held: null });
    this.dim = el('i');
    this.edge = el('div', { className: 'frame' }, Array.from({ length: 8 }, () => el('b')));
    this.box = el('div', { className: 'cropping', hidden: true }, el('div', {}, this.dim), this.edge);
    view.sheet.append(this.box);
  }

  end() { this.box.remove(); }

  /** The pages are others now, or lie another way. */
  forget() {
    this.held = null;
    this.set(-1, null);
  }

  set(page, sides) {
    const same = this.held || (page === this.page && !sides === !this.sides);
    this.page = page;
    this.sides = sides;
    this.show();
    if (!same) this.changed();
  }

  show() {
    const p = this.sides && this.view.places[this.page];
    this.box.hidden = !p;
    if (!p) return;
    const [l, t, r, b] = this.sides.map((n) => n * p.s);
    this.box.style.cssText = `left:${p.x}px;top:${p.y}px;width:${p.w}px;height:${p.h}px`;
    this.dim.style.cssText = this.edge.style.cssText = `left:${l}px;top:${t}px;width:${r - l}px;height:${b - t}px`;
  }

  /** What of the frame is at this place in the window: left, top, right, bottom, or all of them. Null: nothing. */
  at(x, y, reach) {
    const p = this.sides && this.view.places[this.page];
    if (!p) return null;
    const X = x + this.view.host.scrollLeft - p.x, Y = y + this.view.host.scrollTop - p.y, [l, t, r, b] = this.sides.map((n) => n * p.s);
    if (X < l - reach || X > r + reach || Y < t - reach || Y > b + reach) return null;
    // Of two that are close, the closer one. The middle of a small frame still moves all of it.
    const near = (a, z, v) => {
      const most = Math.min(reach, (z - a) / 3), from = Math.abs(v - a), to = Math.abs(v - z);
      return [from <= to && (v < a || from <= most), to < from && (v > z || to <= most)];
    };
    const [L, R] = near(l, r, X), [T, B] = near(t, b, Y);
    return L || T || R || B ? [L, T, R, B] : ALL;
  }

  grab(x, y, reach) {
    const parts = this.at(x, y, reach), before = this.sides && { page: this.page, sides: this.sides };
    if (parts) {
      this.held = { parts, x, y, sides: this.sides, before };
      return;
    }
    const at = this.view.spot(x, y);
    // From beside the page too: from its edge then.
    if (!at.on && !this.near(at, reach)) return;
    const [w, h] = this.view.sizes[at.page], X = clamp(at.x, 0, w), Y = clamp(at.y, 0, h);
    this.held = { parts: [false, false, true, true], x, y, sides: [X, Y, X, Y], page: at.page, before };
  }

  near(at, reach) {
    const [w, h] = this.view.sizes[at.page], by = reach / this.view.places[at.page].s;
    return at.x > -by && at.y > -by && at.x < w + by && at.y < h + by;
  }

  drag(x, y) {
    const d = this.held;
    if (!d) return;
    const page = d.page ?? this.page, { s } = this.view.places[page], [w, h] = this.view.sizes[page], f = d.sides, most = [w, h];
    let by = [(x - d.x) / s, (y - d.y) / s];
    // A finger that only trembles draws nothing.
    if (!d.moved && Math.hypot(x - d.x, y - d.y) < 4) return;
    d.moved = true;
    if (d.parts === ALL) by = [clamp(by[0], -f[0], w - f[2]), clamp(by[1], -f[1], h - f[3])];
    const n = f.map((v, k) => (d.parts[k] ? clamp(v + by[k % 2], 0, most[k % 2]) : v));
    this.set(page, [Math.min(n[0], n[2]), Math.min(n[1], n[3]), Math.max(n[0], n[2]), Math.max(n[1], n[3])]);
  }

  /** Lets go. A frame too small to crop to is none, and with `undo` nothing was meant. */
  drop(undo) {
    const d = this.held;
    if (!d?.moved) { this.held = null; return; }
    const [l, t, r, b] = this.sides;
    if (undo || r - l < LEAST || b - t < LEAST) this.set(d.before?.page ?? -1, d.before?.sides ?? null);
    this.held = null;
    // Only now: the bar must not change under a finger that is still drawing.
    this.changed();
  }

  /** The mouse is here. */
  point(x, y) {
    const [l, t, r, b] = this.held?.parts ?? this.at(x, y, 8) ?? [];
    this.view.host.style.cursor = l == null ? 'crosshair' : l && r ? 'move' : (l && t) || (r && b) ? 'nwse-resize' : (l && b) || (r && t) ? 'nesw-resize' : l || r ? 'ew-resize' : 'ns-resize';
  }
}

export { inside };
