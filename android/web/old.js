// What ui/ uses and old browsers don't have. Each only as much as Shorui needs.

const add = (on, all) => { for (const k of Reflect.ownKeys(all)) if (!(k in on)) Object.defineProperty(on, k, { value: all[k], writable: true, configurable: true }); };

const keys = (o) => Object.keys(o);
add(Object, {
  entries: (o) => keys(o).map((k) => [k, o[k]]),
  values: (o) => keys(o).map((k) => o[k]),
  fromEntries: (list) => { const o = {}; for (const [k, v] of list) o[k] = v; return o; },
});
add(Array.prototype, {
  at(i) { return this[i < 0 ? this.length + i : i]; },
  flat(depth = 1) { return this.reduce((out, x) => out.concat(Array.isArray(x) && depth > 1 ? x.flat(depth - 1) : x), []); },
  flatMap(f) { return this.map(f).flat(); },
});

const nodes = (parent, list) => {
  const f = document.createDocumentFragment();
  for (const n of list) f.appendChild(n instanceof Node ? n : document.createTextNode(n));
  parent.appendChild(f);
};
add(Element.prototype, {
  append(...list) { nodes(this, list); },
  replaceChildren(...list) { while (this.firstChild) this.removeChild(this.firstChild); nodes(this, list); },
});

if (!window.ResizeObserver) {
  window.ResizeObserver = class {
    constructor(f) { this.f = () => f(); }
    observe() { addEventListener('resize', this.f); setTimeout(this.f, 0); }
    disconnect() { removeEventListener('resize', this.f); }
  };
}
if (!window.PointerEvent) {
  addEventListener('touchstart', (e) => e.target.dispatchEvent(new Event('pointerdown', { bubbles: true })), true);
}

// Space between things in a row came in 2020, grids in 2017. touch.css has another way for both.
const root = document.documentElement;
if (!CSS.supports('display', 'grid')) root.classList.add('no-grid');
const row = document.createElement('div');
row.style.cssText = 'display:inline-flex;gap:1px;position:absolute';
row.append(document.createElement('i'), document.createElement('i'));
root.append(row);
if (!row.offsetWidth) root.classList.add('no-gap');
row.remove();
