// Reading aloud in the open book: the bar, the sentence that is marked, and which chapter comes next. Shorui's
// window does the reading (src/app/aloud_bar.rs), with the voices Windows has. Android doesn't have it yet.

import { closePopup, el, iconButton, menu, say, t, tell, withKey } from './lib.js';
import { chapterDoc, plain, textOf } from './view.js';

/** What is read: the book, its view, the bar, the chapter and its text. */
let now = null, runs = 0;
const ask = (act, more) => tell('aloud', { act, ...more });

export const reading = () => !!now;

/** Starts at the selection or the page you see. While it reads: pause, or go on. */
export function toggle(book, view, bar, fresh) {
  if (now) return ask('toggle');
  begin(book, view, bar, fresh);
}

export function begin(book, view, bar, fresh) {
  stop();
  const sel = view.selection(), flow = book.kind === 'flow';
  now = { book, view, bar, fresh, flow, chapter: view.chapter, run: ++runs };
  const from = !sel ? { chapter: view.chapter, at: flow ? view.offset : 0 } : flow ? { chapter: sel.chapter, at: sel.start } : { chapter: sel.from[0], at: sel.from[1] };
  view.unselect();
  return send(now, { ...from, first: true });
}

/** Ends it, whatever it was at. */
export function stop() {
  if (!now) return;
  ask('stop');
  over();
}

function over() {
  const { view, bar, fresh } = now;
  now = null;
  view.speaks(null);
  bar.hidden = true;
  bar.replaceChildren();
  fresh();
}

/** A chapter for the window to read. For a PDF it is a page, whose paragraphs show only in where its letters are. */
async function send(n, { chapter, at = 0, last = false, quiet = false, first = false }) {
  let what;
  try {
    if (n.flow) {
      const p = plain(chapter === n.view.chapter && n.view.text ? n.view.text : textOf(await chapterDoc(n.book, chapter)));
      n.place = p.place;
      what = { text: p.s, breaks: p.starts, at: p.index(at) };
    } else {
      const p = await n.view.text(chapter);
      n.place = (i) => i;
      what = { text: p.chars.join(''), boxes: p.boxes, at };
    }
  } catch (e) {
    if (now === n) { stop(); say(e.message); }
    return;
  }
  if (now !== n) return;
  n.chapter = chapter;
  ask('read', { ...what, last, quiet, first, run: n.run, lang: n.book.entry.language || '' });
}

/** News from the window. */
export function heard(e) {
  const n = now;
  if (!n || (e.run ?? n.run) !== n.run) return;
  if (e.more) {
    const to = n.chapter + e.more;
    // Before the beginning, the first sentence begins again.
    if (to < 0) return send(n, { chapter: 0, quiet: e.quiet });
    if (n.chapter < n.view.main && to < n.view.main) return send(n, { chapter: to, last: e.more < 0, quiet: e.quiet });
    const { spoke } = n;
    stop();
    if (!spoke) say(t('There is no text to read aloud.'));
    return;
  }
  if (e.state === 'off') return over();
  const was = n.mark, { view } = n;
  if (e.from != null) {
    n.spoke = true;
    n.mark = { chapter: n.chapter, start: n.place(e.from), end: n.place(e.to - 1) + 1 };
    if (was?.chapter !== n.mark.chapter || was.start !== n.mark.start) {
      // Who looks at something else meanwhile stays there.
      const follow = !was || view.sees(was);
      view.speaks(n.mark);
      if (follow && !view.sees(n.mark)) view.follow(n.mark);
    }
  }
  bar(n, e);
}

function bar(n, e) {
  const on = e.state === 'playing', can = e.from != null && !e.voiceless, short = (v) => v.replace(/^Microsoft /, '');
  const pick = (all, name, act) => (x) => { const r = x.currentTarget.getBoundingClientRect(); menu(r.left, r.top - 8 - 36 * Math.min(all.length, 12), all.map((v) => ({ name: name(v), on: v === e[act], do: () => ask(act, { [act]: v }) }))); };
  const times = (s) => s + '×';
  // The keyboard stays where it was: the bar is made again with every sentence.
  const had = [...n.bar.children].indexOf(document.activeElement);
  n.bar.replaceChildren(
    iconButton('before', t('Previous sentence'), () => ask('step', { by: -1 }), { disabled: !can }),
    iconButton(on ? 'pause' : 'play', withKey(on ? t('Pause') : t('Go on reading aloud'), 'Ctrl+Shift+U'), () => ask('toggle'), { disabled: !can }),
    iconButton('after', t('Next sentence'), () => ask('step', { by: 1 }), { disabled: !can }),
    el('button', { className: 'plain', title: t('Speed||of reading aloud'), onclick: pick(e.speeds, times, 'speed') }, times(e.speed)),
    e.voice ? el('button', { className: 'plain', title: t('Voice||that reads aloud'), onclick: pick(e.voices, short, 'voice') }, short(e.voice)) : '',
    el('button', { className: 'line', title: e.note ?? '', onclick: () => n.mark && n.view.follow(n.mark) }, e.note ?? (n.flow ? n.view.snippetOf(n.mark) : '')),
    e.voiceless ? el('button', { onclick: () => ask('windows') }, t("Windows' settings")) : '',
    iconButton('close', t('Stop reading aloud'), () => { closePopup(); stop(); }));
  n.bar.hidden = false;
  if (had >= 0) n.bar.children[had]?.focus();
  n.fresh();
}
