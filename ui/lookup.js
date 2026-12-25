// "Look up" for a selected Japanese word: the card with what it means. Shorui's engine finds it in the downloaded
// dictionary (src/dictionary.rs), and the window has the same card for PDFs (src/app/lookup.rs). Not on Android yet.

import { api, closePopup, el, iconButton, popup, say, t, tell } from './lib.js';

// Written out, as old WebViews on Android don't know \p{Script=Han}.
const KANA = '\u3041-\u3096\u309d-\u309f\u30a1-\u30fa\u30fc-\u30ff\uff66-\uff9f', HAN = '\u3005-\u3007\u2e80-\u2fdf\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff\ud840-\ud8bf';
const LATIN = '0-9A-Za-z\uff10-\uff19\uff21-\uff3a\uff41-\uff5a', OTHER = '\u00c0-\u1fff\uac00-\ud7a3';
const WORD = new RegExp(`^[^${LATIN}${KANA}${HAN}${OTHER}]*[${LATIN}]{0,3}[${KANA}${HAN}]`);

/** Whether text begins with something the dictionary could have. The engine looks more closely (`wanted`). */
export const japanese = (text) => WORD.test(text.slice(0, 200));

export async function lookUp(x, y, text) {
  let found;
  try { found = await api('lookup', { text: text.slice(0, 200) }); } catch (e) { return say(e.message); }
  const title = el('div', { className: 'word', tabIndex: -1 }, found.word || t('Dictionary'));
  const settings = () => { closePopup(); tell('key', { key: 'dictionary' }); };
  // These scroll the card and copy from it, instead of turning the page behind it.
  const keys = (e) => { if (['PageUp', 'PageDown'].includes(e.key) || (e.ctrlKey && e.key === 'c' && String(getSelection()))) e.stopPropagation(); };
  const card = el('div', { className: 'lookup', role: 'dialog', 'aria-label': t('Dictionary'), onkeydown: keys },
    el('header', {}, title, iconButton('close', t('Close'), closePopup)),
    found.why ? [el('p', {}, found.why), el('button', { onclick: settings }, t('Settings'))]
      : found.entries.length ? found.entries.map((e) => entry(e, found.word)) : el('p', {}, t('Not found in the dictionary.')),
    !found.why && el('footer', {}, 'JMdict/EDICT, EDRDG, CC BY-SA 4.0'));
  popup(x, y, card, { kind: 'card-of-a-word' });
  title.focus();
}

const entry = (e, word) => el('section', {},
  el('h2', { lang: 'ja' }, e.word),
  e.reading && el('p', { className: 'spoken', lang: 'ja' }, e.reading),
  e.bent && el('p', { className: 'form' }, t('{form} is a form of it.', { form: word })),
  ...e.meanings.flatMap((m, i) => [
    m.kinds && el('p', { className: 'kinds' }, m.kinds),
    el('p', { className: 'meaning' }, e.meanings.length > 1 && el('i', {}, `${i + 1}. `), el('span', { lang: 'en' }, m.text), m.notes && el('small', { lang: 'en' }, ` (${m.notes})`)),
  ]));
