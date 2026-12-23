// Changing the words of a book, and text over the pages of a comic (src/books/edit.rs).

import { el, t } from './lib.js';

/** Paragraphs and the like: what can be edited at once. */
export const BLOCKS = 'p, h1, h2, h3, h4, h5, h6, li, dt, dd, blockquote, td, th, figcaption, caption, pre, div, section, article';

/** The paragraph at an element of a page, as the engine finds it again. */
export function paragraph(target) {
  const e = target?.closest?.(BLOCKS);
  if (!e || e.querySelector(BLOCKS)) return null;
  const tag = e.localName;
  return { node: e, tag, n: [...e.ownerDocument.getElementsByTagNameNS('*', tag)].indexOf(e), old: e.textContent };
}

const KEPT = new Set(['b', 'strong', 'i', 'em', 'u', 's', 'del', 'ins', 'sup', 'sub', 'small', 'big', 'span', 'a', 'ruby', 'rb', 'rt', 'rp', 'code', 'tt', 'q', 'cite', 'mark', 'font', 'br']);
const ENTITIES = '<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd">';

function parse(inside, isXml) {
  if (isXml) {
    const names = 'xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:svg="http://www.w3.org/2000/svg"';
    const d = new DOMParser().parseFromString(`${ENTITIES}<html ${names}><body>${inside}</body></html>`, 'application/xhtml+xml');
    if (!d.querySelector('parsererror')) return d.body;
  }
  return new DOMParser().parseFromString(`<body>${inside}</body>`, 'text/html').body;
}

const text = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
const VOID = new Set(['br', 'img', 'hr', 'wbr', 'input', 'col', 'source', 'area', 'embed', 'track']);
const tagOf = (e) => (e.namespaceURI === 'http://www.w3.org/1999/xhtml' && !e.prefix ? e.localName : e.nodeName);
const opened = (e) => [...e.attributes].map((a) => ` ${a.name}="${text(a.value).replace(/"/g, '&quot;')}"`).join('');
const wrap = (tag, attributes, inside) => (VOID.has(tag) ? `<${tag}${attributes}/>` : `<${tag}${attributes}>${inside}</${tag}>`);

/** An element of the book, exactly as it was. */
const same = (n) => (n.nodeType === 3 || n.nodeType === 4 ? text(n.data) : n.nodeType !== 1 ? '' : wrap(tagOf(n), opened(n), [...n.childNodes].map(same).join('')));

/** A box to edit a paragraph in. Bold, italics, furigana and links stay what they are; pictures
 * and everything else is shown as a small block that can only be moved or deleted. */
export function editor(inside, isXml) {
  const from = new WeakMap();
  const copy = (n) => {
    if (n.nodeType === 3 || n.nodeType === 4) return document.createTextNode(n.data.replace(/\s*\n\s*/g, ' '));
    if (n.nodeType !== 1) return null;
    if (!KEPT.has(n.localName)) {
      const chip = el('span', { className: 'chip', contentEditable: 'false' }, n.localName === 'img' ? t('picture') : n.textContent.trim().slice(0, 24) || n.localName);
      from.set(chip, n);
      return chip;
    }
    const e = document.createElement(n.localName);
    from.set(e, n);
    e.append(...[...n.childNodes].map(copy).filter(Boolean));
    return e;
  };
  const box = el('div', { className: 'write', contentEditable: 'true', role: 'textbox', 'aria-multiline': 'true', 'aria-label': t('Paragraph'), spellcheck: false }, [...parse(inside, isXml).childNodes].map(copy).filter(Boolean));
  box.addEventListener('paste', (e) => { e.preventDefault(); document.execCommand('insertText', false, e.clipboardData.getData('text/plain').replace(/\s*\n\s*/g, ' ')); });
  box.addEventListener('drop', (e) => e.preventDefault());
  box.addEventListener('click', (e) => e.preventDefault());
  box.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (e.key === 'Enter' && !e.ctrlKey && !e.isComposing) { e.preventDefault(); document.execCommand('insertHTML', false, '<br>'); }
  });
  const out = (n) => {
    if (n.nodeType === 3) return text(n.data);
    if (n.nodeType !== 1) return '';
    const was = from.get(n), tag = n.localName;
    if (n.classList.contains('chip')) return was ? same(was) : '';
    const kids = [...n.childNodes].map(out).join('');
    // The browser's own additions: a new line, or a wrapper that means nothing.
    if (tag === 'div' || tag === 'p') return '<br/>' + kids;
    if (!KEPT.has(tag) || (!was && (tag === 'span' || tag === 'font'))) return kids;
    if (tag !== 'br' && !kids) return '';
    return wrap(tag, was ? opened(was) : '', kids);
  };
  const ended = /<br[^>]*>\s*$/i.test(inside);
  box.source = () => {
    const s = [...box.childNodes].map(out).join('').replace(/​/g, '');
    return ended ? s : s.replace(/(<br\/>\s*)+$/, '');
  };
  return box;
}

// ---- text over pictures ---------------------------------------------------------------------------

const FACE = '"Comic Neue", "Segoe UI", Roboto, "Yu Gothic UI", "Noto Sans CJK JP", sans-serif';
const font = (size) => `600 ${size}px ${FACE}`;
const WIDE = /[⺀-鿿가-힯豈-﫿＀-｠]/;

/** Breaks a text into lines of this width. Null if a word is too long for it. */
function lines(c, words, width) {
  const out = [];
  for (const part of words.split('\n')) {
    let line = '';
    for (const w of part.match(/[⺀-鿿가-힯豈-﫿＀-｠]|\s+|[^\s⺀-鿿가-힯豈-﫿＀-｠]+/g) ?? ['']) {
      if (line && c.measureText((line + w).trim()).width > width) {
        out.push(line.trim());
        line = '';
      }
      if (!line && !WIDE.test(w) && c.measureText(w.trim()).width > width) return null;
      line += w;
    }
    out.push(line.trim());
  }
  return out;
}

/** Draws the boxes on a page of this size. The text is as large as fits, times `scale`. */
export function paint(c, width, height, boxes) {
  for (const b of boxes) {
    const x = b.x * width, y = b.y * height, w = b.w * width, h = b.h * height;
    c.save();
    c.fillStyle = b.paper;
    const r = Math.min(w, h) * 0.18;
    c.beginPath();
    c.moveTo(x + r, y);
    c.arcTo(x + w, y, x + w, y + h, r);
    c.arcTo(x + w, y + h, x, y + h, r);
    c.arcTo(x, y + h, x, y, r);
    c.arcTo(x, y, x + w, y, r);
    c.fill();
    c.clip();
    const W = w * 0.92, H = h * 0.94;
    let low = 4, high = Math.max(6, Math.min(h, width / 12)), best = null;
    for (let i = 0; i < 14; i++) {
      const size = (low + high) / 2;
      c.font = font(size);
      const l = lines(c, b.text, W);
      if (l && l.length * size * 1.18 <= H) { best = { size, l }; low = size; } else high = size;
    }
    const size = (best?.size ?? 6) * (b.scale ?? 1);
    c.font = font(size);
    const l = lines(c, b.text, W) ?? b.text.split('\n');
    c.fillStyle = b.ink;
    c.textAlign = 'center';
    c.textBaseline = 'middle';
    l.forEach((line, i) => c.fillText(line, x + w / 2, y + h / 2 + (i - (l.length - 1) / 2) * size * 1.18));
    c.restore();
  }
}

/** The colour around the edge of a part of a picture, and one to write on it with. */
export function colours(c, b, width, height) {
  const x = Math.round(b.x * width), y = Math.round(b.y * height), w = Math.max(2, Math.round(b.w * width)), h = Math.max(2, Math.round(b.h * height));
  const { data } = c.getImageData(x, y, w, h), count = new Map();
  const add = (i, j) => {
    const at = (Math.min(h - 1, j) * w + Math.min(w - 1, i)) * 4, p = [data[at], data[at + 1], data[at + 2]], k = p.map((v) => v >> 4).join();
    const had = count.get(k) ?? { n: 0, p };
    had.n++;
    count.set(k, had);
  };
  for (let k = 0; k < 64; k++) {
    const i = Math.floor((k / 64) * w), j = Math.floor((k / 64) * h);
    add(i, 0);
    add(i, h - 1);
    add(0, j);
    add(w - 1, j);
  }
  const p = [...count.values()].sort((a, d) => d.n - a.n)[0].p;
  return { paper: `rgb(${p.join(', ')})`, ink: p[0] * 0.3 + p[1] * 0.59 + p[2] * 0.11 > 128 ? '#111' : '#fff' };
}
