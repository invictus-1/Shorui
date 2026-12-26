use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicIsize, AtomicU8, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Id, Key, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind,
    TextureHandle, Ui, Vec2, pos2, vec2,
};

use crate::{
    books::{self, Books, Wish},
    convert::{self, window::Window as Converter},
    unsaved::Signs,
    crop::{self, Crop, Scope},
    draw::{self, Do, Drawing, Hand, Tool},
    fill_in::{self, Forms},
    menu, neural,
    ocr::Kind,
    problem_page::{self, ProblemPage},
    redact_page::{self, Redacting},
    render::{self, DocId, Edit, forms::{self, Field, FieldKind, Value}, Gens, Link, Markup, OutlineItem, PageText, Req, Resp, TILE, line_rects, scans},
    scan_copy,
    settings::{self, OpenZoom, Settings},
    shutdown, single,
    theme::{self, Icon, *},
    updates::{self, Update},
    voice,
    words::{self, count, fill, key, tr},
};

/// Logical pixels per PDF point at 100% zoom (96 dpi).
const PT: f32 = 96.0 / 72.0;
const GAP: f32 = SPACE_4;
const MARGIN: f32 = SPACE_6;
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 64.0;
/// Thumbnail width in device pixels. Also the instant placeholder under tiles.
const THUMB_W: u32 = 256;
/// How far beyond the viewport tiles are rendered ahead, in logical pixels.
const PREFETCH: f32 = 500.0;
/// Zoom must rest this long before pages are re-rendered sharp. Until then tiles are scaled.
const SETTLE: f64 = 0.08;
/// While zoom keeps changing, tiles are still refreshed at least this often.
const REFRESH: f64 = 0.18;
/// Tile texture budget per document, and for all the tabs in the background together.
const TILE_BUDGET: usize = 384 << 20;
const HIDDEN_BUDGET: usize = 256 << 20;
/// Thumbnails kept per document, about a third of a megabyte each.
const THUMBS_MOST: usize = 400;
const SIDE_W: f32 = 172.0;
const SIDE_CELL: f32 = 124.0;
const SIDE_LABEL: f32 = 22.0;
const ZOOM_STEPS: [f32; 15] = [0.1, 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 16.0, 32.0, 64.0];

const UV: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

#[derive(Clone, Copy, PartialEq)]
enum Fit {
    None,
    Width,
    Page,
}

struct Tile {
    scale: f32,
    tx: u32,
    ty: u32,
    tex: TextureHandle,
    bytes: usize,
    used: u64,
}

type TileKey = (u32, u32, u32, u32);

/// One search match: its page, one rectangle per line it spans (in page points), and the
/// words around it for the results list.
struct Hit {
    page: u32,
    rects: Vec<[f32; 4]>,
    before: String,
    matched: String,
    after: String,
}

const MARKED: &str = key("What you marked is still in the file. Choose Redact or Cancel first.");
const LOCKED: Option<&str> = Some(key("Nothing can be written to this portable Shorui's folder, so settings and places in books are not kept."));

mod aloud_bar;
mod lookup;
mod outline;
use aloud_bar::{Aloud, Ask};

/// What the sidebar shows.
#[derive(Clone, Copy, PartialEq)]
enum SideTab {
    Pages,
    Outline,
    Results,
}

/// Start screen card size.
const CARD_W: f32 = 148.0;
const COVER_H: f32 = 192.0;
const CARD_H: f32 = COVER_H + 54.0;

struct DocView {
    id: DocId,
    path: PathBuf,
    title: String,
    loading: bool,
    error: Option<String>,
    password: Option<String>,

    sizes: Vec<[f32; 2]>,
    /// Sum of page heights before page i, in points. Length n + 1.
    prefix: Vec<f32>,
    /// Sidebar cell tops. Length n + 1.
    side_prefix: Vec<f32>,
    max_w: f32,
    epoch: u64,

    zoom: f32,
    fit: Fit,
    needs_fit: bool,
    scroll: Vec2,
    view: Vec2,
    render_scale: f32,
    scale_set: f64,
    zoom_changed: f64,
    current: u32,
    complete: bool,

    tiles: HashMap<u32, Vec<Tile>>,
    tile_bytes: usize,
    pending: HashSet<TileKey>,
    thumbs: HashMap<u32, TextureHandle>,
    thumb_pending: HashSet<u32>,
    thumb_wanted: Vec<u32>,

    dirty: bool,
    /// Changes sent to the worker that it hasn't answered yet. It may be busy with a long print.
    waiting: u32,
    close_after_save: bool,
    selected: BTreeSet<u32>,
    select_anchor: u32,
    page_field: String,
    side_view: (f32, f32),
    side_scroll_to: Option<u32>,
    outline: Vec<OutlineItem>,
    can_undo: bool,
    can_redo: bool,
    /// Brought back from last time, not asked for: goes quietly if its file is gone.
    restored: bool,
    /// `selected` is just the thumbnail last clicked, which ends when its page leaves the view.
    picked: bool,
    /// Page and zoom to return to, from the last session.
    restore: Option<(u32, f32)>,
    /// The pen stroke being drawn: page, points in page points, and the epoch they are for.
    stroke: Option<(u32, Vec<[f32; 2]>, u64)>,
    /// The marks on its pages, and what is selected or typed there.
    drawing: Drawing,
    /// What the pen draws with, as it was in the last picture of the window.
    style: draw::Style,
    /// Pages are being cropped.
    crop: Option<Crop>,
    /// What is to be redacted is being marked.
    redact: Option<Redacting>,
    /// Saved with something blacked out: the pictures kept of it are of the file before.
    cut_for_good: bool,
    /// The fields of a form, and the one being filled in.
    forms: Forms,
    /// Pages known to have hidden edges, and whether all were asked about.
    cropped: HashSet<u32>,
    asked_cropped: bool,

    /// Layout rows: one page each, or two side by side in two-page view.
    two_page: bool,
    row_of: Vec<u32>,
    col: Vec<u8>,
    row_first: Vec<u32>,
    row_count: Vec<u8>,
    /// Sum of row heights before row r, in points. Length rows + 1.
    row_top: Vec<f32>,
    row_w: Vec<f32>,
    max_row_w: f32,

    /// Thumbnails being dragged to a new place, and where they would land.
    drag_pages: Option<Vec<u32>>,
    drop_before: Option<u32>,

    texts: HashMap<u32, Arc<PageText>>,
    text_pending: HashSet<u32>,
    /// Text selection: anchor and focus as (page, character index).
    sel: Option<((u32, u32), (u32, u32))>,
    selecting: bool,
    /// Where the right-click menu was opened: page and position in page points.
    menu_at: Option<(u32, Vec2)>,

    search_open: bool,
    focus_search: bool,
    query: String,
    hits: Vec<Hit>,
    active_hit: Option<usize>,
    search_done: bool,
    /// Searching again after a change to the pages: the view stays where it is.
    search_still: bool,
    search_stamp: u64,
    /// Search options: match case, whole words only.
    case: bool,
    whole: bool,
    /// The page OCR is reading while the search waits for it.
    search_reading: Option<u32>,

    /// Something is being cut out of the pages, or cut out again. Until the worker has answered, what the pages said
    /// before is still kept here, and a screen reader is told none of it.
    cutting: bool,
    /// What stands for the current page in the window, for the keyboard and for a reader.
    read: Option<Id>,
    /// Where that page is, and how large.
    read_at: Option<(Rect, f32)>,
    /// Since when its text is waited for.
    read_since: f64,
    /// A key just moved the page: from which one, and whether by more than a little.
    moved: Option<(u32, bool)>,
    /// The page whose number was last told for that, and until when it is there to be read out.
    place: Option<(u32, f64)>,
}

impl DocView {
    fn new(id: DocId, path: PathBuf) -> Self {
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| tr("Untitled").into());
        Self {
            id,
            path,
            title,
            loading: true,
            error: None,
            password: None,
            sizes: Vec::new(),
            prefix: vec![0.0],
            side_prefix: vec![0.0],
            max_w: 1.0,
            epoch: 0,
            zoom: 1.0,
            fit: Fit::None,
            needs_fit: true,
            scroll: Vec2::ZERO,
            view: vec2(800.0, 600.0),
            render_scale: 0.0,
            scale_set: 0.0,
            zoom_changed: 0.0,
            current: 0,
            complete: false,
            tiles: HashMap::new(),
            tile_bytes: 0,
            pending: HashSet::new(),
            thumbs: HashMap::new(),
            thumb_pending: HashSet::new(),
            thumb_wanted: Vec::new(),
            dirty: false,
            waiting: 0,
            close_after_save: false,
            selected: BTreeSet::new(),
            select_anchor: 0,
            page_field: "1".into(),
            side_view: (0.0, 0.0),
            side_scroll_to: None,
            outline: Vec::new(),
            can_undo: false,
            can_redo: false,
            restored: false,
            picked: false,
            restore: None,
            stroke: None,
            drawing: Drawing::default(),
            style: draw::Style::default(),
            crop: None,
            redact: None,
            cut_for_good: false,
            forms: Forms::default(),
            cropped: HashSet::new(),
            asked_cropped: false,
            two_page: false,
            row_of: Vec::new(),
            col: Vec::new(),
            row_first: Vec::new(),
            row_count: Vec::new(),
            row_top: vec![0.0],
            row_w: Vec::new(),
            max_row_w: 1.0,
            drag_pages: None,
            drop_before: None,
            texts: HashMap::new(),
            text_pending: HashSet::new(),
            sel: None,
            selecting: false,
            menu_at: None,
            search_open: false,
            focus_search: false,
            query: String::new(),
            hits: Vec::new(),
            active_hit: None,
            search_done: true,
            search_still: false,
            search_stamp: 0,
            case: false,
            whole: false,
            search_reading: None,
            cutting: false,
            read: None,
            read_at: None,
            read_since: 0.0,
            moved: None,
            place: None,
        }
    }

    fn n(&self) -> u32 {
        self.sizes.len() as u32
    }

    /// Changed since the last save, or about to be.
    fn unsaved(&self) -> bool {
        self.dirty || self.waiting > 0 || self.drawing.typed() || self.forms.changed()
    }

    /// Marked, but still in the file: easily taken for done.
    fn only_marked(&self) -> bool {
        self.redact.as_ref().is_some_and(|r| !r.marks.is_empty())
    }

    /// Puts what was typed into the field it is for.
    fn end_field(&mut self, to: &Sender<Req>) {
        if let Some((edit, seen)) = self.forms.end() {
            self.change(to, Req::Edit { id: self.id, edit, seen });
        }
    }

    /// Goes to the next field, or the one before it, also on another page.
    fn next_field(&mut self, to: &Sender<Req>, page: u32, index: i32, on: bool) {
        match self.forms.next(page, index, on, self.n()) {
            Some((page, field)) => self.begin_field(page, field),
            None => self.look_on(to),
        }
    }

    fn look_on(&mut self, to: &Sender<Req>) {
        if let Some(page) = self.forms.wanted().filter(|p| self.forms.ask(*p)) {
            let _ = to.send(Req::Fields { id: self.id, page });
        }
    }

    /// Begins to fill in a field and brings it into view.
    fn begin_field(&mut self, page: u32, field: Field) {
        let k = self.zoom * PT;
        let (top, low) = (self.top(page, self.zoom) + field.area[1] * k, self.top(page, self.zoom) + field.area[3] * k);
        if top < self.scroll.y + 8.0 || low > self.scroll.y + self.view.y - 8.0 {
            self.scroll.y = (top + low) / 2.0 - self.view.y / 2.0;
            self.clamp_scroll();
        }
        self.forms.begin(page, field, self.epoch);
    }

    /// Sends a change to the worker. Until its answer is here, the tab counts as changed.
    fn change(&mut self, to: &Sender<Req>, req: Req) {
        self.waiting += 1;
        let _ = to.send(req);
    }

    /// The same for a change to the pages as they are shown now.
    fn edit(&mut self, to: &Sender<Req>, edit: Edit) {
        self.change(to, Req::Edit { id: self.id, edit, seen: self.epoch });
    }

    /// Adds the pen stroke being drawn to the page it was begun on.
    fn end_stroke(&mut self, to: &Sender<Req>) {
        if let Some((page, points, seen)) = self.stroke.take().filter(|s| s.1.len() > 1) {
            let edit = Edit::Ink { page, points, color: self.style.rgb(), width: self.style.width };
            self.change(to, Req::Edit { id: self.id, edit, seen });
        }
    }

    /// Changes a mark as it was in state `seen` of the pages.
    fn mark(&mut self, to: &Sender<Req>, (change, seen): (render::marks::Change, u64)) {
        self.change(to, Req::Edit { id: self.id, edit: Edit::Mark(change), seen });
    }

    /// Puts what was typed on the page.
    fn end_typing(&mut self, to: &Sender<Req>) {
        if let Some(change) = self.drawing.finish() {
            self.mark(to, change);
        }
    }

    fn set_sizes(&mut self, sizes: Vec<[f32; 2]>, epoch: u64) {
        self.prefix = Vec::with_capacity(sizes.len() + 1);
        self.side_prefix = Vec::with_capacity(sizes.len() + 1);
        let (mut acc, mut side, mut max_w) = (0.0f32, SPACE_2, 1.0f32);
        for s in &sizes {
            self.prefix.push(acc);
            self.side_prefix.push(side);
            acc += s[1];
            side += Self::side_h(*s) + SIDE_LABEL + SPACE_2;
            max_w = max_w.max(s[0]);
        }
        self.prefix.push(acc);
        self.side_prefix.push(side);
        self.max_w = max_w;
        self.sizes = sizes;
        self.relayout();
        self.epoch = epoch;
        self.tiles.clear();
        self.tile_bytes = 0;
        self.thumbs.clear();
        self.pending.clear();
        self.thumb_pending.clear();
        self.texts.clear();
        self.text_pending.clear();
        self.sel = None;
        self.drawing.forget();
        self.hits.clear();
        self.active_hit = None;
        if let Some(c) = &mut self.crop {
            c.forget();
        }
        if let Some(r) = &mut self.redact {
            r.forget();
        }
        self.forms.forget(None);
        self.cropped.clear();
        self.asked_cropped = false;
        self.complete = false;
        self.current = self.current.min(self.n().saturating_sub(1));
    }

    fn side_h(size: [f32; 2]) -> f32 {
        (SIDE_CELL * size[1] / size[0]).clamp(24.0, 280.0)
    }

    fn page_size(&self, i: u32) -> Vec2 {
        let s = self.sizes[i as usize];
        vec2(s[0], s[1]) * (self.zoom * PT)
    }

    /// Groups pages into rows: singles, or pairs in two-page view.
    fn relayout(&mut self) {
        let n = self.sizes.len();
        self.row_of.clear();
        self.col.clear();
        self.row_first.clear();
        self.row_count.clear();
        self.row_w.clear();
        self.row_top = vec![0.0];
        let (mut i, mut acc, mut max_w) = (0, 0.0f32, 1.0f32);
        while i < n {
            let count = if self.two_page && i + 1 < n { 2 } else { 1 };
            let w: f32 = (0..count).map(|k| self.sizes[i + k][0]).sum();
            let h = (0..count).map(|k| self.sizes[i + k][1]).fold(0.0, f32::max);
            let row = self.row_first.len() as u32;
            self.row_first.push(i as u32);
            self.row_count.push(count as u8);
            for k in 0..count {
                self.row_of.push(row);
                self.col.push(k as u8);
            }
            self.row_w.push(w);
            acc += h;
            self.row_top.push(acc);
            max_w = max_w.max(w);
            i += count;
        }
        self.max_row_w = max_w;
    }

    fn top(&self, i: u32, zoom: f32) -> f32 {
        let row = self.row_of[i as usize] as usize;
        MARGIN + GAP * row as f32 + self.row_top[row] * zoom * PT
    }

    fn total_h(&self) -> f32 {
        let rows = self.row_first.len();
        2.0 * MARGIN + GAP * rows.saturating_sub(1) as f32 + self.row_top[rows] * self.zoom * PT
    }

    fn pair_gap(&self) -> f32 {
        if self.two_page { GAP } else { 0.0 }
    }

    fn content_w(&self, zoom: f32) -> f32 {
        (self.max_row_w * zoom * PT + self.pair_gap() + 2.0 * MARGIN).max(self.view.x)
    }

    /// The left edge of a page in content coordinates. Rows are centred.
    fn page_x(&self, i: u32, zoom: f32) -> f32 {
        let row = self.row_of[i as usize] as usize;
        let gap = if self.row_count[row] == 2 { GAP } else { 0.0 };
        let left = (self.content_w(zoom) - (self.row_w[row] * zoom * PT + gap)) / 2.0;
        if self.col[i as usize] == 1 { left + self.sizes[i as usize - 1][0] * zoom * PT + GAP } else { left }
    }

    /// The first page of the row whose band (row plus the gap below it) contains content y.
    fn page_at(&self, y: f32) -> u32 {
        let rows = self.row_first.len();
        if rows == 0 {
            return 0;
        }
        let top = |r: usize| MARGIN + GAP * r as f32 + self.row_top[r] * self.zoom * PT;
        let (mut lo, mut hi) = (0usize, rows - 1);
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if top(mid) <= y {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        self.row_first[lo]
    }

    fn clamp_scroll(&mut self) {
        let max_y = (self.total_h() - self.view.y).max(0.0);
        let max_x = (self.content_w(self.zoom) - self.view.x).max(0.0);
        self.scroll.y = self.scroll.y.clamp(0.0, max_y);
        self.scroll.x = self.scroll.x.clamp(0.0, max_x);
    }

    /// Changes zoom, keeping the document point under `anchor` (relative to the view) in place.
    fn set_zoom(&mut self, zoom: f32, anchor: Vec2, now: f64) {
        let new = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if new == self.zoom || self.n() == 0 {
            return;
        }
        let old = self.zoom;
        let cy = self.scroll.y + anchor.y;
        let i = self.page_at(cy);
        let h_old = self.sizes[i as usize][1] * old * PT;
        let off = cy - self.top(i, old);
        let (frac, rem) = if off < 0.0 {
            (0.0, off)
        } else if off > h_old {
            (1.0, off - h_old)
        } else {
            (off / h_old, 0.0)
        };
        let cx = self.scroll.x + anchor.x - self.content_w(old) / 2.0;

        self.zoom = new;
        let h_new = self.sizes[i as usize][1] * new * PT;
        self.scroll.y = self.top(i, new) + frac * h_new + rem - anchor.y;
        self.scroll.x = self.content_w(new) / 2.0 + cx * new / old - anchor.x;
        self.zoom_changed = now;
        self.clamp_scroll();
    }

    fn fit_zoom(&self, fit: Fit) -> f32 {
        if self.n() == 0 {
            return 1.0;
        }
        let w = (self.view.x - 2.0 * MARGIN - 12.0 - self.pair_gap()).max(50.0);
        match fit {
            Fit::Width | Fit::None => w / (self.max_row_w * PT),
            Fit::Page => {
                let row = self.row_of[self.current as usize] as usize;
                let row_h = self.row_top[row + 1] - self.row_top[row];
                let h = (self.view.y - 2.0 * MARGIN).max(50.0);
                (w / (self.row_w[row] * PT)).min(h / (row_h * PT))
            }
        }
    }

    fn go_to(&mut self, page: u32) {
        if self.n() == 0 {
            return;
        }
        let page = page.min(self.n() - 1);
        self.scroll.y = self.top(page, self.zoom) - GAP;
        self.clamp_scroll();
        self.current = page;
    }

    /// Makes a page the current one if its row is. Without a pair of pages there is nothing to choose.
    fn choose(&mut self, page: u32) {
        let row = |p: u32| self.row_of.get(p as usize);
        if page != self.current && row(page) == row(self.current) {
            self.current = page;
            self.side_scroll_to = Some(page);
        }
    }

    fn has_tile(&self, page: u32, scale: f32, tx: u32, ty: u32) -> bool {
        self.tiles.get(&page).is_some_and(|l| l.iter().any(|t| t.scale == scale && t.tx == tx && t.ty == ty))
    }

    fn insert_tile(&mut self, page: u32, tile: Tile, frame: u64) {
        self.pending.remove(&(page, tile.scale.to_bits(), tile.tx, tile.ty));
        let list = self.tiles.entry(page).or_default();
        if let Some(pos) = list.iter().position(|t| t.scale == tile.scale && t.tx == tile.tx && t.ty == tile.ty) {
            self.tile_bytes -= list[pos].bytes;
            list.swap_remove(pos);
        }
        self.tile_bytes += tile.bytes;
        list.push(tile);

        if self.tile_bytes > TILE_BUDGET {
            // Drop least-recently-drawn tiles until a quarter of the budget is free again.
            let mut ages: Vec<(u64, usize)> =
                self.tiles.values().flatten().filter(|t| t.used + 1 < frame).map(|t| (t.used, t.bytes)).collect();
            ages.sort_unstable();
            let mut excess = self.tile_bytes.saturating_sub(TILE_BUDGET / 4 * 3);
            let mut cutoff = None;
            for (used, bytes) in ages {
                if excess == 0 {
                    break;
                }
                excess = excess.saturating_sub(bytes);
                cutoff = Some(used);
            }
            if let Some(cutoff) = cutoff {
                let mut freed = 0;
                for list in self.tiles.values_mut() {
                    list.retain(|t| {
                        let keep = t.used > cutoff;
                        if !keep {
                            freed += t.bytes;
                        }
                        keep
                    });
                }
                self.tile_bytes -= freed;
                self.tiles.retain(|_, l| !l.is_empty());
            }
        }
    }

    /// The selection with its ends in document order.
    fn sel_range(&self) -> Option<((u32, u32), (u32, u32))> {
        self.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) })
    }

    /// Makes a search hit the active one and scrolls it into view if it is not already.
    fn show_hit(&mut self, idx: usize) {
        let Some(h) = self.hits.get(idx) else { return };
        let (Some(r), page) = (h.rects.first().copied(), h.page) else { return };
        self.active_hit = Some(idx);
        let k = self.zoom * PT;
        let y = self.top(page, self.zoom) + r[1] * k;
        if y < self.scroll.y + 40.0 || y + (r[3] - r[1]) * k > self.scroll.y + self.view.y - 60.0 {
            self.scroll.y = y - self.view.y * 0.35;
        }
        let x = self.page_x(page, self.zoom) + r[0] * k;
        if x < self.scroll.x + 20.0 || x + (r[2] - r[0]) * k > self.scroll.x + self.view.x - 40.0 {
            self.scroll.x = x - self.view.x / 2.0;
        }
        self.clamp_scroll();
        if self.two_page {
            self.current = page;
            self.side_scroll_to = Some(page);
        }
    }

    /// The match a search begins at.
    fn land(&mut self, idx: usize) {
        if self.search_still { self.active_hit = Some(idx) } else { self.show_hit(idx) }
    }

    /// Pages an edit applies to: the one given, or the sidebar selection, or the current page.
    fn targets(&self, only: Option<u32>) -> Vec<u32> {
        if let Some(page) = only {
            return vec![page.min(self.n().saturating_sub(1))];
        }
        if self.selected.is_empty() { vec![self.current] } else { self.selected.iter().copied().collect() }
    }
}

/// For cropping: the page meant by "this page", the chosen pages if there are some, and all that are meant.
impl DocView {
    /// A tick or a button is pressed at once, everything else begins.
    fn press_field(&mut self, to: &Sender<Req>, page: u32, field: Field) {
        if matches!(field.kind, FieldKind::Tick | FieldKind::Radio) {
            // Radio buttons don't go off by themselves.
            let on = field.kind == FieldKind::Radio || !field.on;
            self.forms.pressed(page, &field, on);
            let value = Value::On(on);
            self.edit(to, Edit::Fill { page, index: field.index, name: field.name.clone(), value });
        }
        self.forms.begin(page, field, self.epoch);
    }

    /// Marks the selected text. False if some of it isn't read yet: then nothing is marked, as it would look like all.
    fn mark_selected(&self, r: &mut Redacting) -> bool {
        let Some((lo, hi)) = self.sel_range() else { return true };
        let pages: Vec<_> = (lo.0..=hi.0).map(|p| (p, self.texts.get(&p))).collect();
        if pages.iter().any(|(_, t)| t.is_none()) {
            return false;
        }
        r.text = true;
        for (page, text) in pages {
            let Some(text) = text.filter(|t| !t.boxes.is_empty()) else { continue };
            let a = if page == lo.0 { lo.1 as usize } else { 0 };
            let b = (if page == hi.0 { hi.1 as usize } else { usize::MAX }).min(text.boxes.len() - 1);
            if a <= b {
                r.lines(page, &line_rects(&text.boxes[a..=b]));
            }
        }
        true
    }

    fn crop_page(&self) -> u32 {
        self.crop.as_ref().and_then(|c| c.frame).map_or(self.current, |f| f.0)
    }

    /// Not a thumbnail that was only clicked, and not just this page.
    fn crop_chosen(&self) -> Option<usize> {
        let other = !self.picked && self.selected.iter().any(|p| *p != self.crop_page());
        other.then_some(self.selected.len())
    }

    fn crop_pages(&self) -> Vec<u32> {
        match self.crop.as_ref().map(|c| c.scope) {
            Some(Scope::All) => (0..self.n()).collect(),
            Some(Scope::Chosen) if self.crop_chosen().is_some() => self.selected.iter().copied().collect(),
            _ => vec![self.crop_page()],
        }
    }
}

/// Starts (or, for an empty query, cancels) a document search.
fn start_search(d: &mut DocView, req: &Sender<Req>, gens: &Gens) {
    let stamp = gens.search.fetch_add(1, Ordering::Relaxed) + 1;
    d.search_stamp = stamp;
    d.hits.clear();
    d.active_hit = None;
    d.search_reading = None;
    d.search_still = false;
    d.search_done = d.query.trim().is_empty();
    if !d.search_done {
        let _ = req.send(Req::Search { id: d.id, query: d.query.clone(), stamp, case: d.case, whole: d.whole });
    }
}

/// The page at this height, or the nearest one. Of two side by side, the one the point is in or closer to.
fn nearest(pages: &[(u32, Rect)], pos: egui::Pos2) -> Option<(u32, Rect)> {
    let off = |r: &Rect| (r.min.y - pos.y).max(pos.y - r.max.y).max(0.0);
    let side = |r: &Rect| (r.min.x - pos.x).max(pos.x - r.max.x).max(0.0);
    pages.iter().copied().min_by(|a, b| off(&a.1).total_cmp(&off(&b.1)).then(side(&a.1).total_cmp(&side(&b.1))))
}

/// The character at a point given in page points. With `snap`, falls back to the nearest
/// character, preferring ones on the same line.
fn char_at(text: &PageText, p: Vec2, snap: bool) -> Option<u32> {
    let mut best: Option<(f32, usize)> = None;
    for (i, b) in text.boxes.iter().enumerate() {
        if b[2] - b[0] <= 0.0 || b[3] - b[1] <= 0.0 {
            continue;
        }
        let dx = (b[0] - p.x).max(p.x - b[2]).max(0.0);
        let dy = (b[1] - p.y).max(p.y - b[3]).max(0.0);
        if dx == 0.0 && dy == 0.0 {
            return Some(i as u32);
        }
        let dist = dx + 4.0 * dy;
        if snap && best.is_none_or(|(d, _)| dist < d) {
            best = Some((dist, i));
        }
    }
    best.map(|(_, i)| i as u32)
}

/// What a link is called: the words it is on, or where it goes.
fn link_name(text: &PageText, area: &[f32; 4], link: &Link) -> String {
    let on = |b: &[f32; 4]| b[2] > b[0] && (b[0] + b[2]) / 2.0 >= area[0] && (b[0] + b[2]) / 2.0 <= area[2] && (b[1] + b[3]) / 2.0 >= area[1] && (b[1] + b[3]) / 2.0 <= area[3];
    let words: String = text.chars.iter().zip(&text.boxes).filter(|(_, b)| on(b)).map(|(c, _)| *c).filter(|c| !c.is_control()).collect();
    match (words.trim(), link) {
        ("", Link::Page(p)) => fill("Go to page {n}", &[("n", &(p + 1))]),
        ("", Link::Uri(u)) => u.chars().take(400).collect(),
        (words, _) => words.into(),
    }
}

/// The lines of a page as they are on the screen, for a screen reader. `from`: its corner, `k` its size.
fn read_lines(text: &PageText, from: egui::Pos2, k: f32) -> Vec<voice::Line> {
    let mut all = Vec::new();
    let mut now = voice::Line { text: Vec::new(), at: Vec::new(), area: Rect::NOTHING };
    for (c, b) in text.chars.iter().zip(&text.boxes).map(|(c, b)| (*c, *b)).chain([('\n', [0.0; 4])]) {
        match c {
            '\n' => {
                let line = std::mem::replace(&mut now, voice::Line { text: Vec::new(), at: Vec::new(), area: Rect::NOTHING });
                if line.area.is_finite() && line.text.iter().any(|c| !c.is_whitespace()) {
                    all.push(line);
                }
            }
            // A hyphen that only splits a word at the end of a line is told as it is seen.
            '\u{2}' | '\u{fffe}' | '\u{ffff}' | '\u{ad}' => now.add('-', b, from, k),
            c if c.is_control() => {}
            c => now.add(c, b, from, k),
        }
    }
    all
}

/// The run of letters and digits around character `i`.
fn word_at(text: &PageText, i: u32) -> (u32, u32) {
    let (mut a, mut b) = (i as usize, i as usize);
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '\'';
    if !text.chars.get(a).copied().is_some_and(is_word) {
        return (i, i);
    }
    while a > 0 && is_word(text.chars[a - 1]) {
        a -= 1;
    }
    while b + 1 < text.chars.len() && is_word(text.chars[b + 1]) {
        b += 1;
    }
    (a as u32, b as u32)
}

/// A small toggle button that shows text instead of an icon, for search options.
fn text_toggle(ui: &mut Ui, text: &str, tip: &str, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 28.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, tip));
    let p = ui.painter();
    if on {
        p.rect_filled(rect, CornerRadius::same(RADIUS_MD), ACCENT_DEEP);
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(RADIUS_MD), BG_300);
    }
    voice::ring(ui, &resp, rect, RADIUS_MD);
    let color = if on || resp.hovered() { INK } else { INK_MUTED };
    p.text(rect.center(), Align2::CENTER_CENTER, text, theme::label(), color);
    if text == "ab" {
        // "Whole word": a bracket under the letters.
        let y = rect.center().y + 7.0;
        p.line(
            vec![pos2(rect.center().x - 8.0, y - 2.5), pos2(rect.center().x - 8.0, y), pos2(rect.center().x + 8.0, y), pos2(rect.center().x + 8.0, y - 2.5)],
            Stroke::new(1.2, color),
        );
    }
    resp.on_hover_text(tip)
}

/// The same for a screen reader.
fn hit_name(h: &Hit) -> String {
    format!("{}: {}{}{}", fill("Page {n}", &[("n", &(h.page + 1))]), h.before, h.matched, h.after)
}

/// A search result's text: a little before the match, the match picked out, a little after.
fn snippet_job(h: &Hit, width: f32) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    let before: Vec<char> = h.before.chars().collect();
    let keep = before.len().min(28);
    let mut lead: String = before[before.len() - keep..].iter().collect();
    if keep < before.len() {
        lead = format!("\u{2026}{}", lead.trim_start());
    }
    let plain = TextFormat { font_id: theme::caption(), color: INK_MUTED, ..Default::default() };
    let hit = TextFormat { font_id: theme::caption(), color: INK, background: ACCENT_DEEP, ..Default::default() };
    job.append(&lead, 0.0, plain.clone());
    job.append(&h.matched, 0.0, hit);
    job.append(&h.after, 0.0, plain);
    job.wrap = egui::text::TextWrapping { max_width: width, max_rows: 2, break_anywhere: false, overflow_character: Some('\u{2026}') };
    job
}

/// One line of text cut to `width` with an ellipsis.
fn elided(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: width, max_rows: 1, break_anywhere: true, overflow_character: Some('\u{2026}') };
    ui.painter().layout_job(job)
}

/// The page's right-click menu.
fn page_menu(d: &DocView, resp: &egui::Response, key: bool, settings: &Settings, drawing: bool, sidebar: bool, actions: &mut Vec<Action>) {
    menu::show_by(resp, key, 256.0, true, |m| {
        let at = d.menu_at.filter(|(page, _)| *page < d.n());
        let text = at.and_then(|(page, _)| d.texts.get(&page));
        let inside = |r: &[f32; 4]| at.is_some_and(|(_, at)| at.x >= r[0] && at.x <= r[2] && at.y >= r[1] && at.y <= r[3]);
        let link = text.and_then(|t| t.links.iter().find(|(r, _)| inside(r))).map(|(_, l)| l);
        let note = text.and_then(|t| t.notes.iter().find(|(r, _)| inside(r))).map(|(_, n)| n);
        let marked = text.is_some_and(|t| t.marks.iter().any(inside));

        if let Some((from, to)) = d.sel_range() {
            if m.item(tr("Copy"), "Ctrl+C") {
                actions.push(Action::Copy);
            }
            if let Some(i) = m.colours(tr("Highlight||verb"), "H", &settings::HIGHLIGHTS, settings.highlight) {
                actions.push(Action::Highlight(settings::HIGHLIGHTS[i].1));
            }
            if m.item(tr("Underline"), "U") {
                actions.push(Action::Markup(Markup::Underline));
            }
            if m.item(tr("Strike out"), "S") {
                actions.push(Action::Markup(Markup::Strikeout));
            }
            if settings.editing && m.item(tr("Mark for redaction"), "X") {
                actions.push(Action::RedactText);
            }
            let chosen = d.texts.get(&from.0).filter(|_| from.0 == to.0);
            let chosen = chosen.and_then(|t| t.chars.get(from.1 as usize..(to.1 as usize).saturating_add(1).min(t.chars.len())));
            let find = chosen.and_then(menu::wording);
            if m.item_if(find.is_some(), tr("Find this text"), "") {
                actions.extend(find.map(Action::FindText));
            }
            if let Some(word) = lookup::word(d)
                && m.item(tr("Look up"), "")
            {
                actions.push(Action::Lookup(lookup::Ask::Word(word)));
            }
            if m.item(tr("Read aloud from here"), "") {
                // Another text may be read right now.
                actions.extend([Action::Aloud(Ask::Stop), Action::Aloud(Ask::Start)]);
            }
            m.line();
        }
        match link {
            Some(Link::Page(p)) => {
                if m.item(&fill("Go to page {n}", &[("n", &(p + 1))]), "") {
                    actions.push(Action::GoTo(*p));
                }
                m.line();
            }
            Some(Link::Uri(u)) => {
                if m.item_if(menu::opens(u), tr("Open link"), "") {
                    actions.push(Action::OpenLink(u.clone()));
                }
                if m.item(tr("Copy link address"), "") {
                    actions.push(Action::CopyText(menu::address(u).to_string()));
                }
                m.line();
            }
            None => {}
        }
        if let Some(note) = note.filter(|n| !n.trim().is_empty()) {
            if m.item(tr("Copy note text"), "") {
                actions.push(Action::CopyText(note.clone()));
            }
        }
        let item = at.and_then(|(page, at)| d.drawing.at(page, at, 2.0));
        if let Some((page, at)) = at.filter(|_| marked || item.is_some()) {
            if item.is_some_and(|i| i.moves) && m.item(tr("Move or change"), "") {
                actions.push(Action::Draw(Do::Change(page, at)));
            }
            if m.item(tr("Remove annotation"), "") {
                actions.push(item.map_or(Action::Unhighlight(page, at), |i| Action::Draw(Do::Take(page, i.target()))));
            }
            m.line();
        }

        if m.item_if(at.is_some(), tr("Add note here"), "") {
            actions.extend(at.map(|(page, at)| Action::NoteAt(page, at)));
        }
        if m.tick(drawing, tr("Draw and write"), "P") {
            actions.push(Action::TogglePen);
        }
        if m.item(tr("Find"), "Ctrl+F") {
            actions.push(Action::SearchOpen);
        }
        if m.item(tr("Select all text"), "Ctrl+A") {
            actions.push(Action::SelectAll);
        }
        if d.can_undo && m.item(tr("Undo"), "Ctrl+Z") {
            actions.push(Action::Undo);
        }
        if d.can_redo && m.item(tr("Redo"), "Ctrl+Y") {
            actions.push(Action::Redo);
        }
        m.line();

        let page = at.map_or(d.current, |(page, _)| page);
        if settings.editing {
            m.sub(&fill("Page {n}", &[("n", &(page + 1))]), 220.0, false, |m| {
                // The keys mean the pages chosen in the sidebar, which may be others.
                let keys = d.targets(None) == [page];
                page_items(m, page, Some(page), 1, d.n() > 1, keys, d.cropped.contains(&page), actions);
            });
        }
        if m.item(tr("Extract this page"), "") {
            actions.push(Action::Extract(Some(page)));
        }
        if m.tick(settings.editing, tr("Editing"), "Ctrl+Shift+E") {
            actions.push(Action::ToggleEditing);
        }
        m.line();

        m.sub(tr("View||menu: how the pages look"), 230.0, true, |m| {
            let actual = d.fit == Fit::None && (d.zoom - 1.0).abs() < 1e-3;
            for (on, name, key, act) in [
                (d.fit == Fit::Width, tr("Fit width"), "Ctrl+1", Action::Fit(Fit::Width)),
                (d.fit == Fit::Page, tr("Fit page"), "Ctrl+2", Action::Fit(Fit::Page)),
                (actual, "100%", "Ctrl+0", Action::ZoomTo(1.0)),
                (d.two_page, tr("Two pages side by side"), "Ctrl+3", Action::TwoPage),
                (settings.night, tr("Night reading"), "N", Action::ToggleNight),
                (sidebar, tr("Sidebar"), "Ctrl+B", Action::ToggleSidebar),
                (false, tr("Present||show the pages as a presentation"), "F5", Action::Present(true)),
            ] {
                if m.tick(on, name, key) {
                    actions.push(act);
                }
            }
        });
        m.sub(tr("File||menu"), 210.0, false, |m| {
            if m.item(tr("Save as"), "Ctrl+Shift+S") {
                actions.push(Action::SaveAs);
            }
            if m.item(tr("Save a searchable copy"), "") {
                actions.push(Action::Searchable);
            }
            if m.item(tr("Convert"), "Ctrl+E") {
                actions.push(Action::Convert(vec![d.path.clone()]));
            }
            file_items(m, &d.path, actions);
            m.line();
            if m.item(tr("Settings"), "Ctrl+,") {
                actions.push(Action::Settings);
            }
        });
        if m.item_if(d.unsaved(), tr("Save||button"), "Ctrl+S") {
            actions.push(Action::Save);
        }
        if m.item(tr("Print"), "Ctrl+P") {
            actions.push(Action::Print);
        }
    });
}

/// What can be done to pages while Editing is on: to page `only`, or the chosen ones. `cropped`: some have hidden edges.
#[allow(clippy::too_many_arguments)]
fn page_items(m: &mut menu::Menu, at: u32, only: Option<u32>, count: usize, can_delete: bool, keys: bool, cropped: bool, actions: &mut Vec<Action>) {
    let short = |k: &'static str| if keys { k } else { "" };
    if m.item(tr("Rotate right"), short("Ctrl+R")) {
        actions.push(Action::Rotate(true, only));
    }
    if m.item(tr("Rotate left"), short("Ctrl+Shift+R")) {
        actions.push(Action::Rotate(false, only));
    }
    if m.item(tr("Crop||button"), short("C")) {
        actions.push(Action::Crop(only));
    }
    if m.item(tr("Redact||begin marking"), if keys { "X" } else { "" }) {
        actions.push(Action::Redact);
    }
    if cropped && m.item(tr(crop::WHOLE), "") {
        actions.push(Action::Uncrop(only));
    }
    if m.item(tr("Blank page before"), "") {
        actions.push(Action::Blank(at, false));
    }
    if m.item(tr("Blank page after"), "") {
        actions.push(Action::Blank(at, true));
    }
    if m.item(tr("Insert a PDF before"), "") {
        actions.push(Action::InsertPdf(at));
    }
    if m.item(tr("Insert a PDF after"), "") {
        actions.push(Action::InsertPdf(at + 1));
    }
    if m.danger_if(can_delete, &if count == 1 { tr("Delete page").into() } else { words::count("Delete {n} pages", count, &[]) }, short("Del")) {
        actions.push(Action::Delete(only));
    }
}

/// The two entries every menu about a file has.
fn file_items(m: &mut menu::Menu, path: &Path, actions: &mut Vec<Action>) {
    if m.item(tr("Copy file path"), "") {
        actions.push(Action::CopyText(path.display().to_string()));
    }
    if m.item(tr("Show in folder"), "") {
        actions.push(Action::ShowInFolder(path.to_path_buf()));
    }
}

/// A tip, with the shortcut behind it.
fn with_key(text: &str, shortcut: &str) -> String {
    format!("{text}  {}", words::keys(shortcut))
}

/// "3 min ago", "2 h ago", "5 days ago".
fn ago(when: u64) -> String {
    let secs = settings::now().saturating_sub(when);
    match secs {
        0..60 => tr("just now").into(),
        60..3_600 => count("{n} min ago", (secs / 60) as usize, &[]),
        3_600..86_400 => count("{n} h ago", (secs / 3_600) as usize, &[]),
        86_400..172_800 => tr("yesterday").into(),
        _ if secs < 60 * 86_400 => count("{n} days ago", (secs / 86_400) as usize, &[]),
        _ => count("{n} months ago", (secs / (30 * 86_400)) as usize, &[]),
    }
}

enum Action {
    OpenDialog,
    /// Reading aloud.
    Aloud(Ask),
    /// The Japanese dictionary.
    Lookup(lookup::Ask),
    Open(PathBuf),
    OpenFiles(Vec<PathBuf>),
    /// Show the converter with these files in it.
    Convert(Vec<PathBuf>),
    Save,
    SaveAs,
    Close(usize),
    /// Close every tab but this one, or only those to its right.
    CloseOthers(usize, bool),
    Activate(usize),
    ZoomStep(i32),
    ZoomTo(f32),
    Fit(Fit),
    /// Turns, deletes or takes out one page, or the chosen ones.
    Rotate(bool, Option<u32>),
    /// Begins cropping, for one page or the chosen ones.
    Crop(Option<u32>),
    /// Crops to the frame that was drawn, or not.
    CropNow,
    CropEnd,
    /// Begins marking what is to be redacted, or ends it.
    Redact,
    /// Marks the selected text for it.
    RedactText,
    /// Asks, and then takes what is marked out of the document.
    RedactNow,
    RedactEnd,
    /// Begins to fill in this field of a page.
    Field(u32, Field),
    /// Shows the edges again of one page, or the chosen ones, or those the crop bar means.
    Uncrop(Option<u32>),
    UncropMeant,
    Delete(Option<u32>),
    Extract(Option<u32>),
    /// Makes a copy with the text of its scanned pages in it, or stops that.
    Searchable,
    StopSearchable,
    GoTo(u32),
    ToggleSidebar,
    SearchOpen,
    SearchStep(i32),
    SearchClose,
    Copy,
    SelectAll,
    Markup(Markup),
    Highlight([u8; 3]),
    /// Search for this text.
    FindText(String),
    CopyText(String),
    OpenLink(String),
    Unhighlight(u32, Vec2),
    Settings,
    Undo,
    Redo,
    Print,
    /// Shows the bar with the pen and the other tools, or puts it away.
    TogglePen,
    /// Something of that bar.
    Draw(Do),
    NoteAt(u32, Vec2),
    MovePages(Vec<u32>, u32),
    InsertPdf(u32),
    /// An empty page before or after this one.
    Blank(u32, bool),
    ToggleEditing,
    /// Something was tried that Editing has to be on for.
    NeedsEditing,
    TwoPage,
    ReopenClosed,
    ToggleNight,
    Present(bool),
    /// Next or previous page, or pair of pages.
    Step(i32),
    PinRecent(PathBuf),
    ForgetRecent(PathBuf),
    ClearRecent,
    ShowInFolder(PathBuf),
    Side(SideTab),
    ShowHit(usize),
    /// Show the Books section, or the PDFs.
    Books(bool),
    FullScreen(bool),
    /// In Books, Esc and Ctrl+W without the page having the keyboard.
    BookBack,
}

impl Action {
    /// Changes the pages themselves, so Editing has to be on.
    fn edits_pages(&self) -> bool {
        matches!(self, Action::Rotate(..) | Action::Redact | Action::RedactText | Action::RedactNow | Action::Crop(_) | Action::CropNow | Action::Uncrop(_) | Action::UncropMeant | Action::Delete(_) | Action::MovePages(..) | Action::InsertPdf(_) | Action::Blank(..))
    }
}

/// What a thread of its own (`App::aside`) did.
enum Aside {
    /// A copy from the shelf was saved, or why not.
    Copy(Result<(), String>),
    /// The downloaded engines are gone. False if something had to stay.
    Engines(bool),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Confirm {
    CloseTab(DocId),
    Quit,
    /// Something is still being printed or written. Closes by itself after that.
    Wait,
    /// Saving would break the signature in this file.
    Signed(DocId),
    /// Filling in the first field would, too.
    SignedForm(DocId),
    /// What is marked goes for good.
    Redact(DocId),
}

/// How Shorui was started.
pub struct Launch {
    pub files: Vec<PathBuf>,
    /// Books to open, see [`crate::books`].
    pub books: Vec<PathBuf>,
    /// `files` are the tabs from last time.
    pub restored: bool,
    /// The first Shorui window, see [`single`].
    pub first: bool,
    pub show_settings: bool,
    /// Files later Shoruis were started with.
    pub inbox: std::sync::mpsc::Receiver<PathBuf>,
    /// The last run ended without closing.
    pub ended_badly: bool,
}

/// Which recent files still exist. Asked on other threads, because a network drive that is gone
/// can take half a minute to answer.
#[derive(Default)]
struct Seen {
    /// Path, whether it is there, and whether it is being asked now.
    known: Arc<Mutex<HashMap<PathBuf, (bool, bool)>>>,
    asked: Option<Instant>,
}

impl Seen {
    /// Looks again, at most every few seconds.
    fn refresh(&mut self, recent: &[settings::Recent], ctx: &egui::Context) {
        if self.asked.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        self.asked = Some(Instant::now());
        for r in recent {
            if let Ok(mut known) = self.known.lock() {
                let entry = known.entry(r.path.clone()).or_default();
                if std::mem::replace(&mut entry.1, true) {
                    continue;
                }
            }
            let (known, path, ctx) = (self.known.clone(), r.path.clone(), ctx.clone());
            std::thread::spawn(move || {
                let there = path.exists();
                let before = known.lock().ok().and_then(|mut k| k.insert(path, (there, false)));
                if before.is_none_or(|b| b.0 != there) {
                    ctx.request_repaint();
                }
            });
        }
    }

    fn there(&self, recent: &[settings::Recent]) -> Vec<settings::Recent> {
        let Ok(known) = self.known.lock() else { return Vec::new() };
        recent.iter().filter(|r| known.get(&r.path).is_some_and(|k| k.0)).cloned().collect()
    }
}

struct Toast {
    text: String,
    until: f64,
    error: bool,
}

/// Scripted run used to measure and screenshot the app: SHORUI_SELFTEST=<output dir>.
struct SelfTest {
    dir: PathBuf,
    phase: u32,
    frames: u32,
    log: String,
    zoom_started: Option<Instant>,
    max_ui: Duration,
    sum_ui: Duration,
    shots: Arc<std::sync::atomic::AtomicU32>,
}

pub struct App {
    req: Sender<Req>,
    resp: Receiver<Resp>,
    gens: Arc<Gens>,
    docs: Vec<DocView>,
    active: usize,
    next_id: DocId,
    sidebar: bool,
    frame: u64,
    toast: Option<Toast>,
    fatal: Option<String>,
    confirm: Option<Confirm>,
    /// Tabs with changes still to be asked about, after "Close others".
    to_close: VecDeque<DocId>,
    /// Signed files still to be asked about before they are saved over.
    signed: VecDeque<DocId>,
    password_prompt: Option<(DocId, String, bool)>,
    /// The questions that were on the screen last, and until when the next one takes no click: the second
    /// click of a double click answers nothing.
    shown: (Option<Confirm>, Option<DocId>, bool),
    quiet_until: f64,
    /// Locked files waiting for their turn to ask, and whether a password was tried.
    locked: VecDeque<(DocId, bool)>,
    /// Prints, saves and extracts under way.
    jobs: Arc<AtomicUsize>,
    /// Close, whatever hasn't been saved.
    quit_confirmed: bool,
    /// Close, whatever is under way.
    quit_anyway: bool,
    /// "Save all" was chosen while quitting: go once everything is saved.
    quit_after_save: bool,
    /// A setup to run when Shorui has closed.
    setup: Option<updates::Verified>,
    inbox: std::sync::mpsc::Receiver<PathBuf>,
    seen: Seen,
    shown_title: String,
    t0: Instant,
    first_frame: Option<Duration>,
    selftest: Option<SelfTest>,
    clipboard: Option<String>,
    copied: Arc<Copied>,
    say_copied: bool,
    last_copied: Option<String>,
    settings: Settings,
    settings_open: bool,
    problems: ProblemPage,
    /// Pages have moved: an open menu may mean others now.
    close_menus: bool,
    /// Shorui ended without closing, and nobody was told yet: what to say.
    ended_badly: Option<&'static str>,
    update: Update,
    update_tx: std::sync::mpsc::Sender<Update>,
    update_rx: std::sync::mpsc::Receiver<Update>,
    /// True while the running check was started by the app itself, not by the user.
    quiet_check: bool,
    /// The update pop-up is showing.
    update_popup: bool,
    /// "Later" was chosen while the update was already downloading.
    put_off: bool,
    about_icon: Option<TextureHandle>,
    /// The bar for drawing and writing is open, and with which tool.
    pen: bool,
    tool: Tool,
    /// The note being typed: document, page, place and text, and the epoch the page and place are for.
    note_prompt: Option<(DocId, u32, Vec2, String, u64)>,
    /// The field that was clicked in a signed form, while the question about it is open.
    asked_field: Option<(u32, Field)>,
    side_tab: SideTab,
    /// Tabs closed this session, newest last, for Ctrl+Shift+T: file, page, zoom.
    closed: Vec<(PathBuf, u32, f32)>,
    /// First pages of recent files for the start screen, with their page counts.
    covers: HashMap<PathBuf, (Option<TextureHandle>, u32)>,
    cover_pending: HashSet<PathBuf>,
    /// In presentation mode: the document, and the fit and zoom to return to.
    present: Option<(DocId, Fit, f32)>,
    /// Wheel movement collected in presentation mode, where the wheel turns pages.
    wheel: f32,
    pack_tx: std::sync::mpsc::Sender<neural::Progress>,
    pack_rx: std::sync::mpsc::Receiver<neural::Progress>,
    /// The downloaded engines are being removed.
    ocr_removing: bool,
    aside_tx: std::sync::mpsc::Sender<Aside>,
    aside_rx: std::sync::mpsc::Receiver<Aside>,
    /// A neural OCR download in progress: the engine, bytes done, bytes in all.
    ocr_download: Option<(Kind, u64, u64)>,
    ocr_error: Option<String>,
    /// The searchable copy being made.
    scan_copy: Option<(DocId, scans::Step)>,
    /// The native window, once known. Its saved place is restored on the first frame.
    hwnd: Option<isize>,
    /// Started when first shown.
    books: Option<Books>,
    /// The Books section is in front, not the PDFs.
    books_open: bool,
    /// The book being read, for the window's title.
    book_title: String,
    /// A book fills the screen.
    full: bool,
    aloud: Aloud,
    lookup: lookup::Lookup,
    taskbar: crate::taskbar::Taskbar,
    converter: Converter,
    /// Tells every open Shorui which files have changes that are only here.
    signs: Signs,
}

/// Where `ForWindows` copies from, and what became of it.
#[derive(Default)]
struct Copied {
    window: AtomicIsize,
    result: AtomicU8,
}

const NOTHING: u8 = 0;
const WORKED: u8 = 1;
const FAILED: u8 = 2;

fn copied_once(commands: &mut Vec<egui::OutputCommand>) {
    commands.retain(|c| !matches!(c, egui::OutputCommand::CopyText(_)));
}

#[test]
fn only_one_clipboard_writer() {
    let mut commands = vec![egui::OutputCommand::CopyText("one".into()), egui::OutputCommand::CopyText("two".into())];
    copied_once(&mut commands);
    assert!(commands.is_empty());
}

/// Let eframe handle paste. Keep the copy result for the status line and consume
/// all text commands before eframe handles the remaining platform output.
struct ForWindows(Arc<Copied>);

impl egui::Plugin for ForWindows {
    fn debug_name(&self) -> &'static str {
        "for Windows"
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        let text = output.platform_output.commands.iter().rev().find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        });
        let Some(text) = text else { return };
        let window = Some(self.0.window.load(Ordering::Relaxed)).filter(|w| *w != 0);
        let worked = crate::problem_page::copy(text, window);
        copied_once(&mut output.platform_output.commands);
        self.0.result.store(if worked { WORKED } else { FAILED }, Ordering::Relaxed);
        if !worked {
            ctx.request_repaint();
        }
    }
}

impl App {
    /// `launch.files` were already sent to the worker as `Req::Open` with ids 1..=n, so PDFium loads
    /// and parses them while the window is still being created.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        launch: Launch,
        t0: Instant,
        gens: Arc<Gens>,
        req: Sender<Req>,
        resp: Receiver<Resp>,
    ) -> Self {
        let created = t0.elapsed();
        theme::apply(&cc.egui_ctx);
        let copied = Arc::new(Copied::default());
        cc.egui_ctx.add_plugin(ForWindows(copied.clone()));
        cc.egui_ctx.add_plugin(voice::Voice::default());
        let themed = t0.elapsed();
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut settings = Settings::load();
        settings.first = launch.first;
        gens.ocr.store(settings.ocr, Ordering::Relaxed);
        let (update_tx, update_rx) = std::sync::mpsc::channel();
        let (pack_tx, pack_rx) = std::sync::mpsc::channel();
        let (aside_tx, aside_rx) = std::sync::mpsc::channel();
        let selftest = std::env::var_os("SHORUI_SELFTEST").map(|d| SelfTest {
            dir: PathBuf::from(d),
            phase: 0,
            frames: 0,
            log: format!(
                "window and GPU context ready at {:.1} ms, fonts and theme took {:.1} ms
",
                created.as_secs_f64() * 1000.0,
                (themed - created).as_secs_f64() * 1000.0
            ),
            zoom_started: None,
            max_ui: Duration::ZERO,
            sum_ui: Duration::ZERO,
            shots: Arc::new(0.into()),
        });
        let mut app = Self {
            req,
            resp,
            gens,
            docs: Vec::new(),
            active: 0,
            next_id: 1,
            sidebar: settings.sidebar,
            frame: 0,
            toast: None,
            fatal: None,
            confirm: None,
            to_close: VecDeque::new(),
            shown: (None, None, false),
            quiet_until: 0.0,
            signed: VecDeque::new(),
            password_prompt: None,
            locked: VecDeque::new(),
            jobs: Default::default(),
            quit_confirmed: false,
            quit_anyway: false,
            quit_after_save: false,
            setup: None,
            inbox: launch.inbox,
            seen: Seen::default(),
            shown_title: String::new(),
            t0,
            first_frame: None,
            selftest,
            clipboard: None,
            copied,
            say_copied: false,
            last_copied: None,
            settings,
            settings_open: launch.show_settings,
            problems: ProblemPage::default(),
            close_menus: false,
            ended_badly: launch.ended_badly.then_some(key("Shorui ended without closing last time. Settings, Problems has a list of what went wrong.")).or(LOCKED.filter(|_| crate::place::locked())),
            update: Update::Idle,
            update_tx,
            update_rx,
            quiet_check: false,
            update_popup: false,
            put_off: false,
            about_icon: None,
            pen: false,
            tool: Tool::Pen,
            note_prompt: None,
            asked_field: None,
            side_tab: SideTab::Pages,
            closed: Vec::new(),
            covers: HashMap::new(),
            cover_pending: HashSet::new(),
            present: None,
            wheel: 0.0,
            pack_tx,
            pack_rx,
            ocr_removing: false,
            aside_tx,
            aside_rx,
            ocr_download: None,
            ocr_error: None,
            scan_copy: None,
            hwnd: None,
            books: None,
            books_open: false,
            book_title: String::new(),
            full: false,
            aloud: Aloud::default(),
            lookup: Default::default(),
            taskbar: Default::default(),
            converter: Converter::start_with(),
            signs: Signs::default(),
        };
        // Books was in front last time, and nothing else was asked for.
        app.books_open = app.selftest.is_none() && app.settings.books && (launch.restored || launch.files.is_empty());
        if !launch.books.is_empty() {
            app.books_open = true;
            app.books(&cc.egui_ctx).add(launch.books, true);
        }
        app.seen.refresh(&app.settings.recent, &cc.egui_ctx);
        for f in launch.files {
            let mut doc = DocView::new(app.next_id, f);
            doc.two_page = app.settings.two_page;
            doc.restored = launch.restored;
            doc.restore = app.settings.session.iter().find(|s| s.0 == doc.path && s.2 > 0.0).map(|s| (s.1, s.2));
            if app.selftest.is_none() && doc.restore.is_none() {
                doc.restore = app.settings.place(&doc.path);
            }
            if app.selftest.is_none() {
                app.settings.remember(&doc.path);
            }
            app.docs.push(doc);
            app.next_id += 1;
        }
        app.active = app.docs.len().saturating_sub(1);
        // Self-test only: install a neural engine through the real download path first.
        if let (Some(_), Some(kind)) =
            (&app.selftest, std::env::var("SHORUI_SELFTEST_INSTALL").ok().and_then(|k| Kind::from_key(&k)))
        {
            if neural::installed(kind) {
                app.use_engine(kind);
            } else {
                app.ocr_download = Some((kind, 0, neural::download_size(kind)));
                neural::install(kind, app.pack_tx.clone(), cc.egui_ctx.clone());
            }
        }
        if app.selftest.is_none() && !app.docs.is_empty() {
            app.settings.save();
        }
        // Self-test only: pretend a newer release was found, to show the pop-up.
        if let (Some(_), Ok(v)) = (&app.selftest, std::env::var("SHORUI_FAKE_UPDATE")) {
            app.settings.update_found = Some(v);
        }
        // A newer release found by an earlier check is offered again, until it is installed.
        match app.settings.update_found.clone() {
            Some(version) if updates::is_newer(&version) => {
                app.update = Update::Available(version);
                app.update_popup = app.settings.auto_update && app.popup_due();
            }
            Some(_) => app.settings.update_found = None,
            None => {}
        }
        if app.selftest.is_none() && app.settings.auto_update && app.check_due() {
            app.settings.last_check = settings::now();
            app.settings.save();
            // A release already on offer stays on offer while the check runs.
            if !matches!(app.update, Update::Available(_)) {
                app.update = Update::Checking;
            }
            app.quiet_check = true;
            updates::check(false, app.update_tx.clone(), cc.egui_ctx.clone());
        }
        app
    }

    /// Half a day since the last update check. A clock that was set back must not stop them.
    fn check_due(&self) -> bool {
        let (now, last) = (settings::now(), self.settings.last_check);
        now < last || now - last > updates::CHECK_EVERY
    }

    fn doc(&mut self) -> Option<&mut DocView> {
        self.docs.get_mut(self.active)
    }

    fn doc_by_id(&mut self, id: DocId) -> Option<&mut DocView> {
        self.docs.iter_mut().find(|d| d.id == id)
    }

    /// The same for a document that may be in another tab.
    fn change(&mut self, id: DocId, req: Req) {
        if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
            d.change(&self.req, req);
        }
    }

    fn edit(&mut self, id: DocId, edit: Edit) {
        if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
            d.edit(&self.req, edit);
        }
    }

    /// Sends a save, an extract or a print. Closing waits until it is done.
    fn job(&self, req: Req) {
        self.jobs.fetch_add(1, Ordering::Relaxed);
        let _ = self.req.send(req);
    }

    /// Does something that may take a while on a thread of its own. Closing waits until it is done.
    fn aside(&self, ctx: &egui::Context, work: impl FnOnce() -> Aside + Send + 'static) {
        self.jobs.fetch_add(1, Ordering::Relaxed);
        let (tx, ctx) = (self.aside_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    /// Saves a copy from the shelf. One of a downloaded book (`of`) keeps counting as downloaded.
    fn shelf_copy(&self, ctx: &egui::Context, file: &Path, of: PathBuf, to: PathBuf) {
        // Opened here: the next copy takes this file away.
        let file = std::fs::File::open(file);
        self.aside(ctx, move || {
            let mut bytes = Vec::new();
            let read = file.and_then(|mut f| std::io::Read::read_to_end(&mut f, &mut bytes));
            let saved = read.and_then(|_| settings::write_safely(&to, &bytes, Some(&of)));
            Aside::Copy(saved.inspect_err(shorui_problems::not_saved).map_err(|e| e.to_string()))
        });
    }

    /// Asks for a place and saves there. False if none was chosen.
    fn save_as(&self, id: DocId) -> bool {
        let Some(d) = self.docs.iter().find(|d| d.id == id) else { return false };
        let mut dialog = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(&d.title);
        if let Some(dir) = d.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(path) = dialog.save_file() else { return false };
        self.job(Req::Save { id, path, over: false });
        true
    }

    /// The save was called off: what waited for it doesn't happen.
    fn not_saved(&mut self, id: DocId) {
        if let Some(d) = self.doc_by_id(id) {
            d.close_after_save = false;
        }
        self.stay();
    }

    /// The document a note is being typed for.
    fn note_typed(&self) -> Option<DocId> {
        self.note_prompt.as_ref().filter(|n| !n.3.trim().is_empty()).map(|n| n.0)
    }

    /// Adds the typed note and closes its box.
    fn add_note(&mut self) {
        let Some((id, page, at, text, seen)) = self.note_prompt.take() else { return };
        if !text.trim().is_empty() {
            let edit = Edit::Note { page, at: [at.x, at.y], text: text.trim().to_string() };
            self.change(id, Req::Edit { id, edit, seen });
        }
    }

    /// How many documents would lose something if Shorui closed now.
    fn unsaved(&self) -> usize {
        let typed = self.note_typed();
        self.docs.iter().filter(|d| d.unsaved() || typed == Some(d.id)).count()
    }

    fn quit(ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        // A minimized window has no next frame of its own.
        ctx.request_repaint();
    }

    /// Closing waits for what would be lost. Runs while the window is minimized too, where `ui` doesn't.
    fn closing(&mut self, ctx: &egui::Context) {
        // The self-test has nobody to ask.
        if self.selftest.is_some() {
            return;
        }
        let shutting = shutdown::asked();
        if shutting || ctx.input(|i| i.viewport().close_requested()) {
            self.docs.iter_mut().for_each(|d| d.end_typing(&self.req));
        }
        let unsaved = self.unsaved() > 0;
        let busy = self.jobs.load(Ordering::Relaxed) > 0;
        if self.quit_after_save && !unsaved {
            self.quit_after_save = false;
            self.quit_confirmed = true;
            Self::quit(ctx);
        } else if self.quit_after_save && !busy && self.confirm.is_none() && self.signed.is_empty() {
            // Changed again while it was being saved.
            self.quit_after_save = false;
            self.confirm = Some(Confirm::Quit);
        }
        // What was asked about may have settled itself meanwhile.
        match self.confirm {
            Some(Confirm::Quit) if !unsaved => {
                self.confirm = None;
                Self::quit(ctx);
            }
            Some(Confirm::Wait) if !busy => {
                self.confirm = None;
                Self::quit(ctx);
            }
            Some(Confirm::CloseTab(id)) if !self.docs.iter().any(|d| d.id == id && d.unsaved()) => {
                self.confirm = None;
                if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                    self.close(i);
                }
            }
            _ => {}
        }
        let (asked, minimized) = ctx.input(|i| (i.viewport().close_requested(), i.viewport().minimized == Some(true)));
        let mut ask = None;
        // Marks look like something was taken out, but the file still has it. When Windows ends nobody waits for that:
        // the file is as it was.
        let marked = if asked && !shutting && !self.quit_after_save { self.docs.iter().position(DocView::only_marked) } else { None };
        if let Some(i) = marked {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // An update that waits for it is called off, too.
            self.stay();
            (self.settings_open, self.converter.open) = (false, false);
            self.books_open = false;
            self.activate(i);
            self.say(tr(MARKED), true, ctx.input(|i| i.time));
            if minimized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        } else if asked {
            if unsaved && !self.quit_confirmed {
                ask = Some(Confirm::Quit);
            } else if busy && !self.quit_anyway {
                ask = Some(Confirm::Wait);
            }
            if ask.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        if shutting && unsaved && !self.quit_confirmed {
            ask = Some(Confirm::Quit);
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if ask.is_some() {
            self.confirm = ask;
            if minimized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        self.tell_windows();
    }

    /// Whether Windows may shut down now. It is held up only while the question about unsaved changes is open, or
    /// they are being saved.
    fn tell_windows(&self) {
        let unsaved = self.unsaved() > 0 && !self.quit_confirmed;
        shutdown::set_unsaved(unsaved);
        if !unsaved || !(self.quit_after_save || self.confirm == Some(Confirm::Quit)) {
            shutdown::answered();
        }
    }

    /// The settings as they are to be when Shorui closes: where each file was left, and the open tabs for next time.
    fn leaving(&self) -> Settings {
        let mut s = self.settings.clone();
        for d in self.docs.iter().filter(|d| d.error.is_none() && !d.loading && d.n() > 0) {
            s.note_place(&d.path, d.current, d.zoom, d.n());
        }
        s.session = if s.restore_session {
            // One that is still opening, or waits for its password, keeps the place it had.
            let place = |d: &DocView| if d.loading { d.restore.unwrap_or((0, 0.0)) } else { (d.current, d.zoom) };
            let open = self.docs.iter().filter(|d| d.error.is_none());
            open.map(|d| (d.path.clone(), place(d).0, place(d).1)).collect()
        } else {
            Vec::new()
        };
        s.books = self.books_open;
        s
    }

    fn invalidate_requests(&mut self) {
        self.gens.tile.fetch_add(1, Ordering::Relaxed);
        self.gens.thumb.fetch_add(1, Ordering::Relaxed);
        for d in &mut self.docs {
            d.pending.clear();
            d.thumb_pending.clear();
        }
    }

    fn books(&mut self, ctx: &egui::Context) -> &mut Books {
        self.books.get_or_insert_with(|| {
            let books = Books::new(ctx);
            shutdown::shelf(books.keeper());
            books
        })
    }

    fn open(&mut self, path: PathBuf) {
        self.books_open = false;
        let path = std::path::absolute(&path).unwrap_or(path);
        let key = |p: &Path| p.to_string_lossy().to_lowercase();
        if let Some(i) = self.docs.iter().position(|d| key(&d.path) == key(&path)) {
            if self.docs[i].error.is_none() {
                self.activate(i);
                return;
            }
            // It didn't open before: try again.
            self.close(i);
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut doc = DocView::new(id, path.clone());
        doc.two_page = self.settings.two_page;
        if self.selftest.is_none() {
            doc.restore = self.settings.place(&path);
            self.settings.remember(&path);
            self.settings.save();
        }
        self.docs.push(doc);
        let _ = self.req.send(Req::Open { id, path, password: None });
        self.activate(self.docs.len() - 1);
    }

    /// PDFs become tabs. Books go on the shelf, and one of them opens.
    fn open_all(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let (books, pdfs): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| books::is_book(f));
        for f in pdfs {
            self.open(f);
        }
        if !books.is_empty() {
            self.set_present(ctx, false);
            self.books_open = true;
            let read = books.len() == 1;
            self.books(ctx).add(books, read);
        }
    }

    fn set_full(&mut self, ctx: &egui::Context, on: bool) {
        if self.full != on {
            self.full = on;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
            if let Some(b) = &self.books {
                b.event(serde_json::json!({"type": "full", "on": on}));
            }
        }
    }

    /// What the Books page wants from the window.
    fn book_wishes(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        for w in self.books.as_mut().map(Books::wishes).unwrap_or_default() {
            let books = self.books.as_ref().expect("it just answered");
            match w {
                Wish::AddFiles => {
                    if let Some(files) = rfd::FileDialog::new().add_filter(tr("Books, PDFs and documents"), &[&books::KINDS[..], &books::PAPERS].concat()).add_filter(tr("Books"), &books::KINDS).pick_files() {
                        let read = files.len() == 1;
                        books.add(files, read);
                    }
                }
                Wish::AddFolder => {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        books.add_folder(dir);
                    }
                }
                Wish::SaveNotes(name, text) => {
                    let name: String = name.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { ' ' } else { c }).take(120).collect();
                    let dialog = rfd::FileDialog::new().add_filter("Markdown", &["md"]).add_filter(tr("Text||kind of file"), &["txt"]);
                    if let Some(p) = dialog.set_file_name(format!("{}.md", name.trim())).save_file() {
                        books.say(&match settings::write_safely(&p, text.as_bytes(), None) {
                            Ok(()) => tr("Notes saved.").to_string(),
                            Err(e) => {
                                shorui_problems::not_saved(&e);
                                fill("The notes couldn't be saved: {why}", &[("why", &e)])
                            }
                        });
                    }
                }
                Wish::Convert(files) => actions.push(Action::Convert(files)),
                // On the shelf, everything it can show goes on the shelf.
                Wish::Dropped(files) => {
                    let (ours, other): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| books::takes(f));
                    if !ours.is_empty() {
                        let read = ours.len() == 1;
                        books.add(ours, read);
                    }
                    actions.extend((!other.is_empty()).then_some(Action::OpenFiles(other)));
                }
                Wish::Tab(file) => {
                    self.books_open = false;
                    actions.push(Action::Open(file));
                }
                Wish::SaveFile { file, print: true, .. } => {
                    // The dialog runs on its own thread so the window stays alive.
                    let (req, jobs) = (self.req.clone(), self.jobs.clone());
                    std::thread::spawn(move || {
                        let Ok((id, sheets)) = crate::render::pages::open(&file, None) else { return };
                        if let Some(job) = crate::print::dialog(sheets.sizes.len() as u32) {
                            jobs.fetch_add(1, Ordering::Relaxed);
                            let _ = req.send(Req::Print { id, job });
                        }
                        crate::render::pages::close(id);
                    });
                }
                Wish::SaveFile { file, of, name, .. } => {
                    let name: String = name.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { ' ' } else { c }).collect();
                    let ending = name.rsplit('.').next().unwrap_or("pdf").to_string();
                    if let Some(p) = rfd::FileDialog::new().add_filter(ending.to_uppercase(), &[&ending]).set_file_name(name.trim()).save_file() {
                        self.shelf_copy(ctx, &file, of, p);
                    }
                }
                Wish::Insert(at) => {
                    if let Some(p) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_file() {
                        books.insert(p, at);
                    }
                }
                Wish::Title(t) => self.book_title = t,
                Wish::FullScreen(on) => actions.push(Action::FullScreen(on)),
                Wish::Key(k) => actions.extend(match k.as_str() {
                    "open" => Some(Action::OpenDialog),
                    "settings" => Some(Action::Settings),
                    "pdfs" => Some(Action::Books(false)),
                    "dictionary" => Some(Action::Lookup(lookup::Ask::Settings)),
                    "convert" => Some(Action::Convert(Vec::new())),
                    "tab" if !self.docs.is_empty() => Some(Action::Books(false)),
                    _ => None,
                }),
                Wish::Aloud(_) | Wish::Event(_) | Wish::Ready | Wish::Broken => {}
            }
        }
    }

    /// The Books page, over the whole area below the tabs.
    fn books_area(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let rect = ui.max_rect();
        let ctx = ui.ctx().clone();
        // A page that gets the keyboard before the window is on screen leaves the title bar grey.
        if ctx.cumulative_pass_nr() < 4 {
            return ctx.request_repaint();
        }
        let covered = self.settings_open || self.converter.open || self.update_popup || self.confirm.is_some() || self.password_prompt.is_some();
        let px = ctx.pixels_per_point();
        let at = |v: f32| (v * px).round() as i32;
        let books = self.books(&ctx);
        books.place(frame, [at(rect.min.x), at(rect.min.y), at(rect.width()), at(rect.height())], !covered);
        if books.failed {
            let galley = ui.painter().layout(tr("Books need Microsoft's WebView2, which is missing on this PC.").into(), theme::body(), INK, (rect.width() - 2.0 * MARGIN).max(80.0));
            let at = rect.center() - vec2(galley.size().x / 2.0, 12.0 + galley.size().y);
            voice::alarm(ui, Rect::from_min_size(at, galley.size()), galley.text());
            ui.painter().galley(at, galley, INK);
            let button = Rect::from_center_size(rect.center() + vec2(0.0, 20.0), vec2(140.0, 32.0));
            if ui.put(button, egui::Button::new(RichText::new(tr("Get WebView2")).font(theme::label()))).clicked() {
                settings::open_url("https://developer.microsoft.com/microsoft-edge/webview2/consumer/");
            }
        } else if !covered && ctx.input(|i| i.viewport().focused == Some(true)) {
            // Back from another window, say: the page is what you type into.
            books.focus();
        }
    }

    fn activate(&mut self, i: usize) {
        if i >= self.docs.len() || i == self.active {
            return;
        }
        self.active = i;
        self.invalidate_requests();
        let d = &mut self.docs[i];
        if d.search_open && !d.search_done && d.search_stamp != self.gens.search.load(Ordering::Relaxed) {
            // A search in another tab cut this one short.
            start_search(d, &self.req, &self.gens);
        }
        // Tabs in the background keep only so many drawn pages.
        loop {
            let total: usize = self.docs.iter().enumerate().filter(|(k, _)| *k != i).map(|(_, d)| d.tile_bytes).sum();
            if total <= HIDDEN_BUDGET {
                break;
            }
            let hidden = self.docs.iter_mut().enumerate().filter(|(k, _)| *k != i).map(|(_, d)| d);
            let Some(d) = hidden.max_by_key(|d| d.tile_bytes) else { break };
            d.tiles.clear();
            d.tile_bytes = 0;
        }
    }

    fn close(&mut self, i: usize) {
        if i >= self.docs.len() {
            return;
        }
        let d = self.docs.remove(i);
        self.aloud.gone(d.id);
        let _ = self.req.send(Req::Close { id: d.id });
        if d.error.is_none() && !d.loading && d.n() > 0 {
            self.closed.push((d.path.clone(), d.current, d.zoom));
            if self.selftest.is_none() {
                self.settings.note_place(&d.path, d.current, d.zoom, d.n());
                self.settings.save();
            }
        }
        if self.active > i || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.invalidate_requests();
    }

    /// Night reading on or off. Every page image is drawn again in the new colours.
    fn set_night(&mut self, on: bool) {
        self.settings.night = on;
        if self.selftest.is_none() {
            self.settings.save();
        }
        self.gens.night.store(on, Ordering::Relaxed);
        for d in &mut self.docs {
            d.tiles.clear();
            d.tile_bytes = 0;
            d.thumbs.clear();
            d.complete = false;
        }
        self.covers.clear();
        self.cover_pending.clear();
        self.invalidate_requests();
    }

    /// Presentation mode: full screen, one page (or pair) at a time, fitted and centred.
    fn set_present(&mut self, ctx: &egui::Context, on: bool) {
        match (on, self.present) {
            (true, None) => {
                let Some(d) = self.docs.get_mut(self.active).filter(|d| !d.loading && d.n() > 0) else { return };
                self.present = Some((d.id, d.fit, d.zoom));
                d.fit = Fit::Page;
                d.sel = None;
                d.crop = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
            }
            (false, Some((id, fit, zoom))) => {
                self.present = None;
                if let Some(d) = self.doc_by_id(id) {
                    let page = d.current;
                    d.fit = fit;
                    if fit == Fit::None {
                        d.zoom = zoom;
                    }
                    d.go_to(page);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            _ => {}
        }
    }

    /// Switches the OCR engine. Pages are read again by the new one as they are needed.
    fn use_engine(&mut self, kind: Kind) {
        self.settings.ocr_engine = kind;
        let _ = self.req.send(Req::OcrEngine(kind));
        if let Ok(mut s) = self.gens.ocr_status.lock() {
            *s = Default::default();
        }
        for d in &mut self.docs {
            d.texts.clear();
            d.text_pending.clear();
        }
    }

    /// Takes progress from a neural OCR download.
    fn poll_download(&mut self, now: f64) {
        while let Ok(p) = self.pack_rx.try_recv() {
            match p {
                neural::Progress::Bytes { done, total } => {
                    if let Some(d) = &mut self.ocr_download {
                        (d.1, d.2) = (done, total);
                    }
                }
                neural::Progress::Done(kind) => {
                    self.ocr_download = None;
                    self.use_engine(kind);
                    self.settings.save();
                    self.say(tr("Neural OCR is ready."), false, now);
                }
                neural::Progress::Failed(e) => {
                    self.ocr_download = None;
                    self.ocr_error = Some(e);
                }
                neural::Progress::Dictionary => {}
            }
        }
    }

    /// Says so once it worked, in the next frame (`ForWindows`).
    fn copy(&mut self, ctx: &egui::Context, text: String) {
        ctx.copy_text(text);
        self.say_copied = true;
        ctx.request_repaint();
    }

    /// What became of the last copy. Text from a field or a label says something only if it didn't work.
    fn copied(&mut self, now: f64) {
        match self.copied.result.swap(NOTHING, Ordering::Relaxed) {
            NOTHING => return,
            FAILED => self.say(tr(crate::problem_page::NOT_COPIED), true, now),
            _ if self.say_copied => self.say(tr("Copied."), false, now),
            _ => {}
        }
        self.say_copied = false;
    }

    fn say(&mut self, text: impl Into<String>, error: bool, now: f64) {
        if let Some(b) = self.books.as_ref().filter(|_| self.books_open) {
            // The page would lie over it.
            return b.say(&text.into());
        }
        let text = text.into();
        let long = text.len() > 60;
        self.toast = Some(Toast { text, until: now + if error || long { 6.0 } else { 2.0 }, error });
    }

    fn drain(&mut self, ctx: &egui::Context, now: f64) {
        let frame = self.frame;
        let dark = self.gens.night.load(Ordering::Relaxed);
        while let Ok(done) = self.aside_rx.try_recv() {
            self.jobs.fetch_sub(1, Ordering::Relaxed);
            match done {
                Aside::Copy(saved) => {
                    if saved.is_err() && self.confirm == Some(Confirm::Wait) {
                        self.stay();
                    }
                    if let Some(b) = &self.books {
                        b.say(&saved.map_or_else(|e| fill("The copy couldn't be saved: {why}", &[("why", &e)]), |()| tr("Saved.").into()));
                    }
                }
                Aside::Engines(whole) => {
                    self.ocr_removing = false;
                    if !whole {
                        self.say(tr("Some engine files stayed in the OCR folder. Shorui will retry busy files next time. Unverified files stay."), true, now);
                    }
                }
            }
        }
        while let Ok(r) = self.resp.try_recv() {
            match r {
                Resp::Fatal(e) => self.fatal = Some(e),
                Resp::Opened { id, sizes, outline } => {
                    let opened_ms = self.t0.elapsed().as_secs_f64() * 1000.0;
                    if let Some(t) = &mut self.selftest {
                        t.log += &format!("document opened at {opened_ms:.1} ms, {} pages\n", sizes.len());
                    }
                    if let Some(d) = self.doc_by_id(id) {
                        d.loading = false;
                        d.set_sizes(sizes, 0);
                        d.outline = outline;
                    }
                }
                Resp::OpenFailed { id, error, needs_password, missing } => {
                    if needs_password {
                        let wrong = self.doc_by_id(id).is_some_and(|d| d.password.is_some());
                        // A wrong password asks again at once; other files wait their turn.
                        if wrong { self.locked.push_front((id, true)) } else { self.locked.push_back((id, false)) }
                    } else if let Some(i) = self.docs.iter().position(|d| d.id == id && d.restored && missing) {
                        self.close(i);
                    } else if let Some(d) = self.doc_by_id(id) {
                        d.loading = false;
                        d.error = Some(error);
                    }
                }
                Resp::Tile { id, epoch, night, page, scale, tx, ty, tex, bytes } => {
                    if let Some(d) = self.doc_by_id(id) {
                        if d.epoch == epoch && night == dark {
                            d.insert_tile(page, Tile { scale, tx, ty, tex, bytes, used: frame }, frame);
                        }
                    }
                }
                Resp::Thumb { id, epoch, night, page, tex } => {
                    if let Some(d) = self.doc_by_id(id) {
                        if d.epoch == epoch && night == dark {
                            d.thumb_pending.remove(&page);
                            d.thumbs.insert(page, tex);
                        }
                    }
                }
                Resp::Text { id, epoch, page, text } => {
                    if let Some(d) = self.doc_by_id(id) {
                        if d.epoch == epoch {
                            d.text_pending.remove(&page);
                            d.texts.insert(page, text);
                        }
                    }
                }
                Resp::Marks { id, epoch, page, items } => {
                    if let Some(d) = self.doc_by_id(id).filter(|d| d.epoch == epoch) {
                        d.drawing.arrived(page, items);
                    }
                }
                Resp::Hits { id, stamp, page, hits } => {
                    if let Some(d) = self.doc_by_id(id) {
                        if d.search_stamp == stamp && d.hits.len() < 50_000 {
                            let first = d.hits.len();
                            d.hits.extend(hits.into_iter().map(|f| Hit {
                                page,
                                rects: f.rects,
                                before: f.before,
                                matched: f.matched,
                                after: f.after,
                            }));
                            // Land on the first match at or after the page being read.
                            if d.active_hit.is_none() && page >= d.current {
                                d.land(first);
                            }
                        }
                    }
                }
                Resp::Cropped { id, epoch, pages } => {
                    if let Some(d) = self.doc_by_id(id).filter(|d| d.epoch == epoch) {
                        d.cropped.extend(pages);
                    }
                }
                Resp::Fields { id, epoch, page, fields, signed, other } => {
                    let Self { docs, req, .. } = self;
                    if let Some(d) = docs.iter_mut().find(|d| d.id == id && d.epoch == epoch) {
                        (d.forms.signed, d.forms.other) = (signed, other);
                        match d.forms.found(page, d.n(), fields) {
                            Some((page, field)) => d.begin_field(page, field),
                            None => d.look_on(req),
                        }
                    }
                }
                Resp::Final { id } => {
                    if let Some(d) = self.doc_by_id(id) {
                        (d.can_undo, d.can_redo) = (false, false);
                        d.cut_for_good = true;
                    }
                }
                Resp::SearchReading { id, stamp, page } => {
                    if let Some(d) = self.doc_by_id(id) {
                        if d.search_stamp == stamp {
                            d.search_reading = Some(page);
                        }
                    }
                }
                // Asked for again already.
                Resp::Cover { night, .. } if night != dark => {}
                Resp::Cover { path, tex, pages, .. } => {
                    self.cover_pending.remove(&path);
                    if pages > 0 {
                        if let Some(r) = self.settings.recent.iter_mut().find(|r| r.path == path && r.pages == 0) {
                            r.pages = pages;
                        }
                    }
                    self.covers.insert(path, (tex, pages));
                }
                Resp::SearchDone { id, stamp } => {
                    if let Some(d) = self.doc_by_id(id) {
                        if d.search_stamp == stamp {
                            d.search_done = true;
                            d.search_reading = None;
                            if d.active_hit.is_none() && !d.hits.is_empty() {
                                d.land(0);
                            }
                        }
                    }
                }
                Resp::Copied(text) => {
                    self.last_copied = Some(text.clone());
                    if !text.is_empty() {
                        self.clipboard = Some(text);
                    }
                }
                Resp::Edited { id, epoch, sizes, outline, pages, moved, note, can_undo, can_redo } => {
                    let Self { docs, req, gens, close_menus, aloud, .. } = self;
                    if let Some(d) = docs.iter_mut().find(|d| d.id == id) {
                        match pages {
                            // Only annotations changed: redraw just those pages.
                            Some(pages) => {
                                d.epoch = epoch;
                                for p in &pages {
                                    if let Some(list) = d.tiles.remove(p) {
                                        d.tile_bytes -= list.iter().map(|t| t.bytes).sum::<usize>();
                                    }
                                    d.thumbs.remove(p);
                                    d.texts.remove(p);
                                    d.forms.forget(Some(*p));
                                }
                                d.drawing.changed(&pages);
                                // Answers still on their way are for the old epoch: ask again.
                                d.text_pending.clear();
                                d.asked_cropped = false;
                                d.complete = false;
                                d.sel = None;
                            }
                            // The page list changed: lay everything out again.
                            None => {
                                // What was begun on a page stays on it. A line ends there: the page may be somewhere else now.
                                d.end_stroke(req);
                                d.end_typing(req);
                                d.end_field(req);
                                d.menu_at = None;
                                aloud.gone(id);
                                d.set_sizes(sizes, epoch);
                                d.outline = outline;
                                if moved {
                                    // The numbers stand for other pages now.
                                    d.selected.clear();
                                    d.picked = false;
                                    d.drag_pages = None;
                                    d.drop_before = None;
                                    *close_menus = true;
                                }
                                d.clamp_scroll();
                                if d.search_open && !d.query.trim().is_empty() {
                                    start_search(d, req, gens);
                                    d.search_still = true;
                                }
                            }
                        }
                        d.dirty = true;
                        d.can_undo = can_undo;
                        d.can_redo = can_redo;
                    }
                    self.invalidate_requests();
                    if !note.is_empty() {
                        self.say(tr(note), false, now);
                    }
                }
                Resp::Notice { text, error } => {
                    if error && self.confirm == Some(Confirm::Wait) {
                        self.stay();
                    }
                    self.say(text, error, now);
                }
                Resp::Searchable { step } => self.scan_copy = step,
                Resp::EditFailed { error } => self.say(fill("Can't change this page. {why}", &[("why", &error)]), true, now),
                Resp::EditDone { id } => {
                    if let Some(d) = self.doc_by_id(id) {
                        d.waiting = d.waiting.saturating_sub(1);
                        if d.waiting == 0 {
                            d.cutting = false;
                            d.drawing.settled();
                        }
                    }
                }
                Resp::JobDone => {
                    self.jobs.fetch_sub(1, Ordering::Relaxed);
                }
                Resp::Saved { id, path } => {
                    let mut close = None;
                    // The start screen's picture is of the file before, perhaps with what was redacted.
                    self.covers.remove(&path);
                    // The shelf has one too. Without a shelf there is nothing to look at.
                    if self.doc_by_id(id).is_some_and(|d| std::mem::take(&mut d.cut_for_good))
                        && crate::settings::folder().is_some_and(|f| f.join("books/shelf.json").is_file())
                    {
                        self.books(ctx).redacted(&path);
                    }
                    if self.selftest.is_none() && self.docs.iter().any(|d| d.id == id && d.path != path) {
                        self.settings.remember(&path);
                        self.settings.save();
                    }
                    if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                        let d = &mut self.docs[i];
                        d.dirty = false;
                        // The question about it was answered, or it has none any more.
                        d.forms.agreed = true;
                        d.title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        d.path = path;
                        if std::mem::take(&mut d.close_after_save) {
                            if d.waiting == 0 {
                                close = Some(i);
                            } else {
                                // Changed again after that: ask about it.
                                self.to_close.push_front(id);
                            }
                        }
                    }
                    self.say(tr("Saved."), false, now);
                    if let Some(i) = close {
                        self.close(i);
                    }
                }
                Resp::Signed { id } => self.signed.push_back(id),
                Resp::SaveFailed { id, error } => {
                    self.not_saved(id);
                    self.say(fill("Can't save. {why}", &[("why", &error)]), true, now);
                }
            }
        }
    }

    /// Quitting was called off, and with it an update that waited for it.
    fn stay(&mut self) {
        self.quit_after_save = false;
        self.quit_confirmed = false;
        self.confirm.take_if(|c| *c == Confirm::Wait);
        if self.setup.take().is_some() {
            if let Some(version) = self.settings.update_found.clone() {
                self.update = Update::Available(version);
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        // With the keyboard on the page, its keys are for the page.
        let page = self.docs.get(self.active).and_then(|d| d.read);
        let typing = ctx.memory(|m| m.focused().is_some_and(|f| Some(f) != page));
        let modal = self.confirm.is_some() || self.password_prompt.is_some() || self.settings_open || self.note_prompt.is_some() || self.converter.open;
        if modal {
            return;
        }
        let typing = self.lookup_keys(ctx) || typing;
        let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        if self.present.is_none() && ctx.input_mut(|i| i.consume_key(ctrl_shift, Key::B)) {
            actions.push(Action::Books(!self.books_open));
            return;
        }
        // Before Ctrl+U or U alone, which would take it too.
        if self.present.is_none() && !self.books_open && !self.docs.is_empty() && ctx.input_mut(|i| i.consume_key(ctrl_shift, Key::U)) {
            actions.push(Action::Aloud(Ask::Start));
            return;
        }
        // Before Ctrl+E, which would take it too.
        if self.present.is_none() && ctx.input_mut(|i| i.consume_key(ctrl_shift, Key::E)) {
            if !self.books_open && !self.docs.is_empty() {
                actions.push(Action::ToggleEditing);
            }
            return;
        }
        if self.present.is_none() && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::E)) {
            actions.push(Action::Convert(self.docs.get(self.active).filter(|_| !self.books_open).map(|d| d.path.clone()).into_iter().collect()));
            return;
        }
        if self.books_open {
            // The page has its own keys. These are for when it isn't the one typed into.
            ctx.input_mut(|i| {
                if i.consume_key(Modifiers::COMMAND, Key::O) {
                    actions.push(Action::OpenDialog);
                }
                if i.consume_key(Modifiers::COMMAND, Key::Comma) {
                    actions.push(Action::Settings);
                }
                if i.consume_key(Modifiers::COMMAND, Key::W) || i.consume_key(Modifiers::NONE, Key::Escape) {
                    actions.push(Action::BookBack);
                }
                if !self.docs.is_empty() && i.consume_key(Modifiers::CTRL, Key::Tab) {
                    actions.push(Action::Books(false));
                }
            });
            return;
        }
        if self.present.is_some() {
            // Presentation mode: keys turn pages; Esc or F5 goes back.
            ctx.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::Escape) || i.consume_key(Modifiers::NONE, Key::F5) {
                    actions.push(Action::Present(false));
                }
                // Before Space alone, which would take it too.
                if i.consume_key(Modifiers::SHIFT, Key::Space) {
                    actions.push(Action::Step(-1));
                }
                for key in [Key::ArrowRight, Key::ArrowDown, Key::PageDown, Key::Space, Key::Enter, Key::N] {
                    if i.consume_key(Modifiers::NONE, key) {
                        actions.push(Action::Step(1));
                    }
                }
                for key in [Key::ArrowLeft, Key::ArrowUp, Key::PageUp, Key::Backspace, Key::P] {
                    if i.consume_key(Modifiers::NONE, key) {
                        actions.push(Action::Step(-1));
                    }
                }
                if i.consume_key(Modifiers::NONE, Key::Home) {
                    actions.push(Action::GoTo(0));
                }
                if i.consume_key(Modifiers::NONE, Key::End) {
                    actions.push(Action::GoTo(u32::MAX));
                }
            });
            return;
        }
        let cropping = self.docs.get(self.active).is_some_and(|d| d.crop.is_some());
        if self.docs.get(self.active).is_some_and(|d| d.redact.is_some()) && !typing && !egui::Popup::is_any_open(ctx) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            actions.push(Action::RedactEnd);
        }
        if let Some(d) = self.docs.get(self.active).filter(|d| !d.loading && d.n() > 0) {
            let tool = Some(self.tool).filter(|_| self.pen && !cropping && d.redact.is_none() && self.present.is_none());
            actions.extend(draw::keys(ctx, &d.drawing, tool, typing, d.sel.is_some(), d.search_open).into_iter().map(Action::Draw));
        }
        if cropping && !typing && !egui::Popup::is_any_open(ctx) {
            ctx.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    actions.push(Action::CropNow);
                }
                if i.consume_key(Modifiers::NONE, Key::Escape) {
                    actions.push(Action::CropEnd);
                }
            });
        }
        ctx.input_mut(|i| {
            if i.consume_key(ctrl_shift, Key::T) {
                actions.push(Action::ReopenClosed);
            }
            if i.consume_key(Modifiers::NONE, Key::F5) {
                actions.push(Action::Present(true));
            }
            if i.consume_key(Modifiers::COMMAND, Key::O) {
                actions.push(Action::OpenDialog);
            }
            if i.consume_key(ctrl_shift, Key::S) {
                actions.push(Action::SaveAs);
            }
            if i.consume_key(Modifiers::COMMAND, Key::S) {
                actions.push(Action::Save);
            }
            if i.consume_key(Modifiers::COMMAND, Key::W) {
                actions.push(Action::Close(self.active));
            }
            if i.consume_key(Modifiers::COMMAND, Key::P) {
                actions.push(Action::Print);
            }
            if i.consume_key(Modifiers::COMMAND, Key::Comma) {
                actions.push(Action::Settings);
            }
            if i.consume_key(Modifiers::COMMAND, Key::F) {
                actions.push(Action::SearchOpen);
            }
            if i.consume_key(Modifiers::SHIFT, Key::F3) {
                actions.push(Action::SearchStep(-1));
            }
            if i.consume_key(Modifiers::NONE, Key::F3) {
                actions.push(Action::SearchStep(1));
            }
            if self.docs.get(self.active).is_some_and(|d| d.search_open) && i.consume_key(Modifiers::NONE, Key::Escape) {
                actions.push(Action::SearchClose);
            }
            if i.consume_key(Modifiers::COMMAND, Key::B) {
                actions.push(Action::ToggleSidebar);
            }
            if i.consume_key(ctrl_shift, Key::R) {
                actions.push(Action::Rotate(false, None));
            }
            if i.consume_key(Modifiers::COMMAND, Key::R) {
                actions.push(Action::Rotate(true, None));
            }
            if i.consume_key(Modifiers::COMMAND, Key::Plus) || i.consume_key(Modifiers::COMMAND, Key::Equals) {
                actions.push(Action::ZoomStep(1));
            }
            if i.consume_key(Modifiers::COMMAND, Key::Minus) {
                actions.push(Action::ZoomStep(-1));
            }
            if i.consume_key(Modifiers::COMMAND, Key::Num0) {
                actions.push(Action::ZoomTo(1.0));
            }
            if i.consume_key(Modifiers::COMMAND, Key::Num1) {
                actions.push(Action::Fit(Fit::Width));
            }
            if i.consume_key(Modifiers::COMMAND, Key::Num3) {
                actions.push(Action::TwoPage);
            }
            if i.consume_key(Modifiers::COMMAND, Key::Num2) {
                actions.push(Action::Fit(Fit::Page));
            }
            if !self.docs.is_empty() {
                let n = self.docs.len();
                if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) {
                    actions.push(Action::Activate((self.active + n - 1) % n));
                }
                if i.consume_key(Modifiers::CTRL, Key::Tab) {
                    actions.push(Action::Activate((self.active + 1) % n));
                }
            }
        });
        if typing {
            return;
        }
        let Some(d) = self.docs.get_mut(self.active) else { return };
        if d.loading || d.n() == 0 {
            return;
        }
        let page_step = (d.view.y - 60.0).max(40.0);
        ctx.input_mut(|i| {
            // Shift+Space first: Space alone would take it too.
            if i.consume_key(Modifiers::NONE, Key::PageUp) || i.consume_key(Modifiers::SHIFT, Key::Space) {
                d.scroll.y -= page_step;
                d.moved = Some((d.current, true));
            }
            if i.consume_key(Modifiers::NONE, Key::PageDown) || i.consume_key(Modifiers::NONE, Key::Space) {
                d.scroll.y += page_step;
                d.moved = Some((d.current, true));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                d.scroll.y += 60.0;
                d.moved = Some((d.current, false));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                d.scroll.y -= 60.0;
                d.moved = Some((d.current, false));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                actions.push(Action::Step(1));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                actions.push(Action::Step(-1));
            }
            if i.consume_key(Modifiers::NONE, Key::Home) {
                actions.push(Action::GoTo(0));
            }
            if i.consume_key(Modifiers::NONE, Key::End) {
                actions.push(Action::GoTo(u32::MAX));
            }
            if i.consume_key(Modifiers::COMMAND, Key::A) {
                actions.push(Action::SelectAll);
            }
            if d.sel.is_some() && i.events.iter().any(|e| matches!(e, egui::Event::Copy)) {
                actions.push(Action::Copy);
            }
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y) {
                actions.push(Action::Redo);
            }
            if i.consume_key(Modifiers::COMMAND, Key::Z) {
                actions.push(Action::Undo);
            }
            if i.consume_key(Modifiers::NONE, Key::P) {
                actions.push(Action::TogglePen);
            }
            if i.consume_key(Modifiers::NONE, Key::C) {
                actions.push(if cropping { Action::CropEnd } else { Action::Crop(None) });
            }
            if i.consume_key(Modifiers::NONE, Key::X) {
                actions.push(if d.redact.is_some() { Action::RedactEnd } else if d.sel.is_some() { Action::RedactText } else { Action::Redact });
            }
            if i.consume_key(Modifiers::NONE, Key::N) {
                actions.push(Action::ToggleNight);
            }
            if d.sel.is_some() && i.consume_key(Modifiers::NONE, Key::U) {
                actions.push(Action::Markup(Markup::Underline));
            }
            if d.sel.is_some() && i.consume_key(Modifiers::NONE, Key::S) {
                actions.push(Action::Markup(Markup::Strikeout));
            }
            if d.sel.is_some() && i.consume_key(Modifiers::NONE, Key::H) {
                actions.push(Action::Markup(Markup::Highlight));
            }
            if d.sel.is_some() && i.consume_key(Modifiers::NONE, Key::Escape) {
                d.sel = None;
            }
            if i.consume_key(Modifiers::NONE, Key::Delete) && !d.selected.is_empty() {
                actions.push(Action::Delete(None));
            }
        });
        d.clamp_scroll();
    }

    fn apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        let now = ctx.input(|i| i.time);
        // Whatever is done next, what was typed on a page counts.
        if actions.iter().any(|a| !matches!(a, Action::Draw(_))) {
            self.docs.iter_mut().for_each(|d| d.end_typing(&self.req));
        }
        for a in actions {
            // The one place every way of changing pages comes through.
            let a = if a.edits_pages() && !self.settings.editing { Action::NeedsEditing } else { a };
            // What was typed into a field belongs to the document before anything else happens to it.
            if !matches!(a, Action::Field(..)) {
                let Self { docs, req, .. } = self;
                docs.iter_mut().for_each(|d| d.end_field(req));
            }
            let doc = if let Action::Close(i) = a { i } else { self.active };
            if matches!(a, Action::Save | Action::SaveAs | Action::Close(_) | Action::Print | Action::Extract(_) | Action::Searchable) && self.docs.get(doc).is_some_and(DocView::only_marked) {
                self.say(tr(MARKED), true, now);
                continue;
            }
            match a {
                Action::NeedsEditing => {
                    if !self.docs.is_empty() {
                        self.say(tr("Editing is off. Ctrl+Shift+E turns it on."), false, now);
                    }
                }
                Action::ToggleEditing => {
                    self.settings.editing = !self.settings.editing;
                    self.docs.iter_mut().for_each(|d| (d.crop, d.redact) = (None, None));
                    if self.selftest.is_none() {
                        self.settings.save();
                    }
                    self.say(if self.settings.editing { tr("Editing is on. Pages can be changed.") } else { tr("Editing is off.") }, false, now);
                }
                Action::Aloud(a) => self.aloud_ask(ctx, a),
                Action::Lookup(a) => self.lookup_ask(ctx, a),
                Action::OpenDialog => {
                    let mut kinds = vec!["pdf"];
                    kinds.extend(books::KINDS);
                    let dialog = rfd::FileDialog::new().add_filter(tr("PDFs and books"), &kinds).add_filter("PDF", &["pdf"]).add_filter(tr("Books"), &books::KINDS);
                    let files = dialog.pick_files().unwrap_or_default();
                    self.open_all(ctx, files);
                }
                Action::Open(p) => self.open_all(ctx, vec![p]),
                Action::OpenFiles(files) => {
                    // What Shorui doesn't show, it may still convert.
                    let (show, other): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| books::is_book(f) || convert::kinds::of(f).is_none_or(|k| k.0 == "pdf"));
                    self.open_all(ctx, show);
                    if !other.is_empty() {
                        self.converter.show(other);
                    }
                }
                Action::Convert(files) => {
                    self.set_full(ctx, false);
                    self.converter.show(files);
                }
                Action::Books(on) => {
                    self.books_open = on;
                    if on {
                        self.books(ctx);
                    }
                }
                Action::FullScreen(on) => self.set_full(ctx, on),
                Action::BookBack => {
                    if let Some(b) = &self.books {
                        b.event(serde_json::json!({"type": "back"}));
                    }
                }
                Action::Save => {
                    if let Some(d) = self.docs.get(self.active) {
                        if d.unsaved() {
                            self.job(Req::Save { id: d.id, path: d.path.clone(), over: false });
                        } else if !d.loading && d.error.is_none() {
                            self.say(tr("Nothing to save."), false, now);
                        }
                    }
                }
                Action::SaveAs => {
                    if let Some(id) = self.docs.get(self.active).filter(|d| !d.loading && d.error.is_none()).map(|d| d.id) {
                        self.save_as(id);
                    }
                }
                Action::Close(i) => {
                    if let Some(d) = self.docs.get(i) {
                        if d.unsaved() {
                            self.confirm = Some(Confirm::CloseTab(d.id));
                        } else {
                            self.close(i);
                        }
                    }
                }
                Action::CloseOthers(keep, right) => {
                    let others = menu::others(self.docs.len(), keep, right);
                    if let Some(&i) = others.iter().find(|i| self.docs[**i].only_marked()) {
                        self.activate(i);
                        self.say(tr(MARKED), true, now);
                        continue;
                    }
                    let list: Vec<DocId> = others.into_iter().map(|i| self.docs[i].id).collect();
                    if self.docs.get(self.active).is_some_and(|d| list.contains(&d.id)) {
                        self.activate(keep);
                    }
                    self.to_close.clear();
                    for id in list {
                        match self.docs.iter().position(|d| d.id == id) {
                            Some(i) if self.docs[i].unsaved() => self.to_close.push_back(id),
                            Some(i) => self.close(i),
                            None => {}
                        }
                    }
                }
                Action::Activate(i) => self.activate(i),
                Action::ToggleSidebar => {
                    self.sidebar = !self.sidebar;
                    self.settings.sidebar = self.sidebar;
                    self.settings.save();
                }
                Action::Settings => self.settings_open = true,
                Action::SearchOpen => {
                    if let Some(d) = self.doc() {
                        d.search_open = true;
                        d.focus_search = true;
                    }
                }
                Action::FindText(text) => {
                    self.side_tab = SideTab::Results;
                    if let Some(d) = self.docs.get_mut(self.active) {
                        d.search_open = true;
                        d.query = text;
                        // It may begin or end inside a word.
                        d.whole = false;
                        start_search(d, &self.req, &self.gens);
                    }
                }
                Action::CopyText(text) => {
                    self.copy(ctx, text);
                }
                Action::OpenLink(link) => {
                    if menu::opens(&link) {
                        settings::open_url(&link);
                    }
                }
                Action::SearchStep(dir) => {
                    if let Some(d) = self.doc() {
                        let len = d.hits.len() as i64;
                        if len > 0 {
                            let next = match d.active_hit {
                                Some(a) => (a as i64 + dir as i64).rem_euclid(len),
                                None => 0,
                            };
                            d.show_hit(next as usize);
                        }
                    }
                }
                Action::SearchClose => {
                    self.gens.search.fetch_add(1, Ordering::Relaxed);
                    if self.side_tab == SideTab::Results {
                        self.side_tab = SideTab::Pages;
                    }
                    if let Some(d) = self.doc() {
                        d.search_open = false;
                        d.hits.clear();
                        d.active_hit = None;
                        d.search_done = true;
                    }
                }
                Action::Copy => {
                    if let Some(d) = self.docs.get(self.active) {
                        if let Some((from, to)) = d.sel_range() {
                            let _ = self.req.send(Req::Copy { id: d.id, from, to });
                        }
                    }
                }
                Action::Markup(_) | Action::Highlight(_) => {
                    let (kind, color) = match a {
                        Action::Highlight(color) => (Markup::Highlight, color),
                        Action::Markup(Markup::Underline) => (Markup::Underline, [124, 58, 237]),
                        Action::Markup(Markup::Strikeout) => (Markup::Strikeout, [229, 72, 77]),
                        _ => (Markup::Highlight, self.settings.highlight_rgb()),
                    };
                    if let Some((id, Some((from, to)))) = self.docs.get(self.active).map(|d| (d.id, d.sel_range())) {
                        self.edit(id, Edit::Markup { kind, from, to, color });
                    }
                }
                Action::Unhighlight(page, at) => {
                    if let Some(id) = self.docs.get(self.active).map(|d| d.id) {
                        self.edit(id, Edit::RemoveAnnot { page, at: [at.x, at.y] });
                    }
                }
                Action::Undo => {
                    if let Some(id) = self.docs.get(self.active).map(|d| d.id) {
                        self.change(id, Req::Undo { id });
                    }
                }
                Action::Redo => {
                    if let Some(id) = self.docs.get(self.active).map(|d| d.id) {
                        self.change(id, Req::Redo { id });
                        // It may be words that are cut out again.
                        self.docs[self.active].cutting = true;
                        ctx.request_discard("what is cut out isn't told");
                    }
                }
                Action::Print => {
                    if let Some(d) = self.docs.get(self.active).filter(|d| !d.loading && d.n() > 0) {
                        // The dialog runs on its own thread so the document keeps rendering.
                        let (req, jobs, id, pages) = (self.req.clone(), self.jobs.clone(), d.id, d.n());
                        std::thread::spawn(move || {
                            if let Some(job) = crate::print::dialog(pages) {
                                jobs.fetch_add(1, Ordering::Relaxed);
                                let _ = req.send(Req::Print { id, job });
                            }
                        });
                    }
                }
                Action::TogglePen => {
                    self.pen = !self.pen;
                    self.tool = Tool::Pen;
                    if let Some(d) = self.doc() {
                        d.sel = None;
                        d.stroke = None;
                        d.crop = None;
                        d.redact = None;
                        d.drawing.let_go();
                    }
                }
                Action::Draw(what) => {
                    match what {
                        Do::Color(c) => self.settings.drawing.color = c,
                        Do::Width(w) => self.settings.drawing.width = w,
                        Do::Size(s) => self.settings.drawing.size = s,
                        Do::Highlight(i) => self.settings.highlight = i,
                        Do::Tool(tool) => (self.pen, self.tool) = (true, tool),
                        Do::Change(..) => (self.pen, self.tool) = (true, Tool::Select),
                        Do::Done => self.pen = false,
                        _ => {}
                    }
                    if matches!(what, Do::Color(_) | Do::Width(_) | Do::Size(_) | Do::Highlight(_)) && self.selftest.is_none() {
                        self.settings.save();
                    }
                    let Some(d) = self.docs.get_mut(self.active) else { continue };
                    if matches!(what, Do::Tool(_) | Do::Change(..) | Do::Done | Do::EndTyping | Do::Take(..)) {
                        d.end_typing(&self.req);
                        (d.sel, d.stroke) = (None, None);
                    }
                    if matches!(what, Do::Tool(_) | Do::Change(..)) {
                        (d.crop, d.redact) = (None, None);
                    }
                    if let Some(change) = d.drawing.act(what, d.epoch) {
                        d.mark(&self.req, change);
                    }
                }
                Action::NoteAt(page, at) => {
                    self.note_prompt = self.docs.get(self.active).map(|d| (d.id, page, at, String::new(), d.epoch));
                }
                Action::MovePages(pages, before) => {
                    if let Some(d) = self.doc() {
                        d.selected.clear();
                        let (id, edit) = (d.id, Edit::Move { pages, before });
                        self.edit(id, edit);
                    }
                }
                Action::Blank(page, after) => {
                    if let Some(d) = self.doc() {
                        let id = d.id;
                        self.edit(id, Edit::Blank { page, after });
                    }
                }
                Action::InsertPdf(at) => {
                    let Some(id) = self.docs.get(self.active).map(|d| d.id) else { continue };
                    if let Some(path) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_file() {
                        self.edit(id, Edit::Insert { path, at });
                    }
                }
                Action::Extract(only) => {
                    let Some(d) = self.docs.get(self.active) else { continue };
                    let pages = d.targets(only);
                    let stem = d.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    let mut dialog =
                        rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(fill("{name} pages||name of a new file with some pages of that PDF", &[("name", &stem)]) + ".pdf");
                    if let Some(dir) = d.path.parent() {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.save_file() {
                        self.job(Req::Extract { id: d.id, pages, path });
                    }
                }
                Action::Searchable => {
                    let Some(d) = self.docs.get(self.active).filter(|d| !d.loading && d.n() > 0) else { continue };
                    if self.scan_copy.is_some() {
                        self.say(tr(scan_copy::ONE), false, now);
                    } else if let Some(path) = scan_copy::place(&d.path) {
                        self.job(Req::Searchable { id: d.id, path });
                    }
                }
                Action::StopSearchable => {
                    if let Some((id, _)) = self.scan_copy {
                        let _ = self.req.send(Req::StopSearchable { id });
                    }
                }
                Action::TwoPage => {
                    self.settings.two_page = !self.settings.two_page;
                    self.settings.save();
                    let two = self.settings.two_page;
                    for d in &mut self.docs {
                        let page = d.current;
                        d.two_page = two;
                        if !d.loading && d.n() > 0 {
                            d.relayout();
                            d.go_to(page);
                        }
                    }
                }
                Action::ReopenClosed => {
                    if let Some((path, page, zoom)) = self.closed.pop() {
                        let before = self.next_id;
                        self.open(path);
                        if let Some(d) = self.docs.iter_mut().find(|d| d.id == before) {
                            d.restore = Some((page, zoom));
                        }
                    }
                }
                Action::ToggleNight => {
                    let on = !self.settings.night;
                    self.set_night(on);
                }
                Action::Present(on) => self.set_present(ctx, on),
                Action::Step(dir) => {
                    if let Some(d) = self.doc() {
                        let rows = d.row_first.len() as i64;
                        if rows > 0 {
                            let row = d.row_of[d.current as usize] as i64;
                            let next = (row + dir as i64).clamp(0, rows - 1) as usize;
                            d.go_to(d.row_first[next]);
                        }
                    }
                }
                Action::PinRecent(path) => {
                    if let Some(r) = self.settings.recent.iter_mut().find(|r| r.path == path) {
                        r.pinned = !r.pinned;
                    }
                    self.settings.save();
                }
                Action::ForgetRecent(path) => {
                    self.settings.forget(|r| r.path == path);
                    self.settings.save();
                }
                Action::ClearRecent => {
                    self.settings.forget(|r| !r.pinned);
                    self.settings.save();
                }
                Action::ShowInFolder(path) => settings::show_in_folder(&path),
                Action::Side(tab) => self.side_tab = tab,
                Action::ShowHit(i) => {
                    if let Some(d) = self.doc() {
                        d.show_hit(i);
                    }
                }
                Action::SelectAll => {
                    if let Some(d) = self.doc() {
                        if d.n() > 0 {
                            d.sel = Some(((0, 0), (d.n() - 1, u32::MAX)));
                        }
                    }
                }
                Action::ZoomStep(dir) => {
                    if let Some(d) = self.doc() {
                        let z = d.zoom;
                        let next = if dir > 0 {
                            ZOOM_STEPS.iter().copied().find(|&s| s > z * 1.001).unwrap_or(MAX_ZOOM)
                        } else {
                            ZOOM_STEPS.iter().rev().copied().find(|&s| s < z * 0.999).unwrap_or(MIN_ZOOM)
                        };
                        d.fit = Fit::None;
                        d.set_zoom(next, d.view / 2.0, now);
                    }
                }
                Action::ZoomTo(z) => {
                    if let Some(d) = self.doc() {
                        d.fit = Fit::None;
                        d.set_zoom(z, d.view / 2.0, now);
                    }
                }
                Action::Fit(f) => {
                    if let Some(d) = self.doc() {
                        d.fit = f;
                        if f == Fit::Page {
                            let page = d.current;
                            d.set_zoom(d.fit_zoom(f), vec2(d.view.x / 2.0, 0.0), now);
                            d.go_to(page);
                        }
                    }
                }
                Action::GoTo(p) => {
                    if let Some(d) = self.doc() {
                        d.go_to(p);
                    }
                }
                Action::Rotate(clockwise, only) => {
                    if let Some(d) = self.docs.get(self.active).filter(|d| !d.loading && d.n() > 0) {
                        let (id, pages) = (d.id, d.targets(only));
                        self.edit(id, Edit::Rotate { pages, clockwise });
                    }
                }
                Action::Crop(only) => {
                    let Some(d) = self.docs.get_mut(self.active).filter(|d| !d.loading && d.n() > 0) else { continue };
                    let pages = d.targets(only);
                    if !pages.contains(&d.current) {
                        d.go_to(pages[0]);
                    }
                    (d.sel, d.stroke) = (None, None);
                    d.drawing.let_go();
                    d.redact = None;
                    d.crop = Some(Crop::new(if pages.len() > 1 { Scope::Chosen } else { Scope::This }));
                    self.pen = false;
                }
                Action::CropNow => {
                    let Some(d) = self.docs.get_mut(self.active) else { continue };
                    if let Some((page, frame)) = d.crop.as_ref().and_then(|c| c.frame) {
                        let pages = d.crop_pages();
                        d.crop = None;
                        d.edit(&self.req, Edit::Crop { page, frame, pages });
                    }
                }
                Action::Field(page, field) => {
                    let Some(d) = self.docs.get_mut(self.active) else { continue };
                    if d.forms.other {
                        self.say(tr(forms::OTHER), true, now);
                    } else if d.forms.signed && !d.forms.agreed {
                        self.confirm = Some(Confirm::SignedForm(d.id));
                        self.asked_field = Some((page, field));
                    } else {
                        d.end_field(&self.req);
                        d.press_field(&self.req, page, field);
                    }
                }
                Action::Redact | Action::RedactText => {
                    let Some(d) = self.docs.get_mut(self.active).filter(|d| !d.loading && d.n() > 0) else { continue };
                    let mut r = d.redact.take().unwrap_or_default();
                    let whole = d.mark_selected(&mut r);
                    (d.crop, d.stroke, d.sel) = (None, None, None);
                    d.drawing.let_go();
                    d.redact = Some(r);
                    self.pen = false;
                    if !whole {
                        self.say(tr("Not all of that text has been read yet, so nothing was marked. Try again in a moment."), true, now);
                    }
                }
                Action::RedactNow => {
                    if let Some(d) = self.docs.get(self.active).filter(|d| d.only_marked()) {
                        self.confirm = Some(Confirm::Redact(d.id));
                    }
                }
                Action::RedactEnd => {
                    if let Some(d) = self.doc() {
                        d.redact = None;
                    }
                }
                Action::CropEnd => {
                    if let Some(d) = self.doc() {
                        d.crop = None;
                    }
                }
                Action::Uncrop(_) | Action::UncropMeant => {
                    let Some(d) = self.docs.get_mut(self.active).filter(|d| !d.loading && d.n() > 0) else { continue };
                    let pages = if let Action::Uncrop(only) = a { d.targets(only) } else { d.crop_pages() };
                    d.crop = None;
                    d.edit(&self.req, Edit::Uncrop { pages });
                }
                Action::Delete(only) => {
                    let Some(d) = self.docs.get_mut(self.active) else { continue };
                    if d.loading || d.n() == 0 {
                        continue;
                    }
                    let pages = d.targets(only);
                    if pages.len() as u32 >= d.n() {
                        self.say(tr("Can't delete every page."), true, now);
                        continue;
                    }
                    let (id, count) = (d.id, pages.len());
                    d.selected.clear();
                    self.edit(id, Edit::Delete { pages });
                    self.say(words::count("Deleted {n} pages.", count, &[]), false, now);
                }
            }
        }
    }

    fn tab_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_1;
            if theme::toggle_button(ui, Icon::Sidebar, &with_key(tr("Thumbnails"), "Ctrl+B"), self.sidebar && !self.docs.is_empty() && !self.books_open).clicked()
            {
                actions.push(if self.books_open { Action::Books(false) } else { Action::ToggleSidebar });
            }
            if theme::toggle_button(ui, Icon::Book, &with_key(tr("Books"), "Ctrl+Shift+B"), self.books_open).clicked() {
                actions.push(Action::Books(!self.books_open));
            }
            let n = self.docs.len().max(1) as f32;
            let avail = ui.available_width() - 80.0;
            let tab_w = ((avail - SPACE_1 * n) / n).clamp(48.0, 220.0);
            for (i, d) in self.docs.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(tab_w, 30.0), Sense::click());
                let active = i == self.active && !self.books_open;
                let hovered = resp.hovered();
                let name = if d.unsaved() { fill("{title} (edited)", &[("title", &d.title)]) } else { d.title.clone() };
                voice::tab(ui, &resp, active, &name);
                let p = ui.painter();
                let r = CornerRadius::same(RADIUS_MD);
                if active {
                    p.rect_filled(rect, r, ACCENT_DEEP);
                } else if hovered {
                    p.rect_filled(rect, r, BG_300);
                }
                let close_rect = Rect::from_center_size(pos2(rect.max.x - 16.0, rect.center().y), Vec2::splat(20.0));
                let text_rect = Rect::from_min_max(pos2(rect.min.x + SPACE_3, rect.min.y), pos2(close_rect.min.x - 2.0, rect.max.y));
                p.with_clip_rect(text_rect).text(
                    pos2(text_rect.min.x, rect.center().y),
                    Align2::LEFT_CENTER,
                    &d.title,
                    theme::body(),
                    if active || hovered { INK } else { INK_MUTED },
                );
                let close = ui.interact(close_rect, Id::unique(("tab-close", d.id)), Sense::click());
                close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {}", tr("Close"), d.title)));
                voice::ring(ui, &resp, rect, RADIUS_MD);
                voice::ring(ui, &close, close_rect, RADIUS_SM);
                let p = ui.painter();
                if close.hovered() || close.has_focus() {
                    p.rect_filled(close_rect, CornerRadius::same(RADIUS_SM), if active { ACCENT } else { LINE });
                    theme::paint_icon(p, close_rect.center(), Icon::Close, INK);
                } else if d.unsaved() {
                    p.circle_filled(close_rect.center(), 3.5, ACCENT_BRIGHT);
                } else if active || hovered {
                    theme::paint_icon(p, close_rect.center(), Icon::Close, INK_MUTED);
                }
                if close.clicked() || resp.middle_clicked() {
                    actions.push(Action::Close(i));
                } else if resp.clicked() {
                    actions.push(Action::Activate(i));
                }
                // It would open behind the Books page.
                if !self.books_open {
                    menu::show(&resp, 230.0, false, |m| {
                        if m.item(tr("Close"), if active { "Ctrl+W" } else { "" }) {
                            actions.push(Action::Close(i));
                        }
                        if m.item_if(self.docs.len() > 1, tr("Close others"), "") {
                            actions.push(Action::CloseOthers(i, false));
                        }
                        if m.item_if(i + 1 < self.docs.len(), tr("Close to the right"), "") {
                            actions.push(Action::CloseOthers(i, true));
                        }
                        if m.item_if(!self.closed.is_empty(), tr("Reopen closed tab"), "Ctrl+Shift+T") {
                            actions.push(Action::ReopenClosed);
                        }
                        m.line();
                        file_items(m, &d.path, actions);
                    });
                }
                resp.on_hover_text(d.path.display().to_string());
            }
            if theme::icon_button(ui, Icon::Plus, &with_key(tr("Open||button"), "Ctrl+O"), true, false).clicked() {
                actions.push(Action::OpenDialog);
            }
            // Its menu would open behind the Books page.
            if !self.docs.is_empty() && !self.books_open {
                let resp = theme::icon_button(ui, Icon::Clock, tr("Recent files"), true, false);
                egui::Popup::menu(&resp).show(|ui| {
                    ui.set_min_width(260.0);
                    let item = |text: &str| egui::Button::new(RichText::new(text).font(theme::body()));
                    if ui.add_enabled(!self.closed.is_empty(), item(&format!("{}    {}", tr("Reopen closed tab"), words::keys("Ctrl+Shift+T")))).clicked() {
                        actions.push(Action::ReopenClosed);
                    }
                    ui.separator();
                    let mut any = false;
                    self.seen.refresh(&self.settings.recent, ui.ctx());
                    for r in self.seen.there(&self.settings.recent).iter().take(12) {
                        any = true;
                        let name = r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let text = if r.pinned { format!("{name}  \u{2605}") } else { name };
                        if ui.add(item(&text)).on_hover_text(r.path.display().to_string()).clicked() {
                            actions.push(Action::Open(r.path.clone()));
                        }
                    }
                    if !any {
                        ui.add_enabled(false, item(tr("No recent files")));
                    }
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let resp = theme::icon_button(ui, Icon::Gear, &with_key(tr("Settings"), "Ctrl+,"), true, self.settings_open);
                if matches!(self.update, Update::Available(_)) {
                    // A new version is waiting.
                    ui.painter().circle_filled(resp.rect.right_top() + vec2(-7.0, 7.0), 3.5, ACCENT_BRIGHT);
                }
                if resp.clicked() {
                    actions.push(Action::Settings);
                }
                if theme::icon_button(ui, Icon::Convert, &with_key(tr("Convert files"), "Ctrl+E"), true, self.converter.open).clicked() {
                    actions.push(Action::Convert(self.docs.get(self.active).filter(|_| !self.books_open).map(|d| d.path.clone()).into_iter().collect()));
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Self { docs, active, req, gens, pen, settings, .. } = self;
        let (night, editing) = (settings.night, settings.editing);
        let doc = docs.get_mut(*active).filter(|d| !d.loading && d.error.is_none() && d.n() > 0);
        let has = doc.is_some();
        let aloud = doc.as_ref().is_some_and(|d| self.aloud.reads(d.id));
        let wide = ui.available_width();
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_2;
            let sep = |ui: &mut Ui| {
                let (r, _) = ui.allocate_exact_size(vec2(SPACE_2 + 1.0, 20.0), Sense::hover());
                ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, LINE));
            };
            if theme::icon_button(ui, Icon::Open, &with_key(tr("Open||button"), "Ctrl+O"), true, false).clicked() {
                actions.push(Action::OpenDialog);
            }
            let dirty = doc.as_ref().is_some_and(|d| d.unsaved());
            if theme::icon_button(ui, Icon::Save, &with_key(tr("Save||button"), "Ctrl+S"), has && dirty, false).clicked() && dirty {
                actions.push(Action::Save);
            }
            let Some(d) = doc else { return };
            // In a narrow window the Find bar takes the place of what has keys or menus too.
            let (view, tools) = (!d.search_open || wide >= 1050.0, !d.search_open || wide >= if editing { 1456.0 } else { 1260.0 });
            if !d.search_open || wide >= 680.0 {
                if theme::icon_button(ui, Icon::Undo, &with_key(tr("Undo"), "Ctrl+Z"), d.can_undo, false).clicked() && d.can_undo {
                    actions.push(Action::Undo);
                }
                if theme::icon_button(ui, Icon::Redo, &with_key(tr("Redo"), "Ctrl+Y"), d.can_redo, false).clicked() && d.can_redo {
                    actions.push(Action::Redo);
                }
                if theme::icon_button(ui, Icon::Print, &with_key(tr("Print"), "Ctrl+P"), true, false).clicked() {
                    actions.push(Action::Print);
                }
            }
            sep(ui);

            // Page readout: editable current page and the page count.
            let field = ui.add(
                egui::TextEdit::singleline(&mut d.page_field)
                    .desired_width(44.0)
                    .font(theme::readout())
                    .align(Align2::RIGHT_CENTER),
            )
            .accessible_name(fill("Page {n} of {all}", &[("n", &(d.current + 1)), ("all", &d.n())]));
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                if let Ok(p) = d.page_field.trim().parse::<u32>() {
                    actions.push(Action::GoTo(p.saturating_sub(1)));
                }
            }
            if !field.has_focus() {
                d.page_field = (d.current + 1).to_string();
            }
            ui.label(RichText::new(format!("/ {}", d.n())).font(theme::readout()).color(INK_MUTED));
            sep(ui);

            if view {
                if theme::icon_button(ui, Icon::Minus, &with_key(tr("Zoom out"), "Ctrl+-"), d.zoom > MIN_ZOOM, false).clicked() {
                    actions.push(Action::ZoomStep(-1));
                }
                let (zr, zresp) = ui.allocate_exact_size(vec2(60.0, 28.0), Sense::click());
                if zresp.hovered() {
                    ui.painter().rect_filled(zr, CornerRadius::same(RADIUS_MD), BG_300);
                }
                let pct = d.zoom * 100.0;
                let text = if pct < 100.0 { format!("{pct:.0}%") } else { format!("{:.0}%", pct.round()) };
                zresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} {text}", tr("Zoom"))));
                voice::ring(ui, &zresp, zr, RADIUS_MD);
                ui.painter().text(zr.center(), Align2::CENTER_CENTER, text, theme::readout(), INK);
                egui::Popup::menu(&zresp).show(|ui| {
                    ui.set_min_width(150.0);
                    for z in [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 4.0, 8.0] {
                        if ui.button(RichText::new(format!("{:.0}%", z * 100.0)).font(theme::body())).clicked() {
                            actions.push(Action::ZoomTo(z));
                        }
                    }
                    ui.separator();
                    if ui.button(RichText::new(tr("Fit width")).font(theme::body())).clicked() {
                        actions.push(Action::Fit(Fit::Width));
                    }
                    if ui.button(RichText::new(tr("Fit page")).font(theme::body())).clicked() {
                        actions.push(Action::Fit(Fit::Page));
                    }
                });
                if theme::icon_button(ui, Icon::Plus, &with_key(tr("Zoom in"), "Ctrl++"), d.zoom < MAX_ZOOM, false).clicked() {
                    actions.push(Action::ZoomStep(1));
                }
                if theme::toggle_button(ui, Icon::FitWidth, &with_key(tr("Fit width"), "Ctrl+1"), d.fit == Fit::Width).clicked() {
                    actions.push(Action::Fit(if d.fit == Fit::Width { Fit::None } else { Fit::Width }));
                }
                if theme::toggle_button(ui, Icon::FitPage, &with_key(tr("Fit page"), "Ctrl+2"), d.fit == Fit::Page).clicked() {
                    actions.push(Action::Fit(if d.fit == Fit::Page { Fit::None } else { Fit::Page }));
                }
                if theme::toggle_button(ui, Icon::TwoPage, &with_key(tr("Two pages side by side"), "Ctrl+3"), d.two_page).clicked() {
                    actions.push(Action::TwoPage);
                }
                if theme::toggle_button(ui, Icon::Moon, &with_key(tr("Night reading"), "N"), night).clicked() {
                    actions.push(Action::ToggleNight);
                }
                if theme::toggle_button(ui, Icon::Aloud, &with_key(tr("Read aloud"), "Ctrl+Shift+U"), aloud).clicked() {
                    actions.push(Action::Aloud(if aloud { Ask::Stop } else { Ask::Start }));
                }
                if theme::icon_button(ui, Icon::Present, &with_key(tr("Present||show the pages as a presentation"), "F5"), true, false).clicked() {
                    actions.push(Action::Present(true));
                }
                sep(ui);
            }

            if tools {
                // They are about the page in view, or the chosen ones.
                let chosen = Some(d.selected.len()).filter(|n| *n > 0);
                if theme::toggle_button(ui, Icon::Editing, &with_key(tr("Editing: rotate, crop, move, insert and delete pages"), "Ctrl+Shift+E"), editing).clicked() {
                    actions.push(Action::ToggleEditing);
                }
                if editing {
                    if theme::icon_button(ui, Icon::RotateCcw, &with_key(&chosen.map_or_else(|| tr("Rotate this page left").into(), |n| count("Rotate {n} selected pages left", n, &[])), "Ctrl+Shift+R"), true, false).clicked() {
                        actions.push(Action::Rotate(false, None));
                    }
                    if theme::icon_button(ui, Icon::RotateCw, &with_key(&chosen.map_or_else(|| tr("Rotate this page right").into(), |n| count("Rotate {n} selected pages right", n, &[])), "Ctrl+R"), true, false).clicked() {
                        actions.push(Action::Rotate(true, None));
                    }
                    if theme::toggle_button(ui, Icon::Crop, &with_key(tr("Crop pages"), "C"), d.crop.is_some()).clicked() {
                        actions.push(if d.crop.is_some() { Action::CropEnd } else { Action::Crop(None) });
                    }
                    if theme::toggle_button(ui, Icon::Redact, &with_key(tr("Redact: take text and pictures out for good"), "X"), d.redact.is_some()).clicked() {
                        actions.push(if d.redact.is_some() { Action::RedactEnd } else if d.sel.is_some() { Action::RedactText } else { Action::Redact });
                    }
                    if theme::icon_button(ui, Icon::Trash, &chosen.map_or_else(|| tr("Delete this page").into(), |n| count("Delete {n} selected pages", n, &[])), d.n() > 1, false).clicked() && d.n() > 1 {
                        actions.push(Action::Delete(None));
                    }
                    sep(ui);
                }
                let has_sel = d.sel.is_some();
                if theme::icon_button(ui, Icon::Highlighter, &with_key(tr("Highlight selected text"), "H"), has_sel, false).clicked() && has_sel {
                    actions.push(Action::Markup(Markup::Highlight));
                }
                if theme::toggle_button(ui, Icon::Pen, &with_key(tr("Draw, write and change marks"), "P"), *pen).clicked() {
                    actions.push(Action::TogglePen);
                }
                sep(ui);
            }

            if !d.search_open {
                if theme::icon_button(ui, Icon::Search, &with_key(tr("Find"), "Ctrl+F"), true, false).clicked() {
                    actions.push(Action::SearchOpen);
                }
                return;
            }
            // What comes after it has to fit too.
            let width = (ui.available_width() - 300.0).clamp(64.0, 180.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut d.query).desired_width(width).hint_text(tr("Find")).font(theme::body()),
            )
            .accessible_name(tr("Find"));
            if d.focus_search {
                d.focus_search = false;
                field.request_focus();
            }
            menu::edit(&field, &d.query, false);
            if field.changed() {
                start_search(d, req, gens);
                if !d.query.trim().is_empty() {
                    actions.push(Action::Side(SideTab::Results));
                }
            }
            if text_toggle(ui, "Aa", tr("Match case"), d.case).clicked() {
                d.case = !d.case;
                start_search(d, req, gens);
            }
            if text_toggle(ui, "ab", tr("Whole words only"), d.whole).clicked() {
                d.whole = !d.whole;
                start_search(d, req, gens);
            }
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                // Enter steps through matches and keeps the field ready for the next Enter.
                actions.push(Action::SearchStep(if ui.input(|i| i.modifiers.shift) { -1 } else { 1 }));
                d.focus_search = true;
            }
            let reading = d.search_reading.filter(|_| !d.search_done).map(|p| p + 1);
            let status = if d.query.trim().is_empty() {
                String::new()
            } else if d.hits.is_empty() {
                match (reading, d.search_done) {
                    (_, true) => tr("No results").to_string(),
                    (Some(p), false) => fill("Searching, reading page {n} of {all}", &[("n", &p), ("all", &d.n())]),
                    (None, false) => tr("Searching").to_string(),
                }
            } else {
                let at = d.active_hit.map(|a| a + 1).unwrap_or(0);
                let more = if d.search_done { "" } else { "+" };
                match reading {
                    Some(p) => fill("{at} / {found}, reading page {n} of {all}", &[("at", &at), ("found", &format!("{}{more}", d.hits.len())), ("n", &p), ("all", &d.n())]),
                    None => format!("{at} / {}{more}", d.hits.len()),
                }
            };
            if d.search_done && !status.is_empty() {
                // With the words around it, as the keyboard stays in the field.
                let hit = d.active_hit.and_then(|a| d.hits.get(a)).filter(|_| !d.cutting).map(hit_name);
                voice::notice(ui.ctx(), "search", field.rect, &hit.map_or(status.clone(), |h| format!("{status}, {h}")), false);
            }
            ui.scope(|ui| {
                ui.set_max_width((ui.available_width() - 128.0).max(0.0));
                ui.add(egui::Label::new(RichText::new(status).font(theme::readout()).color(INK_MUTED)).truncate());
            });
            let any = !d.hits.is_empty();
            if theme::icon_button(ui, Icon::Up, &with_key(tr("Previous match"), "Shift+Enter"), any, false).clicked() && any {
                actions.push(Action::SearchStep(-1));
            }
            if theme::icon_button(ui, Icon::Down, &with_key(tr("Next match"), "Enter"), any, false).clicked() && any {
                actions.push(Action::SearchStep(1));
            }
            if theme::icon_button(ui, Icon::Close, &with_key(tr("Close find"), "Esc"), true, false).clicked() {
                actions.push(Action::SearchClose);
            }
        });
    }

    fn sidebar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Self { docs, active, side_tab, settings, req, .. } = self;
        let editing = settings.editing;
        let Some(d) = docs.get_mut(*active) else { return };
        if d.loading || d.n() == 0 {
            return;
        }
        let n = d.n();
        let width = ui.available_width();

        // Pages, plus outline and search results when there are any.
        let mut tabs = vec![(SideTab::Pages, tr("Pages"))];
        if !d.outline.is_empty() {
            tabs.push((SideTab::Outline, tr("Outline||tab: the contents of the PDF")));
        }
        if d.search_open && !d.query.trim().is_empty() {
            tabs.push((SideTab::Results, tr("Results||tab: what was found")));
        }
        let tab = if tabs.iter().any(|t| t.0 == *side_tab) { *side_tab } else { SideTab::Pages };
        if tabs.len() > 1 {
            ui.add_space(SPACE_2);
            ui.horizontal(|ui| {
                ui.add_space(SPACE_2);
                ui.spacing_mut().item_spacing.x = SPACE_1;
                // Each as wide as the others, or as its word needs.
                let room = width - SPACE_2 * 2.0 - SPACE_1 * (tabs.len() - 1) as f32;
                let need: Vec<f32> = tabs.iter().map(|t| elided(ui, t.1, theme::label(), INK, f32::INFINITY).size().x + SPACE_2).collect();
                let (even, all) = (room / tabs.len() as f32, need.iter().sum::<f32>());
                for ((value, text), need) in tabs.iter().zip(&need) {
                    let w = if tabs.len() as f32 * even >= all && all > 0.0 && need <= &even { even } else { room * need / all };
                    let on = tab == *value;
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
                    voice::tab(ui, &resp, on, text);
                    if on {
                        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_MD), ACCENT_DEEP);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_MD), BG_300);
                    }
                    let color = if on || resp.hovered() { INK } else { INK_MUTED };
                    let text = elided(ui, text, theme::label(), color, w);
                    ui.painter().galley(rect.center() - text.size() / 2.0, text, color);
                    voice::ring(ui, &resp, rect, RADIUS_MD);
                    if resp.clicked() {
                        *side_tab = *value;
                    }
                }
            });
            ui.add_space(SPACE_1);
        }
        if tab == SideTab::Results {
            let status = if d.hits.is_empty() && d.search_done {
                tr("No results").to_string()
            } else if let Some(p) = d.search_reading.filter(|_| !d.search_done) {
                count("{n} so far, reading page {page}", d.hits.len(), &[("page", &(p + 1))])
            } else if d.search_done {
                count("{n} results", d.hits.len(), &[])
            } else {
                count("{n} so far", d.hits.len(), &[])
            };
            ui.horizontal(|ui| {
                ui.add_space(SPACE_3);
                ui.label(RichText::new(status).font(theme::caption()).color(INK_MUTED));
            });
            let active_hit = d.active_hit;
            egui::ScrollArea::vertical().id_salt(("results", d.id)).auto_shrink(false).show_rows(
                ui,
                60.0,
                d.hits.len(),
                |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    voice::list(ui, tr("Results||tab: what was found"), d.hits.len());
                    for i in range {
                        let h = &d.hits[i];
                        let (rect, resp) = ui.allocate_exact_size(vec2(width, 60.0), Sense::click());
                        let row = rect.shrink2(vec2(SPACE_1, 2.0));
                        let on = active_hit == Some(i);
                        let name = if d.cutting { fill("Page {n}", &[("n", &(h.page + 1))]) } else { hit_name(h) };
                        voice::row(ui, &resp, i, on, &name);
                        voice::ring(ui, &resp, row, RADIUS_MD);
                        if on {
                            ui.painter().rect_filled(row, CornerRadius::same(RADIUS_MD), ACCENT_DEEP);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(row, CornerRadius::same(RADIUS_MD), BG_300);
                        }
                        let inner = row.shrink2(vec2(SPACE_2, SPACE_1));
                        ui.painter().text(
                            inner.min,
                            Align2::LEFT_TOP,
                            fill("Page {n}", &[("n", &(h.page + 1))]),
                            theme::caption(),
                            if on { INK } else { INK_MUTED },
                        );
                        let galley = ui.painter().layout_job(snippet_job(h, inner.width()));
                        ui.painter().galley(inner.min + vec2(0.0, 16.0), galley, INK);
                        if resp.clicked() {
                            actions.push(Action::ShowHit(i));
                        }
                    }
                },
            );
            return;
        }
        if tab == SideTab::Outline {
            outline::show(ui, d, width, actions);
            return;
        }

        let total = d.side_prefix[n as usize];
        let mut area = egui::ScrollArea::vertical().id_salt(("thumbs", d.id)).auto_shrink(false);
        if let Some(p) = d.side_scroll_to.take() {
            let top = d.side_prefix[p as usize];
            let bottom = d.side_prefix[p as usize + 1];
            if top < d.side_view.0 || bottom > d.side_view.1 {
                let h = d.side_view.1 - d.side_view.0;
                area = area.vertical_scroll_offset((top - (h - (bottom - top)) / 2.0).max(0.0));
            }
        }
        let (modifiers, ppp) = (ui.input(|i| i.modifiers), ui.ctx().pixels_per_point());
        let (pointer, down) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down()));
        area.show_viewport(ui, |ui, vp| {
            ui.set_height(total);
            ui.set_width(width);
            d.side_view = (vp.min.y, vp.max.y);
            voice::list(ui, tr("Pages"), n as usize);
            let origin = ui.min_rect().min;
            let first = d.side_prefix.partition_point(|&y| y <= vp.min.y).saturating_sub(1) as u32;
            let mut i = first;
            while i < n && d.side_prefix[i as usize] < vp.max.y {
                let h = DocView::side_h(d.sizes[i as usize]);
                let min = origin + vec2((width - SIDE_CELL) / 2.0, d.side_prefix[i as usize]);
                let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
                let cell = Rect::from_min_size(min, vec2(SIDE_CELL, h));
                let hit = Rect::from_min_max(cell.min - Vec2::splat(4.0), pos2(cell.max.x + 4.0, cell.max.y + SIDE_LABEL));
                let resp = ui.interact(hit, Id::unique(("thumb", d.id, i)), Sense::click_and_drag());
                let p = ui.painter();
                let selected = d.selected.contains(&i);
                let current = d.current == i;
                voice::row(ui, &resp, i as usize, selected || current, &fill("Page {n}", &[("n", &(i + 1))]));
                let dragged = d.drag_pages.as_ref().is_some_and(|l| l.contains(&i));
                if selected {
                    p.rect_filled(hit, CornerRadius::same(RADIUS_MD), ACCENT_DEEP);
                } else if resp.hovered() {
                    p.rect_filled(hit, CornerRadius::same(RADIUS_MD), BG_300);
                }
                match d.thumbs.get(&i) {
                    Some(t) => {
                        let tint = if dragged { Color32::from_gray(110) } else { Color32::WHITE };
                        p.image(t.id(), cell, UV, tint);
                    }
                    None => {
                        p.rect_filled(cell, CornerRadius::same(RADIUS_SM), BG_300);
                    }
                }
                if current || selected {
                    p.rect_stroke(
                        cell,
                        CornerRadius::same(RADIUS_SM),
                        Stroke::new(2.0, ACCENT_BRIGHT),
                        StrokeKind::Outside,
                    );
                }
                p.text(
                    pos2(cell.center().x, cell.max.y + SIDE_LABEL / 2.0 + 1.0),
                    Align2::CENTER_CENTER,
                    (i + 1).to_string(),
                    theme::readout(),
                    if current || selected { INK } else { INK_MUTED },
                );
                voice::ring(ui, &resp, hit, RADIUS_MD);
                if resp.clicked() {
                    d.picked = false;
                    if modifiers.command {
                        if !d.selected.remove(&i) {
                            d.selected.insert(i);
                        }
                        d.select_anchor = i;
                    } else if modifiers.shift {
                        let (a, b) = (d.select_anchor.min(i), d.select_anchor.max(i));
                        d.selected = (a..=b).collect();
                    } else {
                        d.selected.clear();
                        d.selected.insert(i);
                        d.select_anchor = i;
                        d.picked = true;
                        d.go_to(i);
                    }
                }
                // Drag a thumbnail (or the whole selection) to move pages.
                if resp.drag_started_by(egui::PointerButton::Primary) && !editing {
                    actions.push(Action::NeedsEditing);
                } else if resp.drag_started_by(egui::PointerButton::Primary) {
                    d.drag_pages =
                        Some(if selected { d.selected.iter().copied().collect() } else { vec![i] });
                }
                // Page actions on right-click act on the selection, or on this page.
                let menu = resp.secondary_clicked() || voice::menu_key(&resp);
                if menu {
                    d.picked = false;
                }
                if menu && !selected {
                    d.selected.clear();
                    d.selected.insert(i);
                    d.select_anchor = i;
                }
                if menu && editing {
                    let _ = req.send(Req::Cropped { id: d.id, pages: d.targets(None) });
                }
                let count = d.selected.len().max(1);
                let cropped = d.selected.iter().any(|p| d.cropped.contains(p));
                menu::show(&resp, 240.0, true, |m| {
                    if editing {
                        page_items(m, i, None, count, count < n as usize, true, cropped, actions);
                        m.line();
                    }
                    if m.item(&if count == 1 { tr("Extract page").into() } else { words::count("Extract {n} pages", count, &[]) }, "") {
                        actions.push(Action::Extract(None));
                    }
                    if m.tick(editing, tr("Editing"), "Ctrl+Shift+E") {
                        actions.push(Action::ToggleEditing);
                    }
                });
                d.thumb_wanted.push(i);
                i += 1;
            }

            // While dragging: show where the pages would land, and drop them on release.
            if d.drag_pages.is_some() {
                if let Some(pos) = pointer {
                    let y = pos.y - origin.y;
                    let before = (0..n as usize)
                        .take_while(|&k| (d.side_prefix[k] + d.side_prefix[k + 1]) / 2.0 < y)
                        .count() as u32;
                    d.drop_before = Some(before);
                    let line_y = origin.y + d.side_prefix[before as usize] - SPACE_1;
                    ui.painter().hline(
                        (origin.x + SPACE_3)..=(origin.x + width - SPACE_3),
                        line_y,
                        Stroke::new(2.0, ACCENT_BRIGHT),
                    );
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                if !down {
                    if let (Some(pages), Some(before)) = (d.drag_pages.take(), d.drop_before.take()) {
                        actions.push(Action::MovePages(pages, before));
                    }
                }
            }
        });
    }

    fn empty_state(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) {
        if let Some(e) = &self.fatal {
            let at = ui.painter().text(rect.center(), Align2::CENTER_CENTER, e, theme::body(), DANGER);
            voice::alarm(ui, at, e);
            return;
        }
        // Pinned files first, then the rest, newest first; only files that still exist.
        self.seen.refresh(&self.settings.recent, ui.ctx());
        let mut recent = self.seen.there(&self.settings.recent);
        recent.sort_by_key(|r| !r.pinned);
        let gap = SPACE_6;
        let cols = (((rect.width() - 2.0 * SPACE_6 + gap) / (CARD_W + gap)).floor() as usize).clamp(1, 6);
        let rows = if rect.height() > 760.0 { 2 } else { 1 };
        recent.truncate(cols * rows);
        let grid_rows = recent.len().div_ceil(cols.max(1));
        let header_h = 150.0;
        let grid_h = if recent.is_empty() { 0.0 } else { 40.0 + grid_rows as f32 * (CARD_H + gap) - gap };
        let top = rect.min.y + ((rect.height() - header_h - grid_h) / 2.0).max(SPACE_6);
        let cx = rect.center().x;

        let p = ui.painter();
        let at = p.text(pos2(cx, top + 20.0), Align2::CENTER_CENTER, tr("Drop a PDF or a book anywhere"), theme::display(), INK);
        voice::heading(ui, at, tr("Drop a PDF or a book anywhere"));
        let at = p.text(pos2(cx, top + 54.0), Align2::CENTER_CENTER, tr("or open one with Ctrl+O"), theme::body(), INK_MUTED);
        voice::words(ui, at, tr("or open one with Ctrl+O"));
        let need = |text: &str| p.layout_no_wrap(text.into(), theme::label(), INK).size().x + 2.0 * SPACE_4;
        let wide = need(tr("Books")).max(need(tr("Open||button"))).max(96.0);
        let button = Rect::from_center_size(pos2(cx + (wide + 12.0) / 2.0, top + 100.0), vec2(wide, 32.0));
        let resp = ui.interact(button, Id::unique("empty-books"), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Books")));
        ui.painter().rect(button, CornerRadius::same(RADIUS_MD), if resp.hovered() { BG_300 } else { BG_200 }, Stroke::new(1.0, LINE_STRONG), StrokeKind::Inside);
        ui.painter().text(button.center(), Align2::CENTER_CENTER, tr("Books"), theme::label(), INK);
        voice::ring(ui, &resp, button, RADIUS_MD);
        if resp.clicked() {
            actions.push(Action::Books(true));
        }
        let button = button.translate(vec2(-wide - 12.0, 0.0));
        let resp = ui.interact(button, Id::unique("empty-open"), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Open||button")));
        let p = ui.painter();
        p.rect_filled(button, CornerRadius::same(RADIUS_MD), ACCENT);
        if resp.hovered() || resp.has_focus() {
            p.rect_stroke(button, CornerRadius::same(RADIUS_MD), Stroke::new(2.0, ACCENT_BRIGHT), StrokeKind::Outside);
        }
        p.text(button.center(), Align2::CENTER_CENTER, tr("Open||button"), theme::label(), ON_ACCENT);
        if resp.clicked() {
            actions.push(Action::OpenDialog);
        }
        if recent.is_empty() {
            return;
        }

        // Recent files as cards: first page, name, and where you were.
        let row_w = cols.min(recent.len()) as f32 * (CARD_W + gap) - gap;
        let left = cx - row_w / 2.0;
        let label_y = top + header_h;
        let at = ui.painter().text(pos2(left, label_y), Align2::LEFT_CENTER, tr("Recent"), theme::label(), INK_MUTED);
        voice::heading(ui, at, tr("Recent"));
        let wide = p.layout_no_wrap(tr("Clear list").into(), theme::caption(), INK).size().x.max(80.0);
        let clear = Rect::from_min_size(pos2(left + row_w - wide, label_y - 12.0), vec2(wide, 24.0));
        if recent.iter().any(|r| !r.pinned) {
            let cresp = ui.interact(clear, Id::unique("recent-clear"), Sense::click());
            cresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Clear list")));
            voice::ring(ui, &cresp, clear, RADIUS_SM);
            let color = if cresp.hovered() { INK } else { INK_MUTED };
            ui.painter().text(clear.right_center(), Align2::RIGHT_CENTER, tr("Clear list"), theme::caption(), color);
            if cresp.on_hover_text(tr("Forget recent files that aren't pinned")).clicked() {
                actions.push(Action::ClearRecent);
            }
        }
        let ppp = ui.ctx().pixels_per_point();
        for (k, r) in recent.iter().enumerate() {
            let (col, row) = ((k % cols) as f32, (k / cols) as f32);
            let card = Rect::from_min_size(
                pos2(left + col * (CARD_W + gap), label_y + 24.0 + row * (CARD_H + gap)),
                vec2(CARD_W, CARD_H),
            );
            let resp = ui.interact(card.expand(SPACE_2), Id::unique(("recent", &r.path)), Sense::click());
            let hovered = resp.hovered();
            let p = ui.painter();
            if hovered {
                p.rect_filled(card.expand(SPACE_2), CornerRadius::same(RADIUS_LG), BG_300);
            }
            let slot = Rect::from_min_size(card.min, vec2(CARD_W, COVER_H));
            match self.covers.get(&r.path) {
                Some((Some(tex), _)) => {
                    // The page, as large as fits, standing on the slot's bottom edge.
                    let [tw, th] = tex.size();
                    let k = (CARD_W / tw as f32).min(COVER_H / th as f32);
                    let size = vec2(tw as f32, th as f32) * k;
                    let img = Rect::from_min_size(pos2(slot.center().x - size.x / 2.0, slot.max.y - size.y), size);
                    p.image(tex.id(), img, UV, Color32::WHITE);
                    p.rect_stroke(img, 0, Stroke::new(1.0, LINE), StrokeKind::Outside);
                    // How far through the document you got.
                    let pages = r.pages.max(self.covers.get(&r.path).map(|c| c.1).unwrap_or(0));
                    if pages > 1 && r.page > 0 {
                        let frac = (r.page + 1) as f32 / pages as f32;
                        let bar = Rect::from_min_max(pos2(img.min.x, img.max.y - 3.0), img.max);
                        p.rect_filled(bar, 0, Color32::from_black_alpha(140));
                        p.rect_filled(Rect::from_min_max(bar.min, pos2(bar.min.x + bar.width() * frac, bar.max.y)), 0, ACCENT);
                    }
                }
                Some((None, _)) => {
                    // Locked or unreadable: a plain card.
                    p.rect_filled(slot.shrink2(vec2(18.0, 0.0)), CornerRadius::same(RADIUS_SM), BG_300);
                    p.text(slot.center(), Align2::CENTER_CENTER, "PDF", theme::label(), INK_MUTED);
                }
                None => {
                    p.rect_filled(slot.shrink2(vec2(18.0, 0.0)), CornerRadius::same(RADIUS_SM), BG_200);
                    if self.cover_pending.insert(r.path.clone()) {
                        let width = ((CARD_W * ppp).round() as u32).max(96);
                        let _ = self.req.send(Req::Cover { path: r.path.clone(), width });
                    }
                }
            }
            let name = r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let galley = elided(ui, &name, theme::body(), if hovered { INK } else { INK }, CARD_W);
            ui.painter().galley(pos2(card.min.x, slot.max.y + SPACE_2), galley, INK);
            let pages = r.pages.max(self.covers.get(&r.path).map(|c| c.1).unwrap_or(0));
            let place = if r.page > 0 && pages > 0 {
                fill("Page {n} of {all}", &[("n", &(r.page + 1)), ("all", &pages)])
            } else if pages > 0 {
                count("{n} pages", pages as usize, &[])
            } else {
                String::new()
            };
            let meta = match (place.is_empty(), r.opened) {
                (true, 0) => String::new(),
                (true, t) => ago(t),
                (false, 0) => place,
                (false, t) => format!("{place} \u{b7} {}", ago(t)),
            };
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, if meta.is_empty() { name.clone() } else { format!("{name}, {meta}") }));
            let galley = elided(ui, &meta, theme::caption(), INK_MUTED, CARD_W);
            ui.painter().galley(pos2(card.min.x, slot.max.y + SPACE_2 + 22.0), galley, INK_MUTED);

            // Pin button on the cover: always shown for pinned files, on hover for the rest.
            let pin = Rect::from_center_size(pos2(slot.max.x - 16.0, slot.min.y + 16.0), Vec2::splat(26.0));
            let pin_resp = ui.interact(pin, Id::unique(("pin", &r.path)), Sense::click());
            let what = if r.pinned { tr("Unpin") } else { tr("Pin to the start screen") };
            pin_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{what}: {name}")));
            voice::ring(ui, &resp, card.expand(SPACE_2), RADIUS_LG);
            voice::ring(ui, &pin_resp, pin, 13);
            if r.pinned || hovered || pin_resp.hovered() || pin_resp.has_focus() {
                let p = ui.painter();
                p.circle_filled(pin.center(), 13.0, Color32::from_rgba_unmultiplied(11, 10, 15, 220));
                let (icon, color) = if r.pinned { (Icon::StarFilled, ACCENT_BRIGHT) } else { (Icon::Star, if pin_resp.hovered() { INK } else { INK_MUTED }) };
                theme::paint_icon(p, pin.center(), icon, color);
            }
            if pin_resp.on_hover_text(what).clicked() {
                actions.push(Action::PinRecent(r.path.clone()));
            } else if resp.clicked() {
                actions.push(Action::Open(r.path.clone()));
            }
            let path = r.path.clone();
            let pinned = r.pinned;
            menu::show(&resp, 210.0, false, |m| {
                if m.item(tr("Open||button"), "") {
                    actions.push(Action::Open(path.clone()));
                }
                if m.item(if pinned { tr("Unpin") } else { tr("Pin to the start screen") }, "") {
                    actions.push(Action::PinRecent(path.clone()));
                }
                if m.item(tr("Convert"), "") {
                    actions.push(Action::Convert(vec![path.clone()]));
                }
                m.line();
                file_items(m, &path, actions);
                m.line();
                if m.item(tr("Remove from this list"), "") {
                    actions.push(Action::ForgetRecent(path.clone()));
                }
            });
            resp.on_hover_text(r.path.display().to_string());
        }
    }

    fn viewer(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let rect = ui.available_rect_before_wrap();
        // For the mouse alone: the keyboard goes to what stands for the page.
        let resp = ui.allocate_rect(rect, Sense::CLICK | Sense::DRAG);
        ui.painter_at(rect).rect_filled(rect, 0, BG_000);
        if self.docs.is_empty() {
            self.empty_state(ui, rect, actions);
            menu::show(&resp, 240.0, false, |m| {
                if m.item(tr("Open||button"), "Ctrl+O") {
                    actions.push(Action::OpenDialog);
                }
                if m.item_if(!self.closed.is_empty(), tr("Reopen closed tab"), "Ctrl+Shift+T") {
                    actions.push(Action::ReopenClosed);
                }
                if m.item(tr("Books"), "Ctrl+Shift+B") {
                    actions.push(Action::Books(true));
                }
                if m.item(tr("Convert files"), "Ctrl+E") {
                    actions.push(Action::Convert(Vec::new()));
                }
                m.line();
                if m.item_if(self.settings.recent.iter().any(|r| !r.pinned), tr("Clear recent files"), "") {
                    actions.push(Action::ClearRecent);
                }
                if m.item(tr("Settings"), "Ctrl+,") {
                    actions.push(Action::Settings);
                }
            });
            return;
        }
        let ppp = ui.ctx().pixels_per_point();
        let now = ui.input(|i| i.time);
        let frame = self.frame;
        // Whether a question or a window of its own has the keyboard.
        let front = self.confirm.is_none() && self.password_prompt.is_none() && self.note_prompt.is_none() && !self.settings_open && !self.converter.open;
        let Self { docs, req, gens, active, settings, pen, tool, present, wheel, sidebar, aloud, .. } = self;
        let sidebar = *sidebar;
        let drawing = *pen;
        let present = present.is_some();
        let paper = if settings.night { Color32::from_rgb(22, 22, 22) } else { PAGE };
        let Some(d) = docs.get_mut(*active) else { return };
        let (cropping, redacting) = (d.crop.is_some(), d.redact.is_some());
        d.style = settings.drawing;
        // The tool in hand. With the highlighter, the mouse chooses text as it always does.
        let tool = Some(*tool).filter(|_| drawing && !cropping && !redacting && !present);
        let pen = tool == Some(Tool::Pen);
        let busy = tool.is_some_and(Tool::busy);
        let painter = ui.painter_at(rect);
        if let Some(e) = &d.error {
            let at = painter.text(
                rect.center() - vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                tr("Can't open this file."),
                theme::title(),
                INK,
            );
            voice::alarm(ui, at, &format!("{} {e}", tr("Can't open this file.")));
            let galley = painter.layout(e.clone(), theme::body(), INK_MUTED, (rect.width() - 2.0 * MARGIN).clamp(80.0, 560.0));
            painter.galley(rect.center() + vec2(-galley.size().x / 2.0, 8.0), galley, INK_MUTED);
            return;
        }
        if d.loading || d.n() == 0 {
            return;
        }
        let n = d.n();
        d.view = rect.size();
        if d.needs_fit {
            d.needs_fit = false;
            if let Some((page, zoom)) = d.restore.take() {
                d.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
                d.go_to(page);
            } else {
                match settings.open_zoom {
                    OpenZoom::FitWidth => d.zoom = d.fit_zoom(Fit::Width).clamp(MIN_ZOOM, 1.5),
                    OpenZoom::FitPage => d.fit = Fit::Page,
                    OpenZoom::Actual => d.zoom = 1.0,
                }
            }
        }
        if d.fit != Fit::None {
            let z = d.fit_zoom(d.fit);
            if (z - d.zoom).abs() > 1e-4 {
                d.set_zoom(z, vec2(d.view.x / 2.0, 0.0), now);
            }
        }

        // Input: wheel scrolls, Ctrl+wheel and pinch zoom around the pointer, left drag selects
        // text, middle or right drag pans.
        if present {
            // The page (or pair) being shown, centred.
            if resp.contains_pointer() {
                *wheel += ui.input(|i| i.smooth_scroll_delta.y);
                if wheel.abs() > 60.0 {
                    actions.push(Action::Step(if *wheel < 0.0 { 1 } else { -1 }));
                    *wheel = 0.0;
                }
            }
            let row = d.row_of[d.current as usize] as usize;
            let h = (d.row_top[row + 1] - d.row_top[row]) * d.zoom * PT;
            d.scroll.y = d.top(d.current, d.zoom) - (d.view.y - h) / 2.0;
            d.scroll.x = (d.content_w(d.zoom) - d.view.x) / 2.0;
            d.clamp_scroll();
        } else if resp.contains_pointer() {
            let (scroll, zoom_delta, pos) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
            if zoom_delta != 1.0 {
                d.fit = Fit::None;
                let anchor = pos.map(|p| p - rect.min).unwrap_or(d.view / 2.0);
                d.set_zoom(d.zoom * zoom_delta, anchor, now);
            } else if scroll != Vec2::ZERO {
                d.scroll -= scroll;
            }
        }
        let panning =
            resp.dragged_by(egui::PointerButton::Middle) || resp.dragged_by(egui::PointerButton::Secondary);
        if panning {
            d.scroll -= resp.drag_delta();
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        d.clamp_scroll();

        // Scrollbar.
        let total = d.total_h();
        let bar = (total > d.view.y + 1.0 && !present).then(|| {
            let track = Rect::from_min_max(pos2(rect.max.x - 12.0, rect.min.y), rect.max);
            let sresp = ui.interact(track, Id::unique(("vscroll", d.id)), Sense::CLICK | Sense::DRAG);
            let thumb_h = (d.view.y * d.view.y / total).max(36.0);
            let max_scroll = total - d.view.y;
            if let Some(p) = sresp.interact_pointer_pos() {
                let t = ((p.y - rect.min.y - thumb_h / 2.0) / (d.view.y - thumb_h)).clamp(0.0, 1.0);
                d.scroll.y = t * max_scroll;
            }
            let y = rect.min.y + (d.view.y - thumb_h) * (d.scroll.y / max_scroll);
            let wide = sresp.hovered() || sresp.dragged();
            let w = if wide { 8.0 } else { 4.0 };
            Rect::from_min_size(pos2(rect.max.x - w - 2.0, y), vec2(w, thumb_h))
        });

        let current = d.page_at(d.scroll.y + d.view.y * 0.35);
        // Of two pages side by side, the one last jumped to or clicked stays the current one.
        if !present && d.row_of[current as usize] != d.row_of[d.current as usize] {
            d.current = current;
            d.side_scroll_to = Some(current);
        }

        // What stands for the page: Tab goes there, and a reader finds its words in it. Each page is one of its own, so
        // that the next one is read out when it comes.
        let read = ui.interact(rect, Id::unique(("page", d.id, d.current)), Sense::focusable_noninteractive());
        if d.read != Some(read.id) {
            if d.read.is_some_and(|old| ui.memory(|m| m.has_focus(old))) {
                read.request_focus();
            }
            (d.read, d.read_since) = (Some(read.id), now);
        }
        if read.has_focus() {
            // The arrow keys turn and move the page.
            let keys = egui::EventFilter { tab: false, horizontal_arrows: true, vertical_arrows: true, escape: false };
            ui.memory_mut(|m| m.set_focus_lock_filter(read.id, keys));
            voice::ring(ui, &read, rect, 0);
        }
        let menu_key = front && (read.has_focus() || ui.memory(|m| m.focused().is_none())) && !menu::open(ui) && voice::menu_pressed(ui.ctx());

        // Settle: re-render at the new scale only once zooming has paused.
        let target = d.zoom * PT * ppp;
        if d.render_scale != target {
            let since = now - d.zoom_changed;
            // During a long continuous zoom, refresh a few times a second anyway so the view
            // never stays soft for the whole gesture.
            if d.render_scale == 0.0 || since >= SETTLE || now - d.scale_set >= REFRESH {
                d.render_scale = target;
                d.scale_set = now;
                gens.tile.fetch_add(1, Ordering::Relaxed);
                d.pending.clear();
            } else {
                ui.ctx().request_repaint_after(Duration::from_secs_f64(SETTLE - since + 0.002));
            }
        }
        let scale = d.render_scale;
        let k_cur = d.zoom * PT;

        let mut wanted: Vec<(TileKey, f32)> = Vec::new();
        let mut vis: Vec<(u32, Rect)> = Vec::new();
        let mut complete = d.render_scale == target;
        let view_center = rect.center();
        let mut i = d.page_at((d.scroll.y - PREFETCH).max(0.0));
        while i < n && d.top(i, d.zoom) < d.scroll.y + d.view.y + PREFETCH {
            let size = d.page_size(i);
            let x = rect.min.x + d.page_x(i, d.zoom) - d.scroll.x;
            let y = rect.min.y + d.top(i, d.zoom) - d.scroll.y;
            let min = pos2((x * ppp).round() / ppp, (y * ppp).round() / ppp);
            let prect = Rect::from_min_size(min, size);
            let on_screen = prect.intersects(rect);
            if on_screen {
                d.thumb_wanted.push(i);
                vis.push((i, prect));
            }

            // Which tiles at the settled scale does this page need?
            let s = d.sizes[i as usize];
            let pw = (s[0] * scale).round().max(1.0);
            let ph = (s[1] * scale).round().max(1.0);
            let needs_tiles = pw > THUMB_W as f32 || !d.thumbs.contains_key(&i);
            let mut page_complete = true;
            let reach = rect.expand2(vec2(0.0, PREFETCH)).intersect(prect);
            if needs_tiles && reach.is_positive() {
                let to_px = scale / k_cur;
                let x0 = ((reach.min.x - prect.min.x) * to_px).max(0.0);
                let y0 = ((reach.min.y - prect.min.y) * to_px).max(0.0);
                let x1 = ((reach.max.x - prect.min.x) * to_px).min(pw - 1.0);
                let y1 = ((reach.max.y - prect.min.y) * to_px).min(ph - 1.0);
                let t = TILE as f32;
                for ty in (y0 / t) as u32..=(y1 / t) as u32 {
                    for tx in (x0 / t) as u32..=(x1 / t) as u32 {
                        if !d.has_tile(i, scale, tx, ty) {
                            let c = prect.min + vec2((tx as f32 + 0.5) * t, (ty as f32 + 0.5) * t) / to_px;
                            wanted.push(((i, scale.to_bits(), tx, ty), (c - view_center).length()));
                            let trect = Rect::from_min_size(
                                prect.min + vec2(tx as f32 * t, ty as f32 * t) / to_px,
                                Vec2::splat(t / to_px),
                            );
                            page_complete = false;
                            if trect.intersects(rect) {
                                complete = false;
                            }
                        }
                    }
                }
            }

            if on_screen {
                painter.rect_filled(prect, 0, paper);
                if let Some(t) = d.thumbs.get(&i) {
                    painter.image(t.id(), prect, UV, Color32::WHITE);
                }
            }
            if let Some(list) = d.tiles.get_mut(&i) {
                if page_complete && d.render_scale == target && list.iter().any(|t| t.scale != scale) {
                    // The sharp tiles cover everything needed: older scales can go.
                    let mut freed = 0;
                    list.retain(|t| {
                        let keep = t.scale == scale;
                        if !keep {
                            freed += t.bytes;
                        }
                        keep
                    });
                    d.tile_bytes -= freed;
                }
                if on_screen {
                    // Coarser tiles first, the settled scale last so it ends up on top.
                    list.sort_by(|a, b| (a.scale == scale).cmp(&(b.scale == scale)).then(a.scale.total_cmp(&b.scale)));
                    for t in list.iter_mut() {
                        let k = k_cur / t.scale;
                        let [tw, th] = t.tex.size();
                        let trect = Rect::from_min_size(
                            prect.min + vec2((t.tx * TILE) as f32, (t.ty * TILE) as f32) * k,
                            vec2(tw as f32, th as f32) * k,
                        );
                        if trect.intersects(rect) {
                            painter.image(t.tex.id(), trect, UV, Color32::WHITE);
                            t.used = frame;
                        }
                    }
                }
            }
            i += 1;
        }
        d.complete = complete;
        if d.picked && !d.selected.iter().any(|p| vis.iter().any(|v| v.0 == *p)) {
            // Scrolled away from the clicked thumbnail: Delete and Rotate mean the page in view again.
            d.picked = false;
            d.selected.clear();
        }

        // Text layer: character boxes for the pages on screen, fetched once and kept nearby.
        for &(page, _) in &vis {
            if !d.texts.contains_key(&page) && d.text_pending.insert(page) {
                let _ = req.send(Req::Text { id: d.id, page });
            }
        }
        for page in d.drawing.unknown(&vis) {
            let _ = req.send(Req::Marks { id: d.id, page });
        }
        for &(page, _) in &vis {
            if !present && d.forms.ask(page) {
                let _ = req.send(Req::Fields { id: d.id, page });
            }
        }
        if d.texts.len() > 160 {
            let (cur, keep) = (d.current, d.sel);
            d.texts.retain(|p, _| p.abs_diff(cur) <= 40 || keep.is_some_and(|(a, b)| *p == a.0 || *p == b.0));
        }
        let locate = |d: &DocView, pos: egui::Pos2, snap: bool| -> Option<(u32, u32)> {
            let (page, prect) = nearest(&vis, pos)?;
            let text = d.texts.get(&page)?;
            char_at(text, (pos - prect.min) / k_cur, snap).map(|c| (page, c))
        };
        let pointer = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.hover_pos()));
        // What is under the pointer: page position, and any link or note there.
        let here = pointer.and_then(|pos| {
            vis.iter().copied().find(|(_, r)| r.contains(pos)).map(|(page, r)| (page, (pos - r.min) / k_cur))
        });
        let inside = |r: &[f32; 4], at: Vec2| at.x >= r[0] && at.x <= r[2] && at.y >= r[1] && at.y <= r[3];
        let link = here.and_then(|(page, at)| {
            d.texts.get(&page)?.links.iter().find(|(r, _)| inside(r, at)).map(|(_, l)| l.clone())
        });
        let note = here.and_then(|(page, at)| {
            d.texts.get(&page)?.notes.iter().find(|(r, _)| inside(r, at)).map(|(_, t)| t.clone())
        });
        let hand = tool.filter(|t| *t != Tool::Pen && t.busy()).map(|tool| Hand {
            resp: &resp, pages: &vis, k: k_cur, pointer, seen: d.epoch, tool, style: settings.drawing, waiting: d.waiting > 0,
        });
        let field = here.filter(|_| !present && tool.is_none() && !cropping && !redacting).and_then(|(page, at)| Some((page, d.forms.at(page, at)?.clone())));
        // How near an edge of the crop frame counts as on it, and the page it would be moved or begun on.
        let reach = 8.0 / k_cur;
        let framed = |d: &DocView, pos: egui::Pos2| {
            let crop = d.crop.as_ref()?;
            let on = |&(page, r): &(u32, Rect)| (page, (pos - r.min) / k_cur);
            let new = || vis.iter().find(|(_, r)| r.contains(pos)).map(on);
            vis.iter().map(on).find(|&(page, at)| crop.sides(page, at, reach).is_some()).or_else(new)
        };
        if d.crop.is_some() && !d.asked_cropped {
            d.asked_cropped = true;
            let _ = req.send(Req::Cropped { id: d.id, pages: (0..n).collect() });
        }
        if resp.hovered() && !panning {
            if let Some(c) = &d.crop {
                if let Some((page, at)) = pointer.and_then(|p| framed(d, p)) {
                    ui.ctx().set_cursor_icon(c.cursor(page, at, reach));
                }
            } else if let Some(r) = &d.redact {
                if let Some((page, at)) = here {
                    ui.ctx().set_cursor_icon(r.cursor(page, at));
                }
            } else if let Some(h) = &hand {
                ui.ctx().set_cursor_icon(d.drawing.cursor(h));
            } else if pen {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            } else if let Some((page, f)) = &field {
                if let Some((_, r)) = vis.iter().find(|v| v.0 == *page) {
                    let area = Rect::from_min_max(r.min + vec2(f.area[0], f.area[1]) * k_cur, r.min + vec2(f.area[2], f.area[3]) * k_cur);
                    fill_in::hint(ui, &painter, area, f.kind);
                }
            } else if link.is_some() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            } else if pointer.is_some_and(|p| locate(d, p, false).is_some()) {
                ui.ctx().set_cursor_icon(CursorIcon::Text);
            }
        }
        if let Some((page, _)) = here
            && !present
            && (resp.clicked() || resp.secondary_clicked() || resp.drag_started_by(egui::PointerButton::Primary))
        {
            d.choose(page);
        }
        if resp.clicked() || resp.drag_started() {
            // Clicking the document takes the keyboard back from any text field.
            ui.memory_mut(|m| {
                if let Some(f) = m.focused() {
                    m.surrender_focus(f);
                }
            });
        }
        if present {
            // Click for the next page, right-click for the one before; links still work.
            if resp.secondary_clicked() {
                actions.push(Action::Step(-1));
            } else if resp.clicked() && link.is_none() {
                actions.push(Action::Step(1));
            }
        }
        if resp.clicked() {
            d.sel = None;
            d.forms.stop_looking();
            match &link {
                _ if cropping => {}
                _ if redacting => {
                    if let (Some(r), Some((page, at))) = (&mut d.redact, here) {
                        r.remove(page, at);
                    }
                }
                _ if field.is_some() => actions.extend(field.clone().map(|(page, f)| Action::Field(page, f))),
                Some(Link::Page(p)) if !busy => d.go_to(*p),
                // Only ordinary web and mail links are opened; anything else is ignored.
                Some(Link::Uri(u)) if !busy => actions.push(Action::OpenLink(u.clone())),
                _ => {}
            }
        }

        // Right-click menu, for what was under the pointer then. Presentation mode has none.
        if resp.secondary_clicked() {
            d.menu_at = here;
            if let Some((page, _)) = here.filter(|_| settings.editing) {
                let _ = req.send(Req::Cropped { id: d.id, pages: vec![page] });
            }
        }
        if menu_key {
            d.menu_at = None;
        }
        if !present {
            page_menu(d, &resp, menu_key, settings, drawing, sidebar, actions);
        }
        if resp.double_clicked() && !cropping && !busy && !redacting && field.is_none() {
            if let Some((page, c)) = pointer.and_then(|p| locate(d, p, false)) {
                let (a, b) = word_at(&d.texts[&page], c);
                d.sel = Some(((page, a), (page, b)));
            }
        }
        if resp.drag_started_by(egui::PointerButton::Primary) && !present {
            let origin = ui.input(|i| i.pointer.press_origin()).or(pointer);
            if cropping {
                let at = origin.and_then(|pos| framed(d, pos));
                if let (Some(c), Some((page, at))) = (&mut d.crop, at) {
                    c.grab(page, at, reach);
                }
            } else if let Some(r) = d.redact.as_mut().filter(|r| !r.text) {
                if let Some((page, at)) = origin.and_then(|pos| vis.iter().find(|(_, r)| r.contains(pos)).map(|(p, r)| (*p, (pos - r.min) / k_cur))) {
                    r.grab(page, at);
                }
            } else if pen {
                // Start a stroke on the page under the pointer.
                d.sel = None;
                d.stroke = origin.and_then(|pos| {
                    let (page, r) = vis.iter().copied().find(|(_, r)| r.contains(pos))?;
                    let at = (pos - r.min) / k_cur;
                    Some((page, vec![[at.x, at.y]], d.epoch))
                });
            } else if !busy {
                let hit = origin.and_then(|p| locate(d, p, true));
                d.sel = hit.map(|h| (h, h));
                d.selecting = hit.is_some();
            }
        }
        if let (Some((page, points, _)), Some(pos), true) = (&mut d.stroke, pointer, resp.dragged_by(egui::PointerButton::Primary)) {
            if let Some((_, r)) = vis.iter().find(|(p, _)| p == page) {
                let at = (pos.clamp(r.min, r.max) - r.min) / k_cur;
                let far = points.last().is_none_or(|l| (l[0] - at.x).abs() + (l[1] - at.y).abs() > 0.75);
                if far {
                    points.push([at.x, at.y]);
                }
            }
        }
        if let (Some(c), Some(pos), true) = (&mut d.crop, pointer, resp.dragged_by(egui::PointerButton::Primary))
            && let Some((_, r)) = c.frame.and_then(|f| vis.iter().find(|v| v.0 == f.0))
        {
            c.drag((pos - r.min) / k_cur, r.size() / k_cur);
        }
        if let (Some(r), Some(pos), true) = (&mut d.redact, pointer, resp.dragged_by(egui::PointerButton::Primary))
            && let Some((page, area)) = r.page().and_then(|p| vis.iter().find(|v| v.0 == p))
        {
            r.pull(*page, (pos - area.min) / k_cur, area.size() / k_cur);
        }
        if d.selecting && resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(pos) = pointer {
                if let (Some(hit), Some(sel)) = (locate(d, pos, true), d.sel) {
                    d.sel = Some((sel.0, hit));
                }
                // Dragging past the top or bottom edge scrolls the selection along.
                let edge = 28.0;
                if pos.y < rect.min.y + edge {
                    d.scroll.y -= 20.0;
                    ui.ctx().request_repaint();
                } else if pos.y > rect.max.y - edge {
                    d.scroll.y += 20.0;
                    ui.ctx().request_repaint();
                }
                d.clamp_scroll();
            }
        }
        if resp.drag_stopped() {
            if std::mem::take(&mut d.selecting) && tool == Some(Tool::Highlighter) && d.sel.is_some() {
                actions.push(Action::Markup(Markup::Highlight));
            }
            d.end_stroke(req);
            if let Some(c) = &mut d.crop {
                c.drop();
            }
            if let Some(r) = &mut d.redact {
                r.drop();
                if r.text && d.sel.is_some() {
                    actions.push(Action::RedactText);
                }
            }
        }
        if let Some((page, points, _)) = &d.stroke {
            // The stroke in progress, drawn where the saved one will land.
            if let Some((_, r)) = vis.iter().find(|(p, _)| p == page) {
                let line: Vec<egui::Pos2> = points.iter().map(|p| r.min + vec2(p[0], p[1]) * k_cur).collect();
                painter.line(line, Stroke::new((d.style.width * k_cur).max(1.0), draw::shown(d.style.rgb(), settings.night)));
            }
        }

        let on_page = |prect: Rect, r: &[f32; 4]| {
            Rect::from_min_max(prect.min + vec2(r[0], r[1]) * k_cur, prect.min + vec2(r[2], r[3]) * k_cur)
        };
        if let Some((lo, hi)) = d.sel_range() {
            let fill = Color32::from_rgba_unmultiplied(124, 58, 237, 84);
            for &(page, prect) in &vis {
                let Some(text) = d.texts.get(&page) else { continue };
                if page < lo.0 || page > hi.0 || text.boxes.is_empty() {
                    continue;
                }
                let a = if page == lo.0 { lo.1 as usize } else { 0 };
                let b = (if page == hi.0 { hi.1 as usize } else { usize::MAX }).min(text.boxes.len() - 1);
                if a > b {
                    continue;
                }
                for r in line_rects(&text.boxes[a..=b]) {
                    painter.rect_filled(on_page(prect, &r), 0, fill);
                }
            }
        }
        aloud_bar::paint(aloud, d.id, &vis, &painter, k_cur);
        if d.search_open && !d.hits.is_empty() {
            for &(page, prect) in &vis {
                let start = d.hits.partition_point(|h| h.page < page);
                for (j, h) in d.hits[start..].iter().enumerate().take_while(|(_, h)| h.page == page) {
                    let active = d.active_hit == Some(start + j);
                    for r in &h.rects {
                        let sr = on_page(prect, r);
                        if active {
                            painter.rect_filled(sr, 2, Color32::from_rgba_unmultiplied(124, 58, 237, 120));
                            painter.rect_stroke(sr, 2, Stroke::new(2.0, ACCENT), StrokeKind::Outside);
                        } else {
                            painter.rect_filled(sr, 2, Color32::from_rgba_unmultiplied(167, 139, 250, 84));
                        }
                    }
                }
            }
        }

        if let Some(h) = &hand {
            let (changes, note) = d.drawing.mouse(ui, h);
            changes.into_iter().for_each(|c| d.mark(req, c));
            actions.extend(note.map(|(page, at)| Action::NoteAt(page, at)));
            d.drawing.paint(&painter, h, settings.night);
        }
        if d.drawing.typing() && (resp.clicked() && hand.is_none() || d.drawing.field(ui, &vis, k_cur, settings.night, paper, front)) {
            d.end_typing(req);
        }

        if let Some(c) = &d.crop
            && let Some((_, r)) = c.frame.and_then(|f| vis.iter().find(|v| v.0 == f.0))
        {
            c.paint(&painter, *r, k_cur);
        }
        if let Some(r) = &d.redact {
            vis.iter().for_each(|(page, area)| r.paint(&painter, *page, *area, k_cur));
        }
        d.read_at = vis.iter().find(|v| v.0 == d.current).map(|v| (v.1, k_cur));
        // An empty field can't be seen on many forms.
        if !(present || tool.is_some() || cropping || redacting || d.forms.other) {
            for (page, r) in &vis {
                d.forms.open(*page).for_each(|f| fill_in::tint(&painter, on_page(*r, &f.area)));
                if d.cutting {
                    continue;
                }
                // Fields and links for the keyboard. The mouse has them already.
                for f in d.forms.open(*page).filter(|f| !d.forms.now.as_ref().is_some_and(|n| n.page == *page && n.field.index == f.index)) {
                    let one = ui.interact(on_page(*r, &f.area), Id::unique(("field", d.id, page, f.index)), Sense::focusable_noninteractive());
                    one.widget_info(|| fill_in::told(f));
                    if voice::entered(&one) {
                        actions.push(Action::Field(*page, f.clone()));
                    }
                    voice::ring(ui, &one, one.rect.expand(2.0), 2);
                }
                let Some(text) = d.texts.get(page) else { continue };
                for (i, (area, link)) in text.links.iter().enumerate() {
                    // Some files have the same one twice.
                    if i > 0 && text.links[i - 1].0 == *area {
                        continue;
                    }
                    let one = ui.interact(on_page(*r, area), Id::unique(("link", d.id, page, i)), Sense::focusable_noninteractive());
                    one.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, link_name(text, area, link)));
                    if voice::entered(&one) {
                        actions.push(match link {
                            Link::Page(p) => Action::GoTo(*p),
                            Link::Uri(u) => Action::OpenLink(u.clone()),
                        });
                    }
                    voice::ring(ui, &one, one.rect.expand(2.0), 2);
                }
                for (area, note) in &text.notes {
                    voice::words(ui, on_page(*r, area), &fill("Note: {text}", &[("text", note)]));
                }
            }
        }
        // A tick was changed since the field was read.
        let on = d.forms.now.as_ref().and_then(|n| Some(d.forms.field(n.page, n.field.index)?.on));
        if let (Some(n), Some(on)) = (d.forms.now.as_mut(), on) {
            n.field.on = on;
        }
        // The field being filled in lies over the page.
        if let Some(n) = d.forms.now.as_mut()
            && let Some((_, r)) = vis.iter().find(|v| v.0 == n.page)
            && !(present || tool.is_some() || cropping || redacting)
        {
            let (page, index) = (n.page, n.field.index);
            match n.show(ui, on_page(*r, &n.field.area), rect, k_cur, settings.night) {
                Some(fill_in::Did::End(true)) => d.end_field(req),
                Some(fill_in::Did::End(false)) => d.forms.now = None,
                Some(fill_in::Did::Next(on)) => {
                    d.end_field(req);
                    d.next_field(req, page, index, on);
                }
                Some(fill_in::Did::Press) => {
                    if let Some(mut f) = d.forms.now.take().map(|n| n.field) {
                        // It may have been pressed since it was read.
                        f.on = d.forms.field(page, index).map_or(f.on, |now| now.on);
                        d.press_field(req, page, f);
                    }
                }
                None => {}
            }
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        } else if d.forms.now.is_some() {
            // Out of sight, or something else is being done.
            d.end_field(req);
        }

        // A note's text, or a link's address, shown beside the pointer.
        let tip = note.or(match &link {
            Some(Link::Uri(u)) => Some(u.chars().take(400).collect()),
            Some(Link::Page(p)) => Some(fill("Go to page {n}", &[("n", &(p + 1))])),
            None => None,
        });
        if let (Some(text), Some(pos), true) = (tip, pointer, resp.hovered() && !resp.dragged() && !busy && !cropping && !redacting && !menu::open(ui)) {
            let tip_painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::unique("page-tip")));
            let galley = tip_painter.layout(text, theme::body(), INK, 320.0);
            let size = galley.size() + vec2(SPACE_3 * 2.0, SPACE_2 * 2.0);
            let mut min = pos + vec2(14.0, 18.0);
            min.x = min.x.min(rect.max.x - size.x - 4.0);
            min.y = min.y.min(rect.max.y - size.y - 4.0);
            let tip_rect = Rect::from_min_size(min, size);
            tip_painter.rect(tip_rect, CornerRadius::same(RADIUS_MD), BG_300, Stroke::new(1.0, LINE_STRONG), StrokeKind::Inside);
            tip_painter.galley(tip_rect.min + vec2(SPACE_3, SPACE_2), galley, INK);
        }

        // Request what is missing, nearest the centre first. Anything queued that is no longer
        // wanted is made stale so the worker never renders pages you have scrolled past.
        let wanted_keys: HashSet<TileKey> = wanted.iter().map(|w| w.0).collect();
        if d.pending.iter().any(|k| !wanted_keys.contains(k)) {
            gens.tile.fetch_add(1, Ordering::Relaxed);
            d.pending.clear();
        }
        let stamp = gens.tile.load(Ordering::Relaxed);
        wanted.sort_by(|a, b| a.1.total_cmp(&b.1));
        for ((page, bits, tx, ty), _) in wanted {
            if d.pending.insert((page, bits, tx, ty)) {
                let _ = req.send(Req::Tile { id: d.id, page, scale: f32::from_bits(bits), tx, ty, stamp });
            }
        }

        if let Some(thumb) = bar {
            painter.rect_filled(thumb, CornerRadius::same(4), LINE_STRONG);
        }
    }

    /// The choice above the page while it is cropped.
    fn crop_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let (page, chosen, n) = (d.crop_page(), d.crop_chosen(), d.n());
        let hidden = d.crop_pages().iter().any(|p| d.cropped.contains(p));
        let Some(c) = &mut d.crop else { return };
        if chosen.is_none() && c.scope == Scope::Chosen {
            c.scope = Scope::This;
        }
        match crop::bar(ui, c, page, chosen, n, hidden) {
            Some(crop::Choice::Crop) => actions.push(Action::CropNow),
            Some(crop::Choice::Whole) => actions.push(Action::UncropMeant),
            Some(crop::Choice::Cancel) => actions.push(Action::CropEnd),
            None => {}
        }
    }

    /// The choice above the page while something is marked for redaction.
    fn redact_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(r) = self.docs.get_mut(self.active).and_then(|d| d.redact.as_mut()) else { return };
        match redact_page::bar(ui, r) {
            Some(redact_page::Choice::Redact) => actions.push(Action::RedactNow),
            Some(redact_page::Choice::Clear) => r.marks.clear(),
            Some(redact_page::Choice::Cancel) => actions.push(Action::RedactEnd),
            None => {}
        }
    }

    fn flush_thumbs(&mut self) {
        let Self { docs, req, gens, active, .. } = self;
        let Some(d) = docs.get_mut(*active) else { return };
        let mut wanted: HashSet<u32> = d.thumb_wanted.drain(..).collect();
        if d.thumbs.len() > THUMBS_MOST {
            let near = THUMBS_MOST as u32 / 4;
            d.thumbs.retain(|p, _| wanted.contains(p) || p.abs_diff(d.current) <= near);
        }
        wanted.retain(|p| !d.thumbs.contains_key(p));
        if d.thumb_pending.iter().any(|p| !wanted.contains(p)) {
            gens.thumb.fetch_add(1, Ordering::Relaxed);
            d.thumb_pending.clear();
        }
        let stamp = gens.thumb.load(Ordering::Relaxed);
        let mut list: Vec<u32> = wanted.into_iter().collect();
        list.sort_unstable();
        for page in list {
            if d.thumb_pending.insert(page) {
                let _ = req.send(Req::Thumb { id: d.id, page, width: THUMB_W, stamp });
            }
        }
    }

    /// Whether the pop-up may show for the release found: not if "Later" put this version off
    /// and that day isn't over.
    fn popup_due(&self) -> bool {
        match (&self.settings.update_found, &self.settings.update_later) {
            (Some(found), Some((later, until))) => found != later || settings::now() >= *until,
            _ => true,
        }
    }

    /// Takes results from the update worker.
    fn poll_update(&mut self, ctx: &egui::Context, _now: f64) {
        while let Ok(u) = self.update_rx.try_recv() {
            let quiet = std::mem::take(&mut self.quiet_check);
            // Remember what the check found, so it is offered again after a restart.
            match &u {
                Update::Available(version) | Update::Ready(version, _) => {
                    self.settings.update_found = Some(version.clone());
                    if self.selftest.is_none() {
                        self.settings.save();
                    }
                }
                Update::UpToDate if self.settings.update_found.is_some() => {
                    self.settings.update_found = None;
                    if self.selftest.is_none() {
                        self.settings.save();
                    }
                }
                _ => {}
            }
            match &u {
                Update::Available(_) if quiet => {
                    self.update_popup = self.popup_due();
                }
                // A background check that fails or finds nothing stays silent, but a release
                // found earlier is still on offer.
                Update::Failed(_) | Update::UpToDate if quiet => {
                    if !matches!(self.update, Update::Available(_)) || matches!(u, Update::UpToDate) {
                        self.update = Update::Idle;
                    }
                    continue;
                }
                // Put off meanwhile: it is offered again when that day is over, and stays on offer in Settings.
                Update::Ready(version, _) if std::mem::take(&mut self.put_off) => {
                    self.update = Update::Available(version.clone());
                    continue;
                }
                // Closes as if asked to, so unsaved changes come first. The setup runs after that.
                Update::Ready(_, file) => {
                    self.setup = Some(file.clone());
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            self.update = u;
        }
    }

    /// Shorui, or another window that kept the list of problems, ended without closing. Says so once, after
    /// anything more pressing.
    fn ended_badly_notice(&mut self, ctx: &egui::Context, now: f64) {
        const SETTLED: f64 = 1.5;
        if self.ended_badly.is_none() && shorui_problems::another_crashed() {
            self.ended_badly = Some(key("Another Shorui window ended without closing. Settings, Problems has a list of what went wrong."));
        }
        let Some(text) = self.ended_badly.map(tr) else { return };
        let opened = self.first_frame.map_or(0.0, |f| (self.t0.elapsed() - f).as_secs_f64());
        if opened < SETTLED {
            return ctx.request_repaint_after(Duration::from_secs_f64(SETTLED - opened));
        }
        let asking = self.confirm.is_some() || self.password_prompt.is_some() || self.note_prompt.is_some() || !self.locked.is_empty();
        let covered = self.settings_open || self.converter.open || self.update_popup || self.present.is_some() || self.full;
        if asking || covered || self.toast.is_some() || self.fatal.is_some() {
            return;
        }
        self.ended_badly = None;
        match self.books.as_ref().filter(|b| self.books_open && !b.failed) {
            Some(b) => b.say(text),
            None => {
                self.toast = Some(Toast { text: text.into(), until: now + 10.0, error: false });
                ctx.request_repaint();
            }
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let before = self.settings.clone();
        let icon = self
            .about_icon
            .get_or_insert_with(|| {
                let image = egui::ColorImage::from_rgba_unmultiplied([64, 64], include_bytes!("../assets/icon-64.rgba"));
                ctx.load_texture("icon", image, egui::TextureOptions::LINEAR)
            })
            .clone();
        let mut close = false;
        let section = |ui: &mut Ui, text: &str| {
            ui.add_space(SPACE_3);
            ui.label(RichText::new(text).font(theme::label()).color(INK_MUTED));
        };
        let primary =
            |text: &str| egui::Button::new(RichText::new(text).font(theme::label()).color(ON_ACCENT)).fill(ACCENT);
        let plain = |text: &str| egui::Button::new(RichText::new(text).font(theme::label()));
        // The title, "Done" and some air stay outside of what scrolls.
        let max_h = (ctx.content_rect().height() - 180.0).max(160.0);
        let modal = egui::Modal::new(Id::unique("settings")).frame(theme::modal_frame()).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.spacing_mut().item_spacing.y = SPACE_2;
            if self.problems.open {
                close = self.problems.ui(ui, max_h);
                return;
            }
            voice::cover(ui, tr("Settings"));
            voice::title(ui, tr("Settings"));
            egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
            ui.set_width(452.0);

            // First, so that it's found in a language one can't read.
            section(ui, tr("Language"));
            ui.horizontal_wrapped(|ui| {
                let all = words::Lang::ALL.map(|l| (Some(l), l.name()));
                for (value, text) in [(None, tr("Same as Windows"))].into_iter().chain(all) {
                    let on = self.settings.language == value;
                    let button = ui.add(if on { primary(text) } else { plain(text) });
                    voice::chosen(&button, on);
                    if button.clicked() {
                        self.settings.language = value;
                    }
                }
            });

            section(ui, tr("When a PDF opens"));
            ui.horizontal_wrapped(|ui| {
                for (value, text) in
                    [(OpenZoom::FitWidth, tr("Fit width")), (OpenZoom::FitPage, tr("Fit page")), (OpenZoom::Actual, "100%")]
                {
                    let on = self.settings.open_zoom == value;
                    let button = ui.add(if on { primary(text) } else { plain(text) });
                    voice::chosen(&button, on);
                    if button.clicked() {
                        self.settings.open_zoom = value;
                    }
                }
            });
            ui.checkbox(
                &mut self.settings.restore_session,
                RichText::new(tr("Reopen the last tabs when Shorui starts")).font(theme::body()),
            );
            if ui.checkbox(&mut self.settings.sidebar, RichText::new(tr("Show page thumbnails")).font(theme::body())).changed() {
                self.sidebar = self.settings.sidebar;
            }

            section(ui, tr("Editing"));
            ui.checkbox(
                &mut self.settings.editing,
                RichText::new(tr("Let pages be rotated, cropped, moved, inserted and deleted")).font(theme::body()),
            )
            .on_hover_text(words::keys("Ctrl+Shift+E"));
            ui.label(
                RichText::new(tr("While this is off, no page is changed by accident. Highlights, notes and drawing always work."))
                    .font(theme::caption())
                    .color(INK_MUTED),
            );

            section(ui, tr("Scanned pages"));
            if self.selftest.is_some() {
                // (For the picture of the engines, see `picture_bars`.)
                ui.scroll_to_cursor(Some(egui::Align::TOP));
            }
            if ui
                .checkbox(&mut self.settings.ocr, RichText::new(tr("Read scanned pages with OCR")).font(theme::body()))
                .on_hover_text(tr("Lets you find, select and highlight text in scans. Runs on this PC."))
                .changed()
            {
                self.gens.ocr.store(self.settings.ocr, Ordering::Relaxed);
                // Ask for page text again so the change shows on the pages already open.
                for d in &mut self.docs {
                    d.texts.clear();
                    d.text_pending.clear();
                }
            }
            let busy = self.ocr_download.is_some() || self.ocr_removing;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(SPACE_2, SPACE_2);
                let neural_ones = neural::READERS.iter().enumerate().map(|(n, r)| (Kind::Neural(n as u8), tr(r.name)));
                for (kind, name) in std::iter::once((Kind::Windows, "Windows")).chain(neural_ones) {
                    let on = self.settings.ocr_engine == kind;
                    let size = neural::download_size(kind);
                    let text = if kind.neural() && !neural::installed(kind) {
                        fill("{name}, {n} MB download", &[("name", &name), ("n", &size.div_ceil(1 << 20))])
                    } else {
                        name.to_string()
                    };
                    let button = if on { primary(&text) } else { plain(&text) };
                    // The one in use can have lost its files: then a click fetches them again.
                    let resp = ui.add_enabled(self.settings.ocr && (!busy || on), button);
                    voice::chosen(&resp, on);
                    if resp.clicked() && !busy && (!on || (kind.neural() && !neural::installed(kind))) {
                        self.ocr_error = None;
                        if neural::installed(kind) || !kind.neural() {
                            self.use_engine(kind);
                        } else {
                            self.ocr_download = Some((kind, 0, size));
                            neural::install(kind, self.pack_tx.clone(), ctx.clone());
                        }
                    }
                }
            });
            ui.label(RichText::new(tr("The large engine needs a lot of memory while it reads: up to 3 GB, or up to 8 GB on the graphics card.")).font(theme::caption()).color(INK_MUTED));
            if let Some((_, done, total)) = self.ocr_download {
                let mb = |b: u64| b as f32 / (1 << 20) as f32;
                ui.add(
                    egui::ProgressBar::new(if total > 0 { done as f32 / total as f32 } else { 0.0 })
                        .desired_height(6.0)
                        .fill(ACCENT),
                );
                ui.label(RichText::new(fill("Downloading {done} of {total} MB", &[("done", &format!("{:.0}", mb(done))), ("total", &format!("{:.0}", mb(total)))])).font(theme::caption()).color(INK_MUTED));
            } else if let Some(e) = &self.ocr_error {
                voice::loud(&ui.label(RichText::new(e).font(theme::caption()).color(DANGER)), egui::accesskit::Live::Assertive);
            } else {
                let status = self.gens.ocr_status.lock().map(|s| s.clone()).unwrap_or_default();
                let (text, color) = if !status.text.is_empty() {
                    (status.text, if status.error { DANGER } else { INK_MUTED })
                } else if self.settings.ocr_engine.neural() {
                    (tr("Neural OCR starts when a scanned page needs reading.").to_string(), INK_MUTED)
                } else {
                    (tr("Windows OCR reads in the languages installed in Windows.").to_string(), INK_MUTED)
                };
                ui.label(RichText::new(text).font(theme::caption()).color(color));
            }
            ui.label(
                RichText::new(tr("The neural engines read poor scans better and place every character exactly. They are a one-time download from Shorui's GitHub releases, checked against a fixed checksum, and run on this PC, on the graphics card when it can. Nothing you read is sent anywhere."))
                .font(theme::caption())
                .color(INK_MUTED),
            );
            if !busy && Kind::all().any(|k| k.neural() && neural::installed(k)) {
                if ui.link(RichText::new(tr("Remove the downloaded engines")).font(theme::caption())).clicked() {
                    if self.settings.ocr_engine.neural() {
                        self.use_engine(Kind::Windows);
                    }
                    self.ocr_removing = true;
                    self.aside(ctx, || Aside::Engines(neural::remove()));
                }
            }

            self.lookup_settings(ui, ctx);

            section(ui, tr("Highlight colour"));
            ui.horizontal_wrapped(|ui| {
                for (i, (name, rgb)) in settings::HIGHLIGHTS.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    ui.painter().circle_filled(rect.center(), 9.0, color);
                    if self.settings.highlight == i {
                        ui.painter().circle_stroke(rect.center(), 12.5, Stroke::new(2.0, ACCENT_BRIGHT));
                    }
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.settings.highlight == i, tr(name)));
                    voice::ring(ui, &resp, rect, RADIUS_MD);
                    if resp.on_hover_text(tr(name)).clicked() {
                        self.settings.highlight = i;
                    }
                }
            });

            // Windows only knows the installed one.
            if crate::place::portable().is_none() {
                section(ui, tr("Default app"));
                ui.horizontal_wrapped(|ui| {
                    if ui.add(plain(tr("Choose what Shorui opens"))).clicked() {
                        settings::open_default_apps();
                    }
                });
                ui.label(
                    RichText::new(tr("Opens Windows Settings, where you can set .pdf, .epub and others to Shorui."))
                        .font(theme::caption())
                        .color(INK_MUTED),
                );
            }

            section(ui, tr("Updates"));
            ui.checkbox(
                &mut self.settings.auto_update,
                RichText::new(tr("Check for updates when Shorui starts")).font(theme::body()),
            );
            ui.horizontal_wrapped(|ui| match self.update.clone() {
                Update::Available(version) => {
                    if ui.add(primary(&fill("Install {version}", &[("version", &version)]))).clicked() {
                        self.get_update(ctx, version);
                    }
                    ui.label(RichText::new(tr("A new version is available.")).font(theme::body()).color(INK_MUTED));
                }
                Update::Checking => {
                    ui.add_enabled(false, plain(tr("Checking||for a new version")));
                }
                Update::Downloading(version) => {
                    ui.add_enabled(false, plain(tr("Downloading||a new version")));
                    ui.label(RichText::new(fill("Getting {version}. Shorui will close to update.", &[("version", &version)])).font(theme::body()).color(INK_MUTED));
                }
                state => {
                    if ui.add(plain(tr("Check for updates"))).clicked() {
                        self.update = Update::Checking;
                        self.quiet_check = false;
                        self.settings.last_check = settings::now();
                        updates::check(true, self.update_tx.clone(), ctx.clone());
                    }
                    let (text, color) = match state {
                        Update::UpToDate => (tr("You have the latest version.").to_string(), INK_MUTED),
                        Update::Failed(e) => (e, DANGER),
                        _ => (String::new(), INK_MUTED),
                    };
                    voice::loud(&ui.label(RichText::new(text).font(theme::body()).color(color)), egui::accesskit::Live::Polite);
                }
            });
            ui.label(
                RichText::new(tr("The check asks GitHub for the latest release. Nothing about you or your files is sent."))
                    .font(theme::caption())
                    .color(INK_MUTED),
            );

            section(ui, tr("Problems"));
            if ui.add(plain(tr("Show problems"))).clicked() {
                self.problems.open = true;
            }
            ui.label(RichText::new(tr(problem_page::SHORT)).font(theme::caption()).color(INK_MUTED));

            section(ui, tr("About||heading: about Shorui"));
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Image::new(&icon).fit_to_exact_size(Vec2::splat(48.0)));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(format!("Shorui {}", settings::VERSION)).font(theme::body()).color(INK));
                    ui.label(
                        RichText::new(tr("Free, made by invictus-1. GPLv3 with additional terms, no warranty. Uses PDFium."))
                            .font(theme::caption())
                            .color(INK_MUTED),
                    );
                    ui.label(
                        RichText::new(tr("If you paid someone for it, the money didn't go to the people who made it."))
                            .font(theme::caption())
                            .color(INK_MUTED),
                    );
                    if ui.link(RichText::new("github.com/invictus-1/Shorui").font(theme::caption())).clicked() {
                        settings::open_url(settings::REPO_URL);
                    }
                });
            });

            });
            ui.add_space(SPACE_3);
            // In a line of its own: by itself it takes all the height there was before the window got smaller.
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary(tr("Done"))).clicked() {
                        close = true;
                    }
                });
            });
        });
        // It finds its size over a few frames.
        let height = modal.response.rect.height();
        let id = Id::unique("settings-height");
        if ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<f32>(id), height)) != height {
            ctx.request_repaint();
        }
        if close || modal.should_close() {
            self.settings_open = false;
            self.problems = ProblemPage::default();
        }
        if self.settings != before {
            self.settings.save();
            if self.settings.language != before.language {
                self.settings.speak();
                theme::fonts(ctx);
                if let Some(b) = &self.books {
                    b.speak();
                }
            }
        }
    }

    /// A portable copy is only shown where the new one is: a setup would install a second Shorui.
    fn get_update(&mut self, ctx: &egui::Context, version: String) {
        self.put_off = false;
        if crate::place::portable().is_some() {
            settings::open_url(&format!("{}/releases/tag/v{version}", settings::REPO_URL));
            self.update_popup = false;
            return;
        }
        self.update = Update::Downloading(version);
        updates::download(self.update_tx.clone(), ctx.clone());
    }

    /// "A new version is available": Update now, or Later (not again today).
    fn update_popup(&mut self, ctx: &egui::Context) {
        let busy = self.settings_open || self.converter.open || self.confirm.is_some() || self.password_prompt.is_some() || self.note_prompt.is_some();
        if !self.update_popup || busy || self.present.is_some() {
            return;
        }
        let (version, downloading) = match self.update.clone() {
            Update::Available(version) => (version, false),
            Update::Downloading(version) => (version, true),
            Update::Failed(_) => {
                // The download failed: Settings shows why and can try again.
                self.update_popup = false;
                return;
            }
            _ => {
                self.update_popup = false;
                return;
            }
        };
        let primary = |text: &str| egui::Button::new(RichText::new(text).font(theme::label()).color(ON_ACCENT)).fill(ACCENT);
        let plain = |text: &str| egui::Button::new(RichText::new(text).font(theme::label()));
        let ready = self.may_answer(ctx);
        let mut choice = 0;
        let modal = egui::Modal::new(Id::unique("update")).frame(theme::modal_frame()).show(ctx, |ui| {
            ui.set_width(360.0);
            voice::cover(ui, tr("Update available"));
            voice::title(ui, tr("Update available"));
            ui.label(
                RichText::new(fill("Shorui {version} is ready to install. You have {old}.", &[("version", &version), ("old", &settings::VERSION)]))
                    .font(theme::body())
                    .color(INK_MUTED),
            );
            if ui.link(RichText::new(tr("What's new")).font(theme::caption())).clicked() {
                settings::open_url(&format!("{}/releases/tag/v{version}", settings::REPO_URL));
            }
            ui.add_space(SPACE_1);
            let note = if downloading {
                tr("Downloading the installer. Shorui closes when it starts.")
            } else if crate::place::portable().is_some() {
                tr("Update now shows the page with the new version. Close Shorui, then put the new files over the old ones. The Data folder keeps your settings.")
            } else {
                tr("Update now downloads the installer from GitHub, then Shorui closes so the installer can run.")
            };
            ui.label(RichText::new(note).font(theme::caption()).color(INK_MUTED));
            ui.add_space(SPACE_3);
            ui.horizontal_wrapped(|ui| {
                if !ready {
                    ui.disable();
                }
                if ui.add_enabled(!downloading, primary(if downloading { tr("Downloading||a new version") } else { tr("Update now") })).clicked() {
                    choice = 1;
                }
                let later = ui.add(plain(tr("Later||button")));
                voice::safe(&later, "update");
                if later.clicked() {
                    choice = 2;
                }
            });
        });
        if ready && modal.should_close() && choice == 0 {
            choice = 2;
        }
        match choice {
            1 => {
                self.get_update(ctx, version);
            }
            2 => {
                // Not again for this version until tomorrow; the dot on the gear stays.
                self.update_popup = false;
                self.put_off = downloading;
                self.settings.update_later = Some((version, settings::now() + 86_400));
                if self.selftest.is_none() {
                    self.settings.save();
                }
            }
            _ => {}
        }
    }

    /// Whether a question may be answered yet. Not while a double click on the one before may still go on.
    fn may_answer(&self, ctx: &egui::Context) -> bool {
        let left = self.quiet_until - ctx.input(|i| i.time);
        if left > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(left));
        }
        left <= 0.0
    }

    fn modals(&mut self, ctx: &egui::Context) {
        // "Close others" asks about one changed tab after the other.
        while self.confirm.is_none() {
            let Some(id) = self.to_close.pop_front() else { break };
            if self.docs.iter().any(|d| d.id == id && d.unsaved()) {
                self.confirm = Some(Confirm::CloseTab(id));
            }
        }
        if self.confirm.is_none()
            && let Some(id) = self.signed.pop_front()
        {
            self.confirm = Some(Confirm::Signed(id));
        }
        while self.password_prompt.is_none() {
            let Some((id, wrong)) = self.locked.pop_front() else { break };
            if self.docs.iter().any(|d| d.id == id) {
                self.password_prompt = Some((id, String::new(), wrong));
            }
        }
        let was = std::mem::replace(&mut self.shown, (self.confirm, self.password_prompt.as_ref().map(|p| p.0), self.note_prompt.is_some()));
        if was.0.is_some() && was.0 != self.shown.0 || was.1.is_some() && was.1 != self.shown.1 || was.2 && !self.shown.2 {
            let double = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
            self.quiet_until = ctx.input(|i| i.time) + f64::from(double) / 1000.0;
        }
        let ready = self.may_answer(ctx);

        let asking = self.confirm.is_some();
        if let Some((_, _, _, text, _)) = &mut self.note_prompt {
            let mut choice = 0;
            let modal = egui::Modal::new(Id::unique("note")).frame(theme::modal_frame()).show(ctx, |ui| {
                ui.set_width(360.0);
                voice::cover(ui, tr("Add note"));
                voice::title(ui, tr("Add note"));
                let field = ui.add(
                    egui::TextEdit::multiline(text).desired_rows(4).desired_width(f32::INFINITY).font(theme::body()),
                );
                let field = field.accessible_name(tr("Add note"));
                menu::edit(&field, text, false);
                // An open menu has the keyboard, or the question in front.
                // Tab goes on to the buttons, and it comes back when nothing has it.
                if !menu::open(ui) && !asking && ui.memory(|m| m.focused().is_none()) {
                    field.request_focus();
                }
                ui.add_space(SPACE_3);
                ui.horizontal_wrapped(|ui| {
                    if !ready {
                        ui.disable();
                    }
                    let add = egui::Button::new(RichText::new(tr("Add||button: the note")).font(theme::label()).color(ON_ACCENT)).fill(ACCENT);
                    if ui.add(add).clicked() {
                        choice = 1;
                    }
                    if ui.add(egui::Button::new(RichText::new(tr("Cancel")).font(theme::label()))).clicked() {
                        choice = 2;
                    }
                });
            });
            // A click beside it or Esc doesn't throw away what was typed.
            if ready && modal.should_close() && choice == 0 && text.trim().is_empty() {
                choice = 2;
            }
            match choice {
                1 => self.add_note(),
                2 => self.note_prompt = None,
                _ => {}
            }
        }

        let primary = |text: &str| {
            egui::Button::new(RichText::new(text).font(theme::label()).color(ON_ACCENT)).fill(ACCENT)
        };
        let plain = |text: &str| egui::Button::new(RichText::new(text).font(theme::label()));

        if let Some(Confirm::Signed(id)) = self.confirm {
            let mut choice = 0;
            let name = self.docs.iter().find(|d| d.id == id).map(|d| d.title.clone()).unwrap_or_default();
            let modal = egui::Modal::new(Id::unique("signed")).frame(theme::modal_frame()).show(ctx, |ui| {
                ui.set_width(380.0);
                voice::cover(ui, tr("This PDF is signed"));
                voice::title(ui, tr("This PDF is signed"));
                let body = fill("If you save over {name}, its digital signature is no longer valid. \"Save as\" keeps the signed file as it is.", &[("name", &name)]);
                ui.label(RichText::new(body).font(theme::body()).color(INK_MUTED));
                ui.add_space(SPACE_3);
                ui.horizontal_wrapped(|ui| {
                    if !ready {
                        ui.disable();
                    }
                    if ui.add(primary(tr("Save as"))).clicked() {
                        choice = 1;
                    }
                    if ui.add(plain(tr("Save over it"))).clicked() {
                        choice = 2;
                    }
                    let safe = ui.add(plain(tr("Cancel")));
                    voice::safe(&safe, ("signed", id));
                    if safe.clicked() {
                        choice = 3;
                    }
                });
            });
            if ready && modal.should_close() {
                choice = 3;
            }
            if choice != 0 {
                self.confirm = None;
            }
            match choice {
                1 if self.save_as(id) => {}
                2 => {
                    if let Some(path) = self.docs.iter().find(|d| d.id == id).map(|d| d.path.clone()) {
                        self.job(Req::Save { id, path, over: true });
                    }
                }
                1 | 3 => self.not_saved(id),
                _ => {}
            }
        } else if let Some(Confirm::SignedForm(id) | Confirm::Redact(id)) = self.confirm {
            let redact = matches!(self.confirm, Some(Confirm::Redact(_)));
            let Some(d) = self.docs.iter_mut().find(|d| d.id == id) else { return self.confirm = None };
            let title = if redact { tr("Redact what is marked?") } else { tr("This PDF is signed") };
            let body = if redact {
                let what = words::sentences(&[
                    &count("Text, pictures, drawings, notes and form fields under {n} marks are taken out of the document.", d.redact.as_ref().map_or(0, |r| r.marks.len()), &[]),
                    tr("You can undo it until you save. After that nobody can bring it back."),
                ]);
                let stays = words::sentences(&[
                    tr("Only what is marked goes: the same words in other places stay."),
                    tr("Attached files, videos, sounds, 3D models and scripts are left out of the whole document, because they could hold them too."),
                    tr("Two traces can stay: the gap is as wide as the words were, and the file's fonts can still list single letters of them."),
                    if d.forms.signed { tr("The digital signature is no longer valid then.") } else { "" },
                    if d.password.is_some() { tr("The saved file opens without its password.") } else { "" },
                ]);
                format!("{what}\n\n{stays}")
            } else {
                tr("If you fill it in, its digital signature is no longer valid. \"Save as\" keeps the signed file as it is.").to_string()
            };
            let mut choice = 0;
            let mut maker = d.redact.as_ref().is_some_and(|r| !r.keep_maker);
            let modal = egui::Modal::new(Id::unique("change-it")).frame(theme::modal_frame()).show(ctx, |ui| {
                ui.set_width(400.0);
                voice::cover(ui, title);
                voice::title(ui, title);
                ui.label(RichText::new(body).font(theme::body()).color(INK_MUTED));
                ui.add_space(SPACE_3);
                if redact {
                    ui.checkbox(&mut maker, RichText::new(tr("Leave out who made the file")).font(theme::body()));
                    ui.label(RichText::new(tr("The names of the author, of the programs and of who wrote the notes go, the title stays. The PDF printer of Windows writes your Windows user name there.")).font(theme::body()).color(INK_MUTED));
                    ui.add_space(SPACE_3);
                }
                ui.horizontal_wrapped(|ui| {
                    if !ready {
                        ui.disable();
                    }
                    if ui.add(primary(if redact { tr("Redact||button") } else { tr("Fill it in") })).clicked() {
                        choice = 1;
                    }
                    let safe = ui.add(plain(tr("Cancel")));
                    voice::safe(&safe, ("change it", id, redact));
                    if safe.clicked() {
                        choice = 2;
                    }
                });
            });
            if ready && modal.should_close() && choice == 0 {
                choice = 2;
            }
            if choice != 0 {
                self.confirm = None;
            }
            if let Some(r) = &mut d.redact {
                r.keep_maker = !maker;
            }
            let asked = if choice != 0 { self.asked_field.take() } else { None };
            if choice == 1 && redact {
                if let Some(r) = d.redact.take() {
                    d.edit(&self.req, Edit::Redact { marks: r.marks, keep_maker: r.keep_maker });
                    // This picture of the window has told the page already: it's made once more, without its words.
                    d.cutting = true;
                    ctx.request_discard("what is cut out isn't told");
                }
            } else if choice == 1 {
                d.forms.agreed = true;
                if let Some((page, field)) = asked {
                    d.press_field(&self.req, page, field);
                }
            }
        } else if self.confirm == Some(Confirm::Wait) {
            let mut choice = 0;
            let modal = egui::Modal::new(Id::unique("wait")).frame(theme::modal_frame()).show(ctx, |ui| {
                ui.set_width(340.0);
                voice::cover(ui, tr("Still working"));
                voice::title(ui, tr("Still working"));
                let body = tr("Shorui is still printing or saving a file. It closes by itself when that is done.");
                ui.label(RichText::new(body).font(theme::body()).color(INK_MUTED));
                ui.add_space(SPACE_3);
                ui.horizontal_wrapped(|ui| {
                    if !ready {
                        ui.disable();
                    }
                    if ui.add(plain(tr("Close anyway"))).clicked() {
                        choice = 1;
                    }
                    let safe = ui.add(plain(tr("Keep open")));
                    voice::safe(&safe, "wait");
                    if safe.clicked() {
                        choice = 2;
                    }
                });
            });
            if choice == 1 {
                self.confirm = None;
                self.quit_anyway = true;
                Self::quit(ctx);
            } else if (ready && modal.should_close()) || choice == 2 {
                self.stay();
            }
        } else if let Some(confirm) = &self.confirm {
            // The same question about the next tab is another one.
            let about = if let Confirm::CloseTab(id) = confirm { Some(*id) } else { None };
            let (title, body, one) = match confirm {
                Confirm::CloseTab(id) => {
                    let name = self.docs.iter().find(|d| d.id == *id).map(|d| d.title.clone()).unwrap_or_default();
                    (tr("Save changes?").to_string(), fill("{name} has changes that aren't saved.", &[("name", &name)]), true)
                }
                Confirm::Quit | Confirm::Wait | Confirm::Signed(_) | Confirm::SignedForm(_) | Confirm::Redact(_) => {
                    let k = self.unsaved();
                    let body = count("{n} documents have changes that aren't saved.", k, &[]);
                    (tr("Save changes?").to_string(), body, k == 1)
                }
            };
            let mut choice = 0;
            let modal = egui::Modal::new(Id::unique("confirm")).frame(theme::modal_frame()).show(ctx, |ui| {
                ui.set_width(340.0);
                voice::cover(ui, &title);
                voice::title(ui, &title);
                ui.label(RichText::new(body).font(theme::body()).color(INK_MUTED));
                ui.add_space(SPACE_3);
                ui.horizontal_wrapped(|ui| {
                    if !ready {
                        ui.disable();
                    }
                    if ui.add(primary(if one { tr("Save||button") } else { tr("Save all||button") })).clicked() {
                        choice = 1;
                    }
                    if ui.add(plain(tr("Discard||button: the changes"))).clicked() {
                        choice = 2;
                    }
                    let safe = ui.add(plain(tr("Cancel")));
                    voice::safe(&safe, ("confirm", about));
                    if safe.clicked() {
                        choice = 3;
                    }
                });
            });
            if ready && modal.should_close() {
                choice = 3;
            }
            if choice == 3 {
                self.to_close.clear();
            }
            if choice != 0 {
                match (self.confirm.take().unwrap(), choice) {
                    (Confirm::CloseTab(id), 1) => {
                        let Self { docs, req, .. } = self;
                        if let Some(d) = docs.iter_mut().find(|d| d.id == id) {
                            d.end_field(req);
                            d.close_after_save = true;
                            let (id, path) = (d.id, d.path.clone());
                            self.job(Req::Save { id, path, over: false });
                        }
                    }
                    (Confirm::CloseTab(id), 2) => {
                        if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                            self.close(i);
                        }
                    }
                    (Confirm::Quit, 1) => {
                        self.add_note();
                        self.docs.iter_mut().for_each(|d| d.end_field(&self.req));
                        self.quit_after_save = true;
                        for d in self.docs.iter().filter(|d| d.unsaved()) {
                            self.job(Req::Save { id: d.id, path: d.path.clone(), over: false });
                        }
                    }
                    (Confirm::Quit, 2) => {
                        self.quit_confirmed = true;
                        Self::quit(ctx);
                    }
                    (Confirm::Quit, _) => self.stay(),
                    _ => {}
                }
            }
        }

        if let Some((id, text, wrong)) = &mut self.password_prompt {
            let id = *id;
            let name = self.docs.iter().find(|d| d.id == id).map(|d| d.title.clone()).unwrap_or_default();
            let mut choice = 0;
            let modal = egui::Modal::new(Id::unique("password")).frame(theme::modal_frame()).show(ctx, |ui| {
                ui.set_width(340.0);
                voice::cover(ui, tr("Password needed"));
                voice::title(ui, tr("Password needed"));
                let name: String = name.chars().take(120).collect();
                let note = if *wrong { fill("That password didn't open {name}.", &[("name", &name)]) } else { fill("{name} is locked.", &[("name", &name)]) };
                let said = ui.label(RichText::new(&note).font(theme::body()).color(if *wrong { DANGER } else { INK_MUTED }));
                if *wrong {
                    voice::loud(&said, egui::accesskit::Live::Assertive);
                }
                let field = ui.add(egui::TextEdit::singleline(text).password(true).desired_width(f32::INFINITY)).accessible_name(note);
                menu::edit(&field, text, true);
                // Enter on "Cancel" is for that one.
                let mine = field.has_focus() || field.lost_focus();
                if !menu::open(ui) && ui.memory(|m| m.focused().is_none()) {
                    field.request_focus();
                }
                if mine && ui.input(|i| i.key_pressed(Key::Enter)) {
                    choice = 1;
                }
                ui.add_space(SPACE_3);
                ui.horizontal_wrapped(|ui| {
                    if !ready {
                        ui.disable();
                    }
                    if ui.add(primary(tr("Open||button"))).clicked() {
                        choice = 1;
                    }
                    if ui.add(plain(tr("Cancel"))).clicked() {
                        choice = 2;
                    }
                });
            });
            if ready && modal.should_close() && choice == 0 {
                choice = 2;
            }
            if choice != 0 {
                let (_, text, _) = self.password_prompt.take().unwrap();
                if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                    if choice == 1 {
                        let d = &mut self.docs[i];
                        d.password = Some(text.clone());
                        let _ = self.req.send(Req::Open { id, path: d.path.clone(), password: Some(text) });
                    } else {
                        self.close(i);
                    }
                }
            }
        }
    }

    /// Gives a screen reader the page being read: its name, and its words, line by line. Only this page, and none of
    /// it while something is cut out of it.
    fn tell_page(&mut self, ctx: &egui::Context, now: f64) {
        let Some(d) = self.docs.get_mut(self.active).filter(|d| !self.books_open && !d.loading && d.n() > 0) else { return };
        let moved = d.moved.take();
        let Some(id) = d.read.filter(|id| ctx.has_accesskit_node(*id)) else { return };
        let place = fill("Page {n} of {all}", &[("n", &(d.current + 1)), ("all", &d.n())]);
        // A new page is read out by itself, as the keyboard goes to it. Within one a key would say nothing at all: PageDown
        // tells the place each time, the small steps of the arrow keys only once on each page.
        const THERE: f64 = 1.5;
        if let Some((from, far)) = moved {
            if from != d.current {
                d.place = Some((d.current, now));
            } else if far || d.place.is_none_or(|p| p.0 != d.current) {
                d.place = Some((d.current, now + THERE));
            }
        }
        if let Some((_, until)) = d.place.filter(|p| p.0 == d.current && p.1 > now) {
            voice::notice(ctx, "place", ctx.content_rect(), &place, false);
            ctx.request_repaint_after(Duration::from_secs_f64(until - now));
        }
        let mut name = format!("{}, {place}", d.title);
        let text = d.texts.get(&d.current).filter(|_| !d.cutting);
        if let Some(text) = text {
            let (area, k) = d.read_at.unwrap_or((Rect::ZERO, 1.0));
            let lines = read_lines(text, area.min, k);
            if lines.is_empty() {
                name = format!("{name}, {}", tr("No text on this page"));
            }
            voice::page(ctx, id, lines);
        } else {
            voice::page(ctx, id, Vec::new());
            // A scan takes a while.
            const SOON: f64 = 1.0;
            let left = d.read_since + SOON - now;
            if left > 0.0 {
                ctx.request_repaint_after(Duration::from_secs_f64(left));
            } else if !d.cutting {
                voice::notice(ctx, "scan", Rect::ZERO, tr("Looking for text on the page"), false);
            }
        }
        ctx.accesskit_node_builder(id, |n| {
            n.set_role(egui::Role::Document);
            n.set_label(name);
        });
    }

    fn toast(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let Some(t) = &self.toast else { return };
        if now >= t.until {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_secs_f64(t.until - now));
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("toast")));
        let screen = ctx.content_rect();
        let color = if t.error { DANGER } else { INK };
        let galley = painter.layout(t.text.clone(), theme::body(), color, (screen.width() - 2.0 * SPACE_6 * 2.0).max(200.0));
        let size = galley.size() + vec2(SPACE_4 * 2.0, SPACE_2 * 2.0);
        let rect = Rect::from_min_size(pos2(screen.center().x - size.x / 2.0, screen.max.y - size.y - SPACE_6), size);
        voice::notice(ctx, "toast", rect, &t.text, t.error);
        painter.rect(rect, CornerRadius::same(RADIUS_LG), BG_300, Stroke::new(1.0, LINE_STRONG), StrokeKind::Inside);
        painter.galley(rect.min + vec2(SPACE_4, SPACE_2), galley, INK);
    }

    /// One picture of each bar and question over the first page, to look at in every language.
    fn picture_bars(&mut self, ctx: &egui::Context) {
        const ALL: [&str; 12] = ["drawing", "writing", "redact", "redact-question", "aloud", "crop", "form", "field", "scan-copy", "engines", "look-up", "dictionary"];
        // Another width than the usual one, down to the narrowest there is.
        let wide = std::env::var("SHORUI_SELFTEST_BARS").ok().and_then(|w| w.parse::<f32>().ok()).filter(|w| *w >= 560.0);
        if let Some(w) = wide.filter(|w| (ctx.content_rect().width() - w).abs() > 2.0) {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(w, 700.0)));
            return ctx.request_repaint();
        }
        ctx.request_repaint();
        let Some(boxes) = self.docs.get(self.active).filter(|d| !d.loading && d.complete).and_then(|d| Some(d.texts.get(&0)?.boxes.clone())) else { return };
        if self.lookup.waiting() {
            return;
        }
        let Some(t) = &mut self.selftest else { return };
        t.frames += 1;
        let (k, frame) = (t.phase as usize, t.frames);
        let Some(name) = ALL.get(k) else { std::process::exit(0) };
        if frame == 12 {
            let (to, shots) = (t.dir.join(format!("{name}.bmp")), t.shots.clone());
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let _ = write_bmp(&to, &img);
                shots.fetch_add(1, Ordering::Relaxed);
            })));
        } else if frame > 12 && t.shots.load(Ordering::Relaxed) as usize > k {
            (t.phase, t.frames) = (t.phase + 1, 0);
        }
        // A window nobody sees has no keyboard, so a field closes at once there: it is opened right before its picture.
        if frame != 1 && !(k == 7 && frame == 11) {
            return;
        }
        self.settings.editing = true;
        self.confirm = None;
        let actions = match k {
            0 => vec![Action::Draw(Do::Tool(Tool::Shape(render::marks::Shape::Rectangle)))],
            1 => vec![Action::Draw(Do::Tool(Tool::Text))],
            2 => vec![Action::Redact],
            3 => vec![Action::RedactNow],
            4 => vec![Action::RedactEnd, Action::Aloud(Ask::Start)],
            5 => vec![Action::Aloud(Ask::Stop), Action::Crop(None)],
            // Its form fields, and the first of them being filled in.
            6 => {
                self.docs[self.active].crop = None;
                vec![]
            }
            7 => {
                let first = self.docs[self.active].forms.field(0, 0).cloned();
                first.map(|f| Action::Field(0, f)).into_iter().collect()
            }
            8 => {
                self.scan_copy = Some((self.docs[self.active].id, scans::Step::Reading(1)));
                Vec::new()
            }
            9 => vec![Action::Settings],
            10 => {
                (self.settings_open, self.scan_copy) = (false, None);
                // A word of the page, if it has this one: selected, and read as the menu reads it.
                let d = &mut self.docs[self.active];
                let from = d.texts[&0].chars.windows(2).position(|w| w == ['食', 'べ']);
                d.sel = from.map(|i| ((0, i as u32), (0, i as u32 + 4)));
                vec![Action::Lookup(lookup::Ask::Word(lookup::word(d).unwrap_or("食べました".into())))]
            }
            _ => vec![Action::Lookup(lookup::Ask::Settings)],
        };
        self.apply(ctx, actions);
        if let (2, Some(r)) = (k, self.docs[self.active].redact.as_mut()) {
            r.marks = line_rects(&boxes[..boxes.len().min(60)]).into_iter().map(|r| (0, r)).collect();
        }
    }

    fn run_selftest(&mut self, ctx: &egui::Context, ui_time: Duration) {
        let Some(t) = &mut self.selftest else { return };
        if std::env::var_os("SHORUI_SELFTEST_HOME").is_some() {
            // The start screen with recent files from the settings in SHORUI_CONFIG_DIR.
            ctx.request_repaint();
            t.frames += 1;
            match t.phase {
                0 if t.frames > 5 && self.cover_pending.is_empty() && !self.covers.is_empty() => {
                    t.log += &format!("start screen: {} recent files, {} covers\n", self.settings.recent.len(), self.covers.len());
                    let (dir, shots) = (t.dir.clone(), t.shots.clone());
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                        let _ = write_bmp(&dir.join("home.bmp"), &img);
                        shots.fetch_add(1, Ordering::Relaxed);
                    })));
                    t.phase = 1;
                }
                1 if t.shots.load(Ordering::Relaxed) >= 1 => {
                    let _ = std::fs::write(t.dir.join("log.txt"), &t.log);
                    std::process::exit(0);
                }
                _ => {}
            }
            return;
        }
        if std::env::var_os("SHORUI_SELFTEST_BARS").is_some() {
            return self.picture_bars(ctx);
        }
        let Some(d) = self.docs.get_mut(self.active) else { return };
        if let Some(word) = std::env::var_os("SHORUI_SELFTEST_OCR") {
            ctx.request_repaint();
            match t.phase {
                0 if !d.loading && d.complete && d.texts.contains_key(&0) && self.ocr_download.is_none() => {
                    let x = &d.texts[&0];
                    let sample: String = x.chars.iter().take(70).filter(|c| **c != '\r' && **c != '\n').collect();
                    t.log += &format!(
                        "scanned page 1: text from OCR: {}, {} characters, starts {:?}\n",
                        x.ocr,
                        x.chars.len(),
                        sample
                    );
                    d.search_open = true;
                    d.query = word.to_string_lossy().into_owned();
                    start_search(d, &self.req, &self.gens);
                    d.sel = Some(((0, 0), (0, 40)));
                    t.zoom_started = Some(Instant::now());
                    t.phase = 1;
                }
                1 if d.search_done && d.complete => {
                    let ms = t.zoom_started.unwrap().elapsed().as_secs_f64() * 1000.0;
                    let mut pages: Vec<u32> = d.hits.iter().map(|h| h.page).collect();
                    pages.dedup();
                    t.log += &format!(
                        "search {:?} over {} scanned pages: {} matches on {} pages in {ms:.0} ms\n",
                        d.query,
                        d.n(),
                        d.hits.len(),
                        pages.len()
                    );
                    let status = self.gens.ocr_status.lock().map(|s| s.text.clone()).unwrap_or_default();
                    t.log += &format!("engine: {status}\n");
                    let (dir, shots) = (t.dir.clone(), t.shots.clone());
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                        let _ = write_bmp(&dir.join("ocr.bmp"), &img);
                        shots.fetch_add(1, Ordering::Relaxed);
                    })));
                    t.phase = 2;
                }
                2 if t.shots.load(Ordering::Relaxed) >= 1 => {
                    // Copy each page's text in turn, for scoring against the ground truth.
                    self.last_copied = None;
                    t.frames = 0;
                    let _ = self.req.send(Req::Copy { id: d.id, from: (0, 0), to: (0, u32::MAX) });
                    t.phase = 3;
                }
                3 if self.last_copied.is_some() => {
                    let text = self.last_copied.take().unwrap_or_default();
                    let dump = t.dir.join("ocr-text.txt");
                    let mut all = std::fs::read_to_string(&dump).unwrap_or_default();
                    if t.frames == 0 {
                        all.clear();
                    } else {
                        all.push_str("\n\u{c}\n");
                    }
                    all.push_str(&text);
                    let _ = std::fs::write(&dump, all);
                    t.frames += 1;
                    if t.frames < d.n() {
                        let page = t.frames;
                        let _ = self.req.send(Req::Copy { id: d.id, from: (page, 0), to: (page, u32::MAX) });
                    } else {
                        let _ = std::fs::write(t.dir.join("log.txt"), &t.log);
                        std::process::exit(0);
                    }
                }
                _ => {}
            }
            return;
        }
        ctx.request_repaint();
        let elapsed = self.t0.elapsed().as_secs_f64() * 1000.0;
        let shot = |name: &'static str, t: &SelfTest| {
            let (dir, shots) = (t.dir.clone(), t.shots.clone());
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let _ = write_bmp(&dir.join(name), &img);
                shots.fetch_add(1, Ordering::Relaxed);
            })));
        };
        // As `App::job`.
        let job = |req| {
            self.jobs.fetch_add(1, Ordering::Relaxed);
            let _ = self.req.send(req);
        };
        // Mode switches wait until the borrows of the test state and document end.
        let mut todo = 0;
        match t.phase {
            0 if !d.loading && d.complete => {
                t.log += &format!("first page sharp at {elapsed:.1} ms after launch\n");
                shot("open.bmp", t);
                t.phase = 1;
            }
            1 if t.shots.load(Ordering::Relaxed) >= 1 => {
                t.phase = 2;
                t.frames = 0;
                t.zoom_started = Some(Instant::now());
            }
            2 => {
                // Zoom in ~8x over 70 frames, then back out, as fast as frames come.
                let f = if t.frames < 70 { 1.03 } else { 1.0 / 1.03 };
                d.fit = Fit::None;
                let anchor = d.view * vec2(0.4, 0.3);
                d.set_zoom(d.zoom * f, anchor, ctx.input(|i| i.time));
                t.frames += 1;
                t.max_ui = t.max_ui.max(ui_time);
                t.sum_ui += ui_time;
                if t.frames == 70 {
                    shot("zoomed-mid-gesture.bmp", t);
                }
                if t.frames >= 140 {
                    let wall = t.zoom_started.unwrap().elapsed().as_secs_f64() * 1000.0;
                    t.log += &format!(
                        "zoom gesture: 140 frames in {wall:.0} ms ({:.1} fps); time spent building a frame: avg {:.2} ms, worst {:.2} ms\n",
                        140000.0 / wall,
                        t.sum_ui.as_secs_f64() * 1000.0 / 140.0,
                        t.max_ui.as_secs_f64() * 1000.0
                    );
                    t.phase = 3;
                    t.zoom_started = Some(Instant::now());
                    d.set_zoom(4.0, anchor, ctx.input(|i| i.time));
                }
            }
            3 if d.complete => {
                let ms = t.zoom_started.unwrap().elapsed().as_secs_f64() * 1000.0;
                t.log += &format!("jump to 400%: sharp after {ms:.0} ms (includes the {:.0} ms settle delay)\n", SETTLE * 1000.0);
                shot("zoom-400.bmp", t);
                t.phase = 4;
            }
            4 if t.shots.load(Ordering::Relaxed) >= 3 => {
                // Search and selection, with the results list showing.
                self.side_tab = SideTab::Results;
                d.fit = Fit::Page;
                d.go_to(0);
                d.search_open = true;
                d.query = "Kerning  glyph".into();
                start_search(d, &self.req, &self.gens);
                d.sel = Some(((0, 0), (0, 44)));
                t.zoom_started = Some(Instant::now());
                t.phase = 5;
            }
            5 if d.search_done && d.complete && d.texts.contains_key(&0) && d.fit_zoom(Fit::Page) == d.zoom => {
                let ms = t.zoom_started.unwrap().elapsed().as_secs_f64() * 1000.0;
                let mut pages: Vec<u32> = d.hits.iter().map(|h| h.page).collect();
                pages.dedup();
                t.log += &format!(
                    "search \"kerning glyph\": {} matches on {} pages in {ms:.0} ms, active match on page {}\n",
                    d.hits.len(),
                    pages.len(),
                    d.active_hit.map(|a| d.hits[a].page + 1).unwrap_or(0)
                );
                let _ = self.req.send(Req::Copy { id: d.id, from: (0, 0), to: (0, 44) });
                shot("search.bmp", t);
                t.phase = 6;
            }
            6 if t.shots.load(Ordering::Relaxed) >= 4 && self.last_copied.is_some() => {
                t.log += &format!("copied selection: {:?}\n", self.last_copied.as_deref().unwrap_or(""));
                self.side_tab = SideTab::Pages;
                // Highlight a selection that spans the title and three lines, plus one on page 2.
                let yellow = [255, 216, 77];
                d.edit(&self.req, Edit::Markup { kind: Markup::Highlight, from: (0, 0), to: (0, 260), color: yellow });
                d.edit(&self.req, Edit::Markup { kind: Markup::Highlight, from: (1, 30), to: (1, 120), color: yellow });
                d.edit(&self.req, Edit::RemoveAnnot { page: 1, at: [200.0, 90.0] });
                d.search_open = false;
                d.hits.clear();
                d.fit = Fit::Page;
                d.go_to(0);
                t.zoom_started = Some(Instant::now());
                t.phase = 60;
            }
            60 if d.dirty
                && d.complete
                && d.texts.get(&0).is_some_and(|x| !x.marks.is_empty())
                && d.texts.contains_key(&1) =>
            {
                let ms = t.zoom_started.unwrap().elapsed().as_secs_f64() * 1000.0;
                t.log += &format!(
                    "highlight two pages, remove one, redraw: {ms:.0} ms; page 1 has {} highlight(s), page 2 has {}\n",
                    d.texts[&0].marks.len(),
                    d.texts[&1].marks.len()
                );
                shot("highlight.bmp", t);
                t.phase = 61;
            }
            61 if t.shots.load(Ordering::Relaxed) >= 5 => {
                self.settings_open = true;
                t.frames = 0;
                t.phase = 62;
            }
            62 => {
                t.frames += 1;
                if t.frames == 4 {
                    shot("settings.bmp", t);
                    t.phase = 63;
                }
            }
            63 if t.shots.load(Ordering::Relaxed) >= 6 => {
                self.settings_open = false;
                // Move page 1 to third place and read it back from there.
                self.last_copied = None;
                d.edit(&self.req, Edit::Move { pages: vec![0], before: 3 });
                let _ = self.req.send(Req::Copy { id: d.id, from: (2, 0), to: (2, 23) });
                t.phase = 70;
            }
            70 if self.last_copied.is_some() && d.can_undo => {
                t.log += &format!(
                    "move page 1 before page 4: the third page now reads {:?}\n",
                    self.last_copied.take().unwrap_or_default()
                );
                d.change(&self.req, Req::Undo { id: d.id });
                let _ = self.req.send(Req::Copy { id: d.id, from: (0, 0), to: (0, 23) });
                t.phase = 71;
            }
            71 if self.last_copied.is_some() && d.can_redo => {
                t.log += &format!("undo the move: the first page reads {:?}\n", self.last_copied.take().unwrap_or_default());
                let id = d.id;
                let zigzag: Vec<[f32; 2]> = (0..22).map(|k| [60.0 + k as f32 * 11.0, if k % 2 == 0 { 668.0 } else { 684.0 }]).collect();
                for edit in [
                    Edit::Markup { kind: Markup::Underline, from: (0, 340), to: (0, 420), color: [124, 58, 237] },
                    Edit::Markup { kind: Markup::Strikeout, from: (0, 520), to: (0, 590), color: [229, 72, 77] },
                    Edit::Note { page: 0, at: [470.0, 60.0], text: "Check this figure against the source.".into() },
                    Edit::Ink { page: 0, points: zigzag, color: [124, 58, 237], width: 2.0 },
                ] {
                    d.edit(&self.req, edit);
                }
                let extract = t.dir.join("extract.pdf");
                job(Req::Extract { id, pages: vec![0, 1, 2], path: extract.clone() });
                let paper = crate::print::Job::File {
                    printer: "Microsoft Print to PDF".into(),
                    output: t.dir.join("printed.pdf"),
                    pages: 2,
                };
                job(Req::Print { id, job: paper });
                d.edit(&self.req, Edit::Insert { path: extract, at: 1 });
                d.fit = Fit::Page;
                d.go_to(0);
                t.phase = 72;
            }
            72 if d.n() == 303 && d.complete && d.texts.get(&0).is_some_and(|x| !x.notes.is_empty()) => {
                let x = &d.texts[&0];
                t.log += &format!(
                    "page 1 annotations: {} areas, {} note(s); links on page 1: {}; outline entries: {}; pages after inserting 3: {}\n",
                    x.marks.len(),
                    x.notes.len(),
                    x.links.len(),
                    d.outline.len(),
                    d.n()
                );
                shot("annotations.bmp", t);
                t.phase = 73;
            }
            73 if t.shots.load(Ordering::Relaxed) >= 7 => {
                self.side_tab = SideTab::Outline;
                d.two_page = true;
                d.relayout();
                d.fit = Fit::Width;
                d.go_to(0);
                t.frames = 0;
                t.phase = 74;
            }
            74 => {
                t.frames += 1;
                if t.frames > 6 && d.complete && d.fit_zoom(Fit::Width) == d.zoom {
                    shot("two-page.bmp", t);
                    t.phase = 75;
                }
            }
            75 if t.shots.load(Ordering::Relaxed) >= 8 => {
                self.side_tab = SideTab::Pages;
                d.two_page = false;
                d.relayout();
                d.fit = Fit::Page;
                d.change(&self.req, Req::Undo { id: d.id });
                t.phase = 76;
            }
            76 if d.n() == 300 => {
                t.log += &format!("undo the insert: back to {} pages\n", d.n());
                // Edit round trip: rotate page 1, delete page 2, save a copy.
                d.edit(&self.req, Edit::Rotate { pages: vec![0], clockwise: true });
                d.edit(&self.req, Edit::Delete { pages: vec![1] });
                job(Req::Save { id: d.id, path: t.dir.join("edited.pdf"), over: false });
                d.go_to(0);
                t.zoom_started = Some(Instant::now());
                t.phase = 7;
            }
            7 if d.title == "edited.pdf" && d.complete && d.fit_zoom(Fit::Page) == d.zoom => {
                let ms = t.zoom_started.unwrap().elapsed().as_secs_f64() * 1000.0;
                t.log += &format!(
                    "rotate + delete + save + redraw: {ms:.0} ms, now {} pages\n",
                    d.n()
                );
                shot("edited.bmp", t);
                t.phase = 8;
            }
            8 if t.shots.load(Ordering::Relaxed) >= 9 => {
                t.zoom_started = Some(Instant::now());
                t.frames = 0;
                t.phase = 81;
                todo = 1;
            }
            81 => {
                t.frames += 1;
                if t.frames > 4 && d.complete && !d.thumbs.is_empty() {
                    let ms = t.zoom_started.unwrap().elapsed().as_secs_f64() * 1000.0;
                    t.log += &format!("night reading: pages redrawn in {ms:.0} ms\n");
                    shot("night.bmp", t);
                    t.phase = 82;
                }
            }
            82 if t.shots.load(Ordering::Relaxed) >= 10 => {
                todo = 2;
                t.frames = 0;
                t.phase = 83;
            }
            83 => {
                t.frames += 1;
                if t.frames > 8 && d.complete && d.fit_zoom(Fit::Page) == d.zoom {
                    shot("present.bmp", t);
                    t.phase = 84;
                }
            }
            84 if t.shots.load(Ordering::Relaxed) >= 11 => {
                todo = 3;
                t.phase = 85;
            }
            85 => {
                if std::env::var_os("SHORUI_SELFTEST_UPDATE").is_some() {
                    // Exercise the update check against the real GitHub repo.
                    let describe = |u: Update| match u {
                        Update::UpToDate => "up to date".to_string(),
                        Update::Available(version) => format!("{version} available"),
                        Update::Failed(e) => format!("failed: {e}"),
                        _ => "unexpected state".to_string(),
                    };
                    t.log += &format!(
                        "update check as {}: {}
update check as 0.0.1: {}
",
                        settings::VERSION,
                        describe(updates::latest_release(settings::VERSION, false)),
                        describe(updates::latest_release("0.0.1", false))
                    );
                }
                let _ = std::fs::write(t.dir.join("log.txt"), &t.log);
                std::process::exit(0);
            }
            _ => {}
        }
        match todo {
            1 => self.set_night(true),
            2 => {
                self.set_night(false);
                self.set_present(ctx, true);
            }
            3 => self.set_present(ctx, false),
            _ => {}
        }
    }
}

fn write_bmp(path: &Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = img.size;
    let row = (w * 3 + 3) / 4 * 4;
    let mut out = Vec::with_capacity(54 + row * h);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + row * h) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        for x in 0..w {
            let c = img.pixels[y * w + x];
            out.extend_from_slice(&[c.b(), c.g(), c.r()]);
        }
        out.resize(out.len() + row - w * 3, 0);
    }
    std::fs::write(path, out)
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.selftest.is_some() {
            return;
        }
        single::close();
        self.converter.stop();
        self.settings = self.leaving();
        self.settings.save();
        // The last seconds of a PDF on the shelf aren't in its copy yet.
        if let Some(b) = &self.books {
            b.keep();
        }
        if let Some(setup) = self.setup.take() {
            if let Err(e) = shorui_problems::quietly(|| std::process::Command::new(&setup.path).spawn()) {
                shorui_problems::note(shorui_problems::Problem::UpdateStart, &e);
            }
        } else {
            single::pass_on(&self.inbox, |files| {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = shorui_problems::quietly(|| std::process::Command::new(exe).args(files).spawn());
                }
            });
        }
        // Last, or what fails above would be missing in the list. It takes a moment at most, and the setup
        // waits for a click before it needs Shorui's files.
        shorui_problems::finish();
    }

    /// Before each `ui`, and in its place while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain(ctx, ctx.input(|i| i.time));
        self.aloud_poll(ctx);
        if self.selftest.is_none() {
            let gone = self.taskbar.refresh(&self.settings);
            if !gone.is_empty() {
                self.settings.forget(|r| gone.contains(&r.path));
                self.settings.save();
            }
        }
        if std::mem::take(&mut self.close_menus) {
            egui::Popup::close_all(ctx);
        }
        self.closing(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let started = Instant::now();
        let ctx = ui.ctx().clone();
        if self.selftest.is_none() {
            match self.hwnd {
                // First frame, before the window is shown: put it back where it was.
                None => {
                    self.hwnd = crate::window::hwnd(frame);
                    self.copied.window.store(self.hwnd.unwrap_or(0), Ordering::Relaxed);
                    if let (Some(h), Some(p)) = (self.hwnd, self.settings.window) {
                        crate::window::restore(h, p);
                    }
                    if let (Some(h), true) = (self.hwnd, self.settings.first) {
                        single::set_window(h);
                    }
                    if let Some(h) = self.hwnd {
                        shorui_problems::at_sign_out(h);
                        shutdown::listen(h, ctx.clone());
                    }
                }
                // Keep track of where it is, so it can be saved when Shorui closes. Presentation
                // mode's full screen isn't a place to come back to.
                Some(h) if self.present.is_none() && !self.full => {
                    if let Some(p) = crate::window::read(h) {
                        self.settings.window = Some(p);
                    }
                }
                Some(_) => {}
            }
        }
        self.frame += 1;
        let now = ctx.input(|i| i.time);
        if self.first_frame.is_none() {
            let t = self.t0.elapsed();
            self.first_frame = Some(t);
            if let Some(st) = &mut self.selftest {
                st.log += &format!("first frame at {:.1} ms after launch\n", t.as_secs_f64() * 1000.0);
            }
        }
        self.copied(now);
        if let Some(text) = self.clipboard.take() {
            self.copy(&ctx, text);
        }

        let mut actions = Vec::new();
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        // The converter takes what is dropped while it is open.
        if !dropped.is_empty() && !self.converter.open {
            actions.push(Action::OpenFiles(dropped));
        }
        self.book_wishes(&ctx, &mut actions);
        // Files opened from Explorer while this window was already up.
        while let Ok(p) = self.inbox.try_recv() {
            actions.push(if p.as_os_str() == single::SETTINGS { Action::Settings } else { Action::Open(p) });
        }
        self.shortcuts(&ctx, &mut actions);


        let bar = |fill: Color32| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(SPACE_2 as i8, 0));
        if self.present.is_none() && !self.full {
            egui::Panel::top("tabs").exact_size(40.0).frame(bar(BG_100)).show_separator_line(false).show(ui, |ui| {
                self.tab_bar(ui, &mut actions);
            });
        }
        if !self.docs.is_empty() && self.present.is_none() && !self.books_open {
            egui::Panel::top("toolbar")
                .exact_size(44.0)
                .frame(bar(BG_200))
                .show_separator_line(false)
                .show(ui, |ui| self.toolbar(ui, &mut actions));
            if self.sidebar {
                egui::Panel::left("sidebar")
                    .exact_size(SIDE_W)
                    .resizable(false)
                    .frame(egui::Frame::new().fill(BG_200))
                    .show_separator_line(false)
                    .show(ui, |ui| self.sidebar(ui, &mut actions));
            }
            if self.docs.get(self.active).is_some_and(|d| d.redact.is_some()) {
                egui::Panel::top("redact").frame(bar(BG_200)).show_separator_line(false).show(ui, |ui| self.redact_bar(ui, &mut actions));
            }
            if self.docs.get(self.active).is_some_and(|d| d.crop.is_some()) {
                egui::Panel::top("crop").frame(bar(BG_200)).show_separator_line(false).show(ui, |ui| self.crop_bar(ui, &mut actions));
            } else if let Some(d) = self.docs.get(self.active).filter(|d| self.pen && d.redact.is_none() && !d.loading && d.n() > 0) {
                egui::Panel::top("drawing").frame(bar(BG_200)).show_separator_line(false).show(ui, |ui| {
                    actions.extend(draw::bar(ui, &d.drawing, self.tool, self.settings.drawing, self.settings.highlight).into_iter().map(Action::Draw));
                });
            }
            if self.aloud_bar_open() {
                egui::Panel::bottom("aloud").exact_size(44.0).frame(bar(BG_200)).show_separator_line(false).show(ui, |ui| self.aloud_bar(ui, &mut actions));
            }
        }
        if let Some((id, step)) = self.scan_copy.filter(|_| self.present.is_none() && !self.full) {
            let d = self.docs.iter().find(|d| d.id == id);
            let (name, pages) = d.map_or(("", 0), |d| (d.title.as_str(), d.n()));
            egui::Panel::bottom("scan copy").frame(bar(BG_200)).show_separator_line(false).show(ui, |ui| {
                if scan_copy::bar(ui, name, step, pages) {
                    actions.push(Action::StopSearchable);
                }
            });
        }
        if self.books_open {
            egui::CentralPanel::no_frame().show(ui, |ui| self.books_area(ui, frame));
        } else {
            self.set_full(&ctx, false);
            if let Some(b) = &mut self.books {
                b.hide();
            }
            egui::CentralPanel::no_frame().show(ui, |ui| self.viewer(ui, &mut actions));
        }

        self.flush_thumbs();
        self.poll_update(&ctx, now);
        self.poll_download(now);
        self.lookup_poll(now);
        self.signs.set(self.docs.iter().filter(|d| d.unsaved() || d.only_marked()).map(|d| d.path.as_path()));
        if let Some(text) = self.converter.poll(&ctx) {
            self.say(text, false, now);
        }
        self.converter.ui(&ctx);
        self.lookup_card(&ctx, &mut actions);
        self.settings_window(&ctx);
        self.modals(&ctx);
        self.update_popup(&ctx);
        self.ended_badly_notice(&ctx, now);
        self.toast(&ctx);
        self.tell_page(&ctx, now);
        self.apply(&ctx, actions);
        if let Some((id, ..)) = self.present {
            // The document being presented went away, or another one came in front.
            if self.docs.get(self.active).is_none_or(|d| d.id != id || d.loading || d.n() == 0) {
                self.set_present(&ctx, false);
            }
        }

        let title = match self.docs.get(self.active) {
            _ if self.books_open && self.book_title.is_empty() => format!("{} - Shorui", tr("Books")),
            _ if self.books_open => format!("{} - Shorui", self.book_title),
            Some(d) if d.unsaved() => format!("{} - Shorui", fill("{title} (edited)", &[("title", &d.title)])),
            Some(d) => format!("{} - Shorui", d.title),
            None => "Shorui".to_string(),
        };
        if title != self.shown_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.shown_title = title;
        }
        // What was typed or drawn just now counts too.
        self.tell_windows();
        if self.selftest.is_none() {
            shutdown::keep(self.leaving());
        }
        self.run_selftest(&ctx, started.elapsed());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use egui::{Event, ViewportCommand as Cmd, ViewportEvent};
    use std::sync::MutexGuard;

    mod draw;
    mod aloud;
    mod lookup;
    mod outline;
    mod voice;

    /// Shorui without a window or an engine: the test is both.
    struct Bench {
        app: App,
        ctx: egui::Context,
        /// What the worker was asked.
        asked: Receiver<Req>,
        answer: Sender<Resp>,
        frame: eframe::Frame,
        minimized: bool,
        time: f64,
        _turn: MutexGuard<'static, ()>,
    }

    impl Bench {
        /// With these PDFs of three pages open.
        fn new(files: &[&str]) -> Self {
            // What Windows is told is there once.
            static TURN: Mutex<()> = Mutex::new(());
            let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            let dir = testing::folder();
            let ctx = egui::Context::default();
            let (req, asked) = crossbeam_channel::unbounded();
            let (answer, resp) = crossbeam_channel::unbounded();
            let files: Vec<_> = files.iter().map(|f| dir.join(f)).collect();
            let count = files.len() as u64;
            let launch = Launch { files, books: Vec::new(), restored: false, first: true, show_settings: false, inbox: std::sync::mpsc::channel().1, ended_badly: false };
            let app = App::new(&eframe::CreationContext::_new_kittest(ctx.clone()), launch, Instant::now(), Default::default(), req, resp);
            let mut b = Self { app, ctx, asked, answer, frame: eframe::Frame::_new_kittest(), minimized: false, time: 0.0, _turn: turn };
            shutdown::asked();
            shutdown::set_unsaved(false);
            (1..=count).for_each(|id| b.say(Resp::Opened { id, sizes: vec![[400.0, 600.0]; 3], outline: Vec::new() }));
            b.step(Vec::new());
            b
        }

        fn say(&self, r: Resp) {
            self.answer.send(r).unwrap();
        }

        /// One picture of the window, or only its thinking while it is minimized.
        fn pass(&mut self, events: Vec<Event>, close: bool) -> Vec<Cmd> {
            self.time += 0.1;
            let mut info = egui::ViewportInfo { minimized: Some(self.minimized), focused: Some(true), ..Default::default() };
            if close {
                info.events.push(ViewportEvent::Close);
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                viewports: [(egui::ViewportId::ROOT, info)].into_iter().collect(),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let Self { app, frame, .. } = self;
            if self.minimized {
                let mut out = self.ctx.run_logic(&input, |ctx| eframe::App::logic(app, ctx, frame));
                return out.viewport_commands.remove(&egui::ViewportId::ROOT).unwrap_or_default();
            }
            let mut out = self.ctx.run_ui(input, |ui| {
                eframe::App::logic(app, &ui.ctx().clone(), frame);
                eframe::App::ui(app, ui, frame);
            });
            let commands = out.viewport_output.remove(&egui::ViewportId::ROOT).map(|v| v.commands).unwrap_or_default();
            out.drop_without_applying_deltas();
            commands
        }

        fn step(&mut self, events: Vec<Event>) -> Vec<Cmd> {
            self.pass(events, false)
        }

        /// The cross of the window. True if it closes.
        fn cross(&mut self) -> bool {
            !self.pass(Vec::new(), true).contains(&Cmd::CancelClose)
        }

        fn act(&mut self, a: Action) {
            let ctx = self.ctx.clone();
            self.app.apply(&ctx, vec![a]);
        }

        fn edited(&self, id: DocId) {
            self.say(Resp::Edited { id, epoch: 1, sizes: Vec::new(), outline: Vec::new(), pages: Some(vec![0]), moved: false, note: "", can_undo: true, can_redo: false });
            self.say(Resp::EditDone { id });
        }

        /// The requests since the last time, but not the ones for pictures.
        fn asks(&self) -> Vec<Req> {
            self.asked.try_iter().filter(|r| !matches!(r, Req::Tile { .. } | Req::Thumb { .. } | Req::Text { .. } | Req::Cover { .. } | Req::Marks { .. } | Req::Fields { .. })).collect()
        }

        /// The names of the buttons that are shown, and their middles.
        fn buttons(&mut self) -> Vec<(String, egui::Pos2)> {
            use egui::accesskit::Role;
            self.ctx.enable_accesskit();
            let mut found = Vec::new();
            for _ in 0..3 {
                self.time += 0.1;
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))), time: Some(self.time), ..Default::default() };
                let Self { app, frame, .. } = self;
                let mut out = self.ctx.run_ui(input, |ui| {
                    eframe::App::logic(app, &ui.ctx().clone(), frame);
                    eframe::App::ui(app, ui, frame);
                });
                let nodes = out.platform_output.accesskit_update.take().map(|u| u.nodes).unwrap_or_default();
                let middle = |at: egui::accesskit::Rect| pos2((at.x0 + at.x1) as f32 / 2.0, (at.y0 + at.y1) as f32 / 2.0);
                let all = nodes.iter().filter(|(_, n)| matches!(n.role(), Role::Button | Role::CheckBox | Role::MenuItem | Role::MenuItemCheckBox)).filter_map(|(_, n)| Some((n.label()?.to_string(), middle(n.bounds()?))));
                let all: Vec<_> = all.collect();
                found = if all.is_empty() { found } else { all };
                out.drop_without_applying_deltas();
            }
            found
        }

        fn has(&mut self, name: &str) -> bool {
            self.buttons().iter().any(|b| b.0 == name)
        }

        /// A click on the button with this name in the question in front.
        fn click(&mut self, name: &str) -> Vec<Cmd> {
            let all = self.buttons();
            let Some((_, pos)) = all.iter().rfind(|b| b.0 == name) else { panic!("no button {name:?} in {all:?}") };
            // Not the second click of a double click.
            self.time += 1.0;
            self.press(*pos)
        }

        /// A double click on the button with this name.
        fn double_click(&mut self, name: &str) {
            let all = self.buttons();
            let pos = all.iter().rfind(|b| b.0 == name).unwrap().1;
            self.time += 1.0;
            let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            self.step(vec![Event::PointerMoved(pos)]);
            for _ in 0..2 {
                self.step(vec![button(true)]);
                self.step(vec![button(false)]);
            }
            self.step(Vec::new());
        }

        fn key(&mut self, key: Key) {
            let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
            self.step(vec![event(true), event(false)]);
            self.step(Vec::new());
        }

        /// Pulls with the mouse from one place to another.
        fn pull(&mut self, from: egui::Pos2, to: egui::Pos2) {
            let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            self.step(vec![Event::PointerMoved(from)]);
            self.step(vec![button(from, true)]);
            self.step(vec![Event::PointerMoved(from + (to - from) / 2.0)]);
            self.step(vec![Event::PointerMoved(to)]);
            self.step(vec![button(to, false)]);
            self.step(Vec::new());
        }

        fn frame(&self) -> Option<(u32, [f32; 4])> {
            self.app.docs[0].crop.as_ref().and_then(|c| c.frame)
        }

        /// Opens the menu of what is there.
        fn right_click(&mut self, pos: egui::Pos2) {
            let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
            self.step(vec![Event::PointerMoved(pos)]);
            self.step(vec![button(true)]);
            self.step(vec![button(false)]);
            self.step(Vec::new());
        }

        fn press(&mut self, pos: egui::Pos2) -> Vec<Cmd> {
            let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            let mut all = self.step(vec![Event::PointerMoved(pos)]);
            all.extend(self.step(vec![button(true)]));
            all.extend(self.step(vec![button(false)]));
            all.extend(self.step(Vec::new()));
            all
        }
    }

    /// The texts that are drawn past the edge of what they stand in, in a window of this size.
    fn cut_off(b: &mut Bench, size: Vec2) -> Vec<String> {
        fn look(shape: &egui::Shape, clip: Rect, bad: &mut Vec<String>, texts: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(all) => all.iter().for_each(|s| look(s, clip, bad, texts)),
                egui::Shape::Text(t) => {
                    texts.push(t.galley.text().into());
                    let at = t.visual_bounding_rect();
                    let seen = at.is_positive() && at.max.y > clip.min.y && at.min.y < clip.max.y;
                    if seen && (at.min.x < clip.min.x - 1.0 || at.max.x > clip.max.x + 1.0) {
                        bad.push(format!("{:?} at {at:?} in {clip:?}", t.galley.text()));
                    }
                }
                _ => {}
            }
        }
        let (mut bad, mut texts) = (Vec::new(), Vec::new());
        for _ in 0..4 {
            b.time += 0.5;
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(b.time), ..Default::default() };
            let Bench { app, frame, .. } = b;
            let mut out = b.ctx.run_ui(input, |ui| {
                eframe::App::logic(app, &ui.ctx().clone(), frame);
                eframe::App::ui(app, ui, frame);
            });
            bad.clear();
            out.shapes.iter().for_each(|s| look(&s.shape, s.clip_rect.intersect(screen), &mut bad, &mut texts));
            out.textures_delta.clear();
        }
        assert!(texts.len() > 12, "{size}: {texts:?}");
        bad
    }

    /// Longer languages have room: in English nothing is cut off, and in a made-up longer one neither.
    #[test]
    fn longer_languages_fit() {
        for l in words::Lang::ALL.into_iter().chain([words::Lang::Long]) {
            words::set(l);
            for size in [vec2(1200.0, 800.0), vec2(820.0, 620.0)] {
                let mut bad = Vec::new();
                let mut b = Bench::new(&[]);
                // Another time for each: what is saved meanwhile by other tests takes away one that it knows.
                b.app.settings.recent = vec![settings::Recent { path: std::env::current_exe().unwrap(), page: 1, zoom: 1.0, pages: 12, opened: settings::now() - 400_000 - l as u64 * 10_000 - size.x as u64, pinned: false }];
                b.app.seen.known.lock().unwrap().insert(b.app.settings.recent[0].path.clone(), (true, false));
                bad.extend(cut_off(&mut b, size));
                b.app.settings_open = true;
                bad.extend(cut_off(&mut b, size));
                drop(b);
                let mut b = Bench::new(&["a.pdf"]);
                b.app.settings.editing = true;
                b.app.sidebar = true;
                bad.extend(cut_off(&mut b, size));
                b.app.docs[0].outline = vec![OutlineItem { title: "One".into(), page: Some(0), depth: 0 }];
                (b.app.docs[0].search_open, b.app.docs[0].query) = (true, "one".into());
                bad.extend(cut_off(&mut b, size));
                b.act(Action::Crop(None));
                bad.extend(cut_off(&mut b, size));
                b.act(Action::Redact);
                bad.extend(cut_off(&mut b, size));
                b.app.docs[0].password = Some("one".into());
                b.app.docs[0].forms.signed = true;
                for ask in [Confirm::Quit, Confirm::Wait, Confirm::Signed(1), Confirm::CloseTab(1), Confirm::SignedForm(1), Confirm::Redact(1)] {
                    b.app.confirm = Some(ask);
                    bad.extend(cut_off(&mut b, size));
                }
                b.app.confirm = None;
                (b.app.update, b.app.update_popup) = (Update::Available("9.9.9".into()), true);
                bad.extend(cut_off(&mut b, size));
                assert!(bad.is_empty(), "{l:?} {size}: {bad:#?}");
            }
        }
    }

    #[test]
    fn a_change_under_way_counts_as_unsaved() {
        for a in [Action::Highlight([1, 2, 3]), Action::Unhighlight(0, Vec2::ZERO), Action::Rotate(true, None), Action::Delete(Some(0)), Action::MovePages(vec![0], 3), Action::Undo, Action::Redo] {
            let mut b = Bench::new(&["a.pdf"]);
            b.app.settings.editing = true;
            b.app.docs[0].sel = Some(((0, 0), (0, 3)));
            assert!(b.app.unsaved() == 0);
            b.act(a);
            // The worker is busy with a long print and says nothing.
            assert!(b.app.docs[0].unsaved() && !b.app.docs[0].dirty);
            b.act(Action::Save);
            assert!(matches!(b.asks()[..], [Req::Edit { .. } | Req::Undo { .. } | Req::Redo { .. }, Req::Save { .. }]));
            b.app.jobs.store(0, Ordering::Relaxed);
            b.act(Action::Close(0));
            assert_eq!((b.app.confirm, b.app.docs.len()), (Some(Confirm::CloseTab(1)), 1));
            b.app.confirm = None;
            assert!(!b.cross());
            assert_eq!(b.app.confirm, Some(Confirm::Quit));
        }
        // The answer: nothing was changed. Then nothing is asked.
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::Undo);
        b.say(Resp::EditDone { id: 1 });
        assert!(b.cross());
        // Or something was.
        b.act(Action::Undo);
        b.edited(1);
        assert!(!b.cross());
        assert!(b.app.docs[0].dirty && b.app.docs[0].waiting == 0);
    }

    #[test]
    fn a_pen_stroke_under_way_counts_as_unsaved() {
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::TogglePen);
        let at = |x: f32, y: f32| Event::PointerMoved(pos2(x, y));
        let button = |x: f32, y: f32, pressed| Event::PointerButton { pos: pos2(x, y), button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        b.step(vec![at(700.0, 300.0)]);
        b.step(vec![button(700.0, 300.0, true)]);
        b.step(vec![at(720.0, 330.0)]);
        b.step(vec![at(740.0, 360.0)]);
        b.step(vec![button(740.0, 360.0, false)]);
        assert!(matches!(b.asks()[..], [Req::Edit { edit: Edit::Ink { .. }, .. }]));
        assert!(!b.cross());
    }

    #[test]
    fn a_change_after_the_save_isn_t_lost() {
        // Close, "Save", and one more change before the save is done.
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::Undo);
        b.act(Action::Close(0));
        b.click("Save");
        b.edited(1);
        b.act(Action::Undo);
        b.say(Resp::Saved { id: 1, path: b.app.docs[0].path.clone() });
        b.say(Resp::JobDone);
        b.step(Vec::new());
        assert_eq!((b.app.docs.len(), b.app.confirm), (1, Some(Confirm::CloseTab(1))));
        // The same for all of Shorui.
        b.app.confirm = None;
        assert!(!b.cross());
        b.click("Save");
        b.act(Action::Undo);
        b.say(Resp::Saved { id: 1, path: b.app.docs[0].path.clone() });
        b.say(Resp::JobDone);
        assert!(!b.step(Vec::new()).contains(&Cmd::Close));
        assert_eq!(b.app.confirm, Some(Confirm::Quit));
    }

    #[test]
    fn closing_waits_for_what_is_under_way() {
        let mut b = Bench::new(&["a.pdf"]);
        let to = testing::folder().join("made-up.pdf");
        b.app.job(Req::Extract { id: 1, pages: vec![0], path: to });
        assert!(!b.cross());
        assert_eq!(b.app.confirm, Some(Confirm::Wait));
        // It is done: Shorui closes by itself.
        b.say(Resp::Notice { text: "Extracted 1 page.".into(), error: false });
        b.say(Resp::JobDone);
        assert!(b.step(Vec::new()).contains(&Cmd::Close));
        assert!(b.cross());

        // It failed: Shorui stays and says so.
        drop(b);
        let mut b = Bench::new(&["a.pdf"]);
        b.app.job(Req::Extract { id: 1, pages: vec![0], path: "Z:\\made-up.pdf".into() });
        assert!(!b.cross());
        b.say(Resp::Notice { text: "Can't extract.".into(), error: true });
        b.say(Resp::JobDone);
        assert!(!b.step(Vec::new()).contains(&Cmd::Close));
        assert!(b.app.confirm.is_none() && b.app.toast.as_ref().is_some_and(|t| t.error));

        // Not waited for, and kept open.
        b.app.job(Req::Extract { id: 1, pages: vec![0], path: "Z:\\made-up.pdf".into() });
        assert!(!b.cross());
        assert!(!b.click("Keep open").contains(&Cmd::Close));
        assert!(!b.cross());
        assert!(b.click("Close anyway").contains(&Cmd::Close));
        assert!(b.cross());
    }

    /// The searchable copy says how far it is, can be stopped, and closing waits for it.
    #[test]
    fn a_searchable_copy_can_be_stopped() {
        let mut b = Bench::new(&["a.pdf"]);
        assert!(!b.has("Stop"));
        b.app.job(Req::Searchable { id: 1, path: testing::folder().join("made-up.pdf") });
        b.say(Resp::Searchable { step: Some((1, scans::Step::Reading(1))) });
        assert!(b.has("Stop"));
        // No second one meanwhile, and no question about where it goes.
        b.act(Action::Searchable);
        assert!(b.app.toast.as_ref().is_some_and(|t| t.text == scan_copy::ONE));
        assert!(!b.cross());
        assert_eq!(b.app.confirm, Some(Confirm::Wait));
        b.click("Keep open");
        b.asks();
        b.click("Stop");
        assert!(matches!(b.asks()[..], [Req::StopSearchable { id: 1 }]));
        b.say(Resp::Searchable { step: None });
        b.say(Resp::JobDone);
        assert!(!b.has("Stop") && b.cross());
    }

    /// One question follows the other in the same place: the second click of a double click isn't its answer.
    #[test]
    fn a_double_click_answers_one_question() {
        let mut b = Bench::new(&["a.pdf", "b.pdf", "c.pdf"]);
        for i in [1, 2] {
            b.act(Action::Activate(i));
            b.act(Action::Undo);
        }
        b.act(Action::CloseOthers(0, false));
        b.step(Vec::new());
        assert_eq!(b.app.confirm, Some(Confirm::CloseTab(2)));
        b.double_click("Discard");
        assert_eq!(b.app.docs.iter().map(|d| d.id).collect::<Vec<_>>(), [1, 3]);
        assert!(b.app.docs[1].unsaved());
        assert_eq!(b.app.confirm, Some(Confirm::CloseTab(3)));
        // A click of its own answers it.
        b.click("Discard");
        assert_eq!((b.app.docs.len(), b.app.confirm), (1, None));

        // Two signed PDFs: only the first is saved over.
        drop(b);
        let mut b = Bench::new(&["a.pdf", "b.pdf"]);
        b.say(Resp::Signed { id: 1 });
        b.say(Resp::Signed { id: 2 });
        b.step(Vec::new());
        b.asks();
        b.double_click("Save over it");
        assert!(matches!(b.asks()[..], [Req::Save { id: 1, over: true, .. }]));
        assert_eq!(b.app.confirm, Some(Confirm::Signed(2)));

        // Two locked ones: the second still asks for its password.
        drop(b);
        let mut b = Bench::new(&["a.pdf", "b.pdf"]);
        b.app.locked.extend([(1, false), (2, false)]);
        b.step(Vec::new());
        b.double_click("Cancel");
        assert_eq!(b.app.password_prompt.as_ref().map(|p| p.0), Some(2));
        assert_eq!(b.app.docs.len(), 1);

        // Closing the window: "Discard" doesn't also stop a print.
        drop(b);
        let mut b = Bench::new(&["a.pdf"]);
        b.app.jobs.fetch_add(1, Ordering::Relaxed);
        assert!(!b.cross());
        let at = b.buttons().iter().rfind(|b| b.0 == "Close anyway").unwrap().1;
        b.click("Keep open");
        b.act(Action::Undo);
        assert!(!b.cross());
        b.click("Discard");
        assert!(!b.cross());
        assert!(!b.press(at).contains(&Cmd::Close));
        assert_eq!(b.app.confirm, Some(Confirm::Wait));
        assert!(b.click("Close anyway").contains(&Cmd::Close));
    }

    /// "Discard" is about the changes, not about a print.
    #[test]
    fn discarding_still_waits_for_a_print() {
        let mut b = Bench::new(&["a.pdf"]);
        b.app.jobs.fetch_add(1, Ordering::Relaxed);
        b.act(Action::Undo);
        assert!(!b.cross());
        assert!(b.click("Discard").contains(&Cmd::Close));
        assert!(!b.cross());
        assert_eq!(b.app.confirm, Some(Confirm::Wait));
        b.say(Resp::JobDone);
        assert!(b.step(Vec::new()).contains(&Cmd::Close));
        assert!(b.cross());
    }

    /// Saving over a signed PDF asks first, and what waited for the save waits on.
    #[test]
    fn a_signed_pdf_asks_before_it_is_saved_over() {
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::Undo);
        b.edited(1);
        assert!(!b.cross());
        b.click("Save");
        assert!(matches!(b.asks()[..], [Req::Undo { .. }, Req::Save { over: false, .. }]));
        b.say(Resp::Signed { id: 1 });
        b.say(Resp::JobDone);
        assert!(!b.step(Vec::new()).contains(&Cmd::Close));
        assert_eq!(b.app.confirm, Some(Confirm::Signed(1)));
        b.click("Save over it");
        assert!(matches!(b.asks()[..], [Req::Save { over: true, .. }]));
        b.say(Resp::Saved { id: 1, path: b.app.docs[0].path.clone() });
        b.say(Resp::JobDone);
        assert!(b.step(Vec::new()).contains(&Cmd::Close));
        drop(b);
        // Called off: Shorui stays open with the change.
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::Undo);
        b.edited(1);
        b.cross();
        b.click("Save");
        b.say(Resp::Signed { id: 1 });
        b.say(Resp::JobDone);
        b.step(Vec::new());
        assert!(!b.click("Cancel").contains(&Cmd::Close));
        assert!(b.app.confirm.is_none() && b.app.docs[0].dirty && !b.app.quit_after_save);
    }

    /// Closed from the taskbar, a minimized window isn't drawn, only asked.
    #[test]
    fn a_minimized_window_asks_too() {
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::Undo);
        b.minimized = true;
        let said = b.pass(Vec::new(), true);
        assert!(said.contains(&Cmd::CancelClose) && said.contains(&Cmd::Minimized(false)));
        assert_eq!(b.app.confirm, Some(Confirm::Quit));
        b.app.confirm = None;
        b.say(Resp::EditDone { id: 1 });
        assert!(b.cross());
    }

    #[test]
    fn a_typed_note_stays() {
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::NoteAt(0, vec2(50.0, 50.0)));
        b.step(Vec::new());
        b.step(vec![Event::Text("a long note".into())]);
        assert_eq!(b.app.note_prompt.as_ref().unwrap().3, "a long note");
        b.press(pos2(20.0, 700.0));
        let esc = |pressed| Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        b.step(vec![esc(true), esc(false)]);
        b.step(Vec::new());
        assert_eq!(b.app.note_prompt.as_ref().unwrap().3, "a long note");
        // Closing asks, and "Save" keeps the note.
        assert!(!b.cross());
        b.asks();
        b.click("Save");
        let asks = b.asks();
        assert!(matches!(&asks[..], [Req::Edit { edit: Edit::Note { text, .. }, .. }, Req::Save { .. }] if text == "a long note"));
        // With nothing typed, a click beside the box closes it.
        drop(b);
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::NoteAt(0, vec2(50.0, 50.0)));
        b.step(Vec::new());
        b.press(pos2(20.0, 700.0));
        assert!(b.app.note_prompt.is_none());
    }

    #[test]
    fn a_shutdown_asks_about_unsaved_changes() {
        let mut b = Bench::new(&["a.pdf"]);
        assert!(!shutdown::holds());
        b.act(Action::Undo);
        b.step(Vec::new());
        assert!(shutdown::holds());
        shutdown::pretend();
        assert!(b.step(Vec::new()).contains(&Cmd::Focus));
        assert_eq!(b.app.confirm, Some(Confirm::Quit));
        assert!(shutdown::reason());
        // "Cancel" answers it: Windows needs no reason any more.
        b.click("Cancel");
        assert!(b.app.confirm.is_none() && !shutdown::reason());
        // Saved: Shorui closes, and nothing holds Windows up.
        shutdown::pretend();
        b.step(Vec::new());
        b.click("Save");
        assert!(shutdown::reason());
        b.edited(1);
        b.say(Resp::Saved { id: 1, path: b.app.docs[0].path.clone() });
        b.say(Resp::JobDone);
        assert!(b.step(Vec::new()).contains(&Cmd::Close));
        assert!(!shutdown::holds() && !shutdown::reason());
        // A typed note counts in the frame it was typed.
        drop(b);
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::NoteAt(0, vec2(50.0, 50.0)));
        b.step(Vec::new());
        b.step(vec![Event::Text("note".into())]);
        assert!(shutdown::holds());
    }

    /// Other pages than before: how many, and whether they moved or were only turned.
    fn pages_now(count: usize, moved: bool) -> Resp {
        Resp::Edited { id: 1, epoch: 1, sizes: vec![[400.0, 600.0]; count], outline: Vec::new(), pages: None, moved, note: "", can_undo: true, can_redo: false }
    }

    /// A page is put in before the one that is drawn or written on.
    #[test]
    fn what_was_begun_on_a_page_stays_there() {
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::TogglePen);
        let at = |x: f32, y: f32| Event::PointerMoved(pos2(x, y));
        let button = |x: f32, y: f32, pressed| Event::PointerButton { pos: pos2(x, y), button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        b.step(vec![at(700.0, 300.0)]);
        b.step(vec![button(700.0, 300.0, true)]);
        b.step(vec![at(720.0, 330.0)]);
        b.step(vec![at(740.0, 360.0)]);
        b.say(pages_now(4, true));
        b.step(vec![at(760.0, 390.0)]);
        assert!(matches!(b.asks()[..], [Req::Edit { edit: Edit::Ink { page: 0, .. }, seen: 0, .. }]));
        // The rest of the movement draws nothing on the page that is there now.
        b.step(vec![at(780.0, 420.0)]);
        b.step(vec![button(780.0, 420.0, false)]);
        assert!(b.asks().is_empty() && b.app.docs[0].stroke.is_none());
        b.act(Action::TogglePen);

        b.act(Action::NoteAt(2, vec2(50.0, 50.0)));
        b.step(Vec::new());
        b.step(vec![Event::Text("mine".into())]);
        b.say(Resp::Edited { id: 1, epoch: 2, sizes: vec![[400.0, 600.0]; 5], outline: Vec::new(), pages: None, moved: true, note: "", can_undo: true, can_redo: false });
        b.click("Add");
        assert!(matches!(b.asks()[..], [Req::Edit { edit: Edit::Note { page: 2, .. }, seen: 1, .. }]));

        // A menu that means other pages now is closed.
        b.right_click(pos2(700.0, 300.0));
        assert!(egui::Popup::is_any_open(&b.ctx));
        b.say(pages_now(6, true));
        b.step(Vec::new());
        assert!(!egui::Popup::is_any_open(&b.ctx));
    }

    /// The frame is drawn and moved with the mouse, and nothing is changed before "Crop".
    #[test]
    fn pages_are_cropped_with_a_frame() {
        let mut b = Bench::new(&["a.pdf"]);
        b.app.settings.editing = true;
        b.app.docs[0].fit = Fit::Page;
        b.step(Vec::new());
        b.key(Key::C);
        assert!(b.app.docs[0].crop.is_some());
        // Nothing to crop to yet: the button and Enter do nothing.
        b.key(Key::Enter);
        b.click("Crop");
        assert!(b.app.docs[0].crop.is_some());
        assert!(!b.has(crop::WHOLE) && !b.has("1 chosen page"));
        b.asks();

        // Around the middle of the page that is in front. A link or a word under it isn't touched.
        let (from, to) = (pos2(620.0, 350.0), pos2(720.0, 500.0));
        b.pull(from, to);
        let (page, f) = b.frame().unwrap();
        assert_eq!(page, 0);
        assert!(f[0] > 0.0 && f[1] > 0.0 && f[2] < 400.0 && f[3] < 600.0);
        assert!(((f[2] - f[0]) * 1.5 - (f[3] - f[1])).abs() < 0.5, "{f:?}");
        // Its lower right corner, and then all of it.
        b.pull(to, to + vec2(20.0, 30.0));
        let bigger = b.frame().unwrap().1;
        assert_eq!(bigger[..2], f[..2]);
        assert!(((bigger[2] - f[2]) * 1.5 - (bigger[3] - f[3])).abs() < 0.5 && bigger[2] > f[2]);
        b.pull(pos2(670.0, 420.0), pos2(660.0, 420.0));
        let moved = b.frame().unwrap().1;
        assert!(moved[0] < bigger[0] && ((moved[2] - moved[0]) - (bigger[2] - bigger[0])).abs() < 0.01 && moved[1] == bigger[1]);
        assert!(b.app.docs[0].sel.is_none() && b.asks().is_empty() && !b.app.docs[0].unsaved());

        // Esc leaves everything as it is, and Enter crops this page.
        b.key(Key::Escape);
        assert!(b.app.docs[0].crop.is_none() && b.asks().is_empty());
        b.key(Key::C);
        assert!(b.frame().is_none());
        b.pull(from, to);
        b.key(Key::Enter);
        let asks = b.asks();
        let edits: Vec<_> = asks.iter().filter_map(|r| if let Req::Edit { edit, seen, .. } = r { Some((edit, seen)) } else { None }).collect();
        assert!(matches!(edits[..], [(Edit::Crop { page: 0, frame, pages }, 0)] if *frame == f && *pages == [0]));
        assert!(b.app.docs[0].crop.is_none() && b.app.docs[0].unsaved());

        // All pages, with the button.
        b.act(Action::Crop(None));
        b.pull(from, to);
        b.click("All 3 pages");
        b.click("Crop");
        assert!(matches!(&b.asks()[..], [.., Req::Edit { edit: Edit::Crop { pages, .. }, .. }] if *pages == [0, 1, 2]));
    }

    /// The chosen pages are offered when there are some, and the way back where something is hidden.
    #[test]
    fn the_crop_bar_offers_what_can_be_done() {
        let mut b = Bench::new(&["a.pdf"]);
        b.app.settings.editing = true;
        b.app.docs[0].selected = [1, 2].into();
        b.app.docs[0].picked = false;
        b.act(Action::Crop(None));
        assert_eq!(b.app.docs[0].crop.as_ref().unwrap().scope, Scope::Chosen);
        assert!(b.has("2 chosen pages") && b.has("All 3 pages") && !b.has(crop::WHOLE));
        assert!(b.asks().iter().any(|r| matches!(r, Req::Cropped { pages, .. } if *pages == [0, 1, 2])));
        // Only the third page is cropped: offered for it, not for the first one.
        b.say(Resp::Cropped { id: 1, epoch: 0, pages: vec![2] });
        assert!(b.has(crop::WHOLE));
        b.app.docs[0].current = 0;
        b.app.docs[0].crop.as_mut().unwrap().scope = Scope::This;
        assert!(!b.has(crop::WHOLE));
        b.click("2 chosen pages");
        b.click(crop::WHOLE);
        assert!(matches!(&b.asks()[..], [.., Req::Edit { edit: Edit::Uncrop { pages }, .. }] if *pages == [1, 2]));
        assert!(b.app.docs[0].crop.is_none());

        // An answer about how the pages were before says nothing now.
        b.say(pages_now(3, false));
        b.say(Resp::Cropped { id: 1, epoch: 0, pages: vec![1] });
        b.step(Vec::new());
        assert!(b.app.docs[0].cropped.is_empty());

        // The menu of a page: cropping, and the way back once it is known.
        b.asks();
        b.right_click(pos2(700.0, 300.0));
        let page = b.app.docs[0].menu_at.unwrap().0;
        let sub = format!("Page {}", page + 1);
        b.click(&sub);
        assert!(b.has("Crop") && !b.has(crop::WHOLE));
        assert!(b.asks().iter().any(|r| matches!(r, Req::Cropped { pages, .. } if pages.len() == 1)));
        b.say(Resp::Cropped { id: 1, epoch: 1, pages: vec![page] });
        b.click(crop::WHOLE);
        assert!(matches!(&b.asks()[..], [.., Req::Edit { edit: Edit::Uncrop { pages }, .. }] if *pages == [page]));

        for (name, at_end) in [("Blank page before", false), ("Blank page after", true)] {
            b.right_click(pos2(700.0, 300.0));
            b.click(&sub);
            b.click(name);
            assert!(matches!(&b.asks()[..], [.., Req::Edit { edit: Edit::Blank { page: p, after }, .. }] if *p == page && *after == at_end));
        }
    }

    /// A field of a form, at 100 points from the left and `top` from the top.
    fn field(index: i32, kind: FieldKind, top: f32) -> Field {
        let options = if matches!(kind, FieldKind::Drop | FieldKind::List) { vec!["One".into(), "Two".into(), "Three".into()] } else { Vec::new() };
        let lines = index == 9;
        Field { index, area: [100.0, top, 300.0, top + 24.0], kind, name: format!("f{index}"), value: String::new(), on: false, options, chosen: Vec::new(), read_only: index == 8, lines, password: false, free: false, several: false, limit: None, size: 0.0 }
    }

    /// A form with fields on the first and the third page, all of a page in view.
    fn form(signed: bool, other: bool) -> Bench {
        let mut b = Bench::new(&["a.pdf"]);
        b.app.docs[0].fit = Fit::Page;
        b.step(Vec::new());
        use FieldKind::*;
        let first = vec![field(0, Text, 100.0), field(8, Text, 150.0), field(1, Tick, 200.0), field(2, Drop, 250.0), field(9, Text, 300.0)];
        for (page, fields) in [(0, first), (1, Vec::new())] {
            b.say(Resp::Fields { id: 1, epoch: 0, page, fields: Arc::new(fields), signed, other });
        }
        b.step(Vec::new());
        b.asks();
        b
    }

    /// Where a place on the first page is in the window.
    fn on_first(b: &mut Bench, at: Vec2) -> egui::Pos2 {
        let pos = pos2(650.0, 400.0);
        b.right_click(pos);
        let (page, there) = b.app.docs[0].menu_at.unwrap();
        b.key(Key::Escape);
        assert!(page == 0 && !egui::Popup::is_any_open(&b.ctx));
        // Not the second click of a double click.
        b.time += 1.0;
        b.asks();
        pos + (at - there) * b.app.docs[0].zoom * PT
    }

    fn fills(b: &Bench) -> Vec<(u32, i32, Value)> {
        b.asks().into_iter().filter_map(|r| if let Req::Edit { edit: Edit::Fill { page, index, value, .. }, .. } = r { Some((page, index, value)) } else { None }).collect()
    }

    fn now(b: &Bench) -> Option<(u32, i32)> {
        b.app.docs[0].forms.now.as_ref().map(|n| (n.page, n.field.index))
    }

    /// Typing, Tab from field to field and over a page without any, and back.
    #[test]
    fn a_form_is_filled_in_from_the_keyboard() {
        let mut b = form(false, false);
        let shift = |b: &mut Bench| {
            let event = |pressed| Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers: Modifiers::SHIFT };
            b.step(vec![event(true), event(false)]);
            b.step(Vec::new());
        };
        let at = on_first(&mut b, vec2(150.0, 112.0));
        b.press(at);
        assert_eq!(now(&b), Some((0, 0)));
        b.step(vec![Event::Text("Mia".into())]);
        // Not in the document yet, but it would be lost.
        assert!(b.asks().is_empty() && b.app.docs[0].unsaved());
        // The one that can only be read is left out.
        b.key(Key::Tab);
        assert_eq!((fills(&b), now(&b)), (vec![(0, 0, Value::Text("Mia".into()))], Some((0, 1))));
        b.key(Key::Space);
        assert_eq!((fills(&b), now(&b)), (vec![(0, 1, Value::On(true))], Some((0, 1))));
        b.key(Key::Tab);
        assert_eq!(now(&b), Some((0, 2)));
        b.key(Key::ArrowDown);
        b.key(Key::ArrowDown);
        b.key(Key::Tab);
        assert_eq!((fills(&b), now(&b)), (vec![(0, 2, Value::Chosen(vec![1]))], Some((0, 9))));
        // The same when one slow picture holds all of them: back to the list, one entry on, and out again.
        shift(&mut b);
        assert_eq!(now(&b), Some((0, 2)));
        let keys = [Key::ArrowDown, Key::Tab].into_iter().flat_map(|key| [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }));
        b.step(keys.collect());
        b.step(Vec::new());
        assert_eq!((fills(&b), now(&b)), (vec![(0, 2, Value::Chosen(vec![2]))], Some((0, 9))));
        // Several lines: Enter is one of them.
        b.step(vec![Event::Text("a".into())]);
        b.key(Key::Enter);
        b.step(vec![Event::Text("b".into())]);
        // The next field is on the third page, which wasn't read yet.
        b.asked.try_iter().for_each(drop);
        b.app.docs[0].forms.forget(None);
        let fields = |page, all| Resp::Fields { id: 1, epoch: 0, page, fields: Arc::new(all), signed: false, other: false };
        b.key(Key::Tab);
        assert_eq!(now(&b), None);
        let asked: Vec<_> = b.asked.try_iter().collect();
        assert!(asked.iter().any(|r| matches!(r, Req::Edit { edit: Edit::Fill { value: Value::Text(t), .. }, .. } if t == "a\nb")));
        assert!(asked.iter().any(|r| matches!(r, Req::Fields { page: 1, .. })));
        b.say(fields(1, Vec::new()));
        b.step(Vec::new());
        assert!(b.asked.try_iter().any(|r| matches!(r, Req::Fields { page: 2, .. })));
        b.say(fields(2, vec![field(4, FieldKind::Text, 100.0)]));
        b.step(Vec::new());
        b.step(Vec::new());
        assert_eq!(now(&b), Some((2, 4)));
        // And back again.
        b.say(fields(0, vec![field(0, FieldKind::Text, 100.0), field(9, FieldKind::Text, 300.0)]));
        shift(&mut b);
        assert_eq!(now(&b), Some((0, 9)));
        shift(&mut b);
        assert_eq!(now(&b), Some((0, 0)));
        // Esc takes back what was typed.
        b.step(vec![Event::Text("zzz".into())]);
        b.key(Key::Escape);
        assert!(now(&b).is_none() && fills(&b).is_empty());
    }

    #[test]
    fn a_form_is_filled_in_with_the_mouse() {
        let mut b = form(false, false);
        let place = |b: &mut Bench, y| on_first(b, vec2(150.0, y));
        // Only to read: nothing.
        let at = place(&mut b, 162.0);
        b.press(at);
        assert!(now(&b).is_none());
        // Ticked and unticked again before the worker has said anything.
        let at = place(&mut b, 212.0);
        b.press(at);
        b.time += 1.0;
        b.press(at);
        assert_eq!(fills(&b), [(0, 1, Value::On(true)), (0, 1, Value::On(false))]);
        // An entry of a list.
        let at = place(&mut b, 262.0);
        b.press(at);
        b.click("Three");
        assert_eq!((fills(&b), now(&b)), (vec![(0, 2, Value::Chosen(vec![2]))], None));
        // What was typed is there before the file is saved, and closing asks.
        let at = place(&mut b, 112.0);
        b.press(at);
        b.step(vec![Event::Text("Mia".into())]);
        b.act(Action::Save);
        assert!(matches!(&b.asks()[..], [Req::Edit { edit: Edit::Fill { .. }, .. }, Req::Save { .. }]));
        drop(b);
        let mut b = form(false, false);
        let at = place(&mut b, 112.0);
        b.press(at);
        b.step(vec![Event::Text("Mia".into())]);
        assert!(!b.cross());
        // A click elsewhere is the end of it.
        b.app.confirm = None;
        b.asks();
        drop(b);
        let mut b = form(false, false);
        let (at, beside) = (place(&mut b, 112.0), place(&mut b, 500.0));
        b.press(at);
        b.step(vec![Event::Text("Mia".into())]);
        b.press(beside);
        assert_eq!((fills(&b), now(&b)), (vec![(0, 0, Value::Text("Mia".into()))], None));
    }

    #[test]
    fn a_signed_form_asks_once_before_it_is_changed() {
        let mut b = form(true, false);
        let at = on_first(&mut b, vec2(150.0, 212.0));
        b.press(at);
        assert_eq!(b.app.confirm, Some(Confirm::SignedForm(1)));
        assert!(b.asks().is_empty());
        b.click("Cancel");
        assert!(b.asks().is_empty() && b.app.confirm.is_none());
        b.time += 1.0;
        b.press(at);
        b.click("Fill it in");
        assert_eq!(fills(&b), [(0, 1, Value::On(true))]);
        b.time += 1.0;
        b.press(at);
        assert!(b.app.confirm.is_none() && fills(&b).len() == 1);
        // A form that can only be shown says so.
        drop(b);
        let mut b = form(false, true);
        let at = on_first(&mut b, vec2(150.0, 112.0));
        b.press(at);
        assert!(now(&b).is_none() && b.asks().is_empty());
    }

    /// Marking changes nothing, and nothing leaves Shorui while something is only marked.
    #[test]
    fn redacting_marks_asks_and_then_cuts() {
        let mut b = Bench::new(&["a.pdf"]);
        b.app.docs[0].fit = Fit::Page;
        b.app.settings.editing = false;
        b.step(Vec::new());
        b.key(Key::X);
        assert!(b.app.docs[0].redact.is_none(), "without editing");
        b.app.settings.editing = true;
        b.key(Key::X);
        let marks = |b: &Bench| b.app.docs[0].redact.as_ref().map(|r| r.marks.clone());
        assert_eq!(marks(&b), Some(Vec::new()));
        b.asks();
        b.pull(pos2(620.0, 350.0), pos2(720.0, 500.0));
        b.pull(pos2(620.0, 520.0), pos2(720.0, 560.0));
        b.time += 1.0;
        b.press(pos2(700.0, 540.0));
        let all = marks(&b).unwrap();
        assert_eq!(all.len(), 1);
        assert!(b.asks().is_empty() && !b.app.docs[0].unsaved());
        // It looks done, but isn't.
        for a in [Action::Save, Action::Close(0), Action::Print, Action::Searchable] {
            b.act(a);
            assert!(b.asks().is_empty() && b.app.docs.len() == 1);
        }
        // The cross of the window says it too, and closes nothing.
        b.app.toast = None;
        assert!(!b.cross() && b.app.confirm.is_none());
        assert!(b.app.toast.as_ref().is_some_and(|t| t.text == MARKED));
        b.click("Redact");
        assert_eq!(b.app.confirm, Some(Confirm::Redact(1)));
        // The bar behind the question has the same buttons.
        let front = |b: &mut Bench, name: &str| {
            let middle = pos2(600.0, 400.0);
            let at = b.buttons().into_iter().filter(|b| b.0 == name).map(|b| b.1).min_by(|a, b| a.distance(middle).total_cmp(&b.distance(middle))).unwrap();
            b.time += 1.0;
            b.press(at);
        };
        front(&mut b, "Cancel");
        assert!(b.app.confirm.is_none() && b.asks().is_empty() && marks(&b).is_some_and(|m| m == all));
        // Who made the file goes, unless somebody takes the tick away. It is remembered as long as the marks are.
        assert!(b.app.docs[0].redact.as_ref().is_some_and(|r| !r.keep_maker));
        b.act(Action::RedactNow);
        front(&mut b, "Leave out who made the file");
        front(&mut b, "Cancel");
        assert!(b.app.docs[0].redact.as_ref().is_some_and(|r| r.keep_maker));
        b.act(Action::RedactNow);
        front(&mut b, "Leave out who made the file");
        front(&mut b, "Redact");
        assert!(matches!(&b.asks()[..], [Req::Edit { edit: Edit::Redact { marks, keep_maker: false }, .. }] if *marks == all));
        assert!(b.app.docs[0].redact.is_none() && b.app.docs[0].unsaved());
        // Once it is saved there is no way back.
        b.edited(1);
        b.step(Vec::new());
        assert!(b.app.docs[0].can_undo);
        b.say(Resp::Final { id: 1 });
        b.step(Vec::new());
        assert!(!b.app.docs[0].can_undo && !b.app.docs[0].can_redo);

        // Selected text: only when all of it is known.
        b.app.docs[0].sel = Some(((0, 0), (1, 1)));
        let text = |x: f32| {
            let mut t = crate::render::tests::page_of("abc");
            t.boxes = (0..3).map(|k| [x + 10.0 * k as f32, 100.0, x + 10.0 + 10.0 * k as f32, 120.0]).collect();
            Arc::new(t)
        };
        b.app.docs[0].texts = HashMap::from([(0, text(50.0))]);
        b.act(Action::RedactText);
        assert_eq!(marks(&b), Some(Vec::new()));
        b.app.docs[0].sel = Some(((0, 1), (1, 1)));
        b.app.docs[0].texts.insert(1, text(80.0));
        b.act(Action::RedactText);
        assert_eq!(marks(&b).unwrap(), [(0, [60.0, 101.6, 80.0, 118.4]), (1, [80.0, 101.6, 100.0, 118.4])]);
        // Turned pages have other places.
        b.say(pages_now(3, false));
        b.step(Vec::new());
        assert_eq!(marks(&b), Some(Vec::new()));
        b.key(Key::Escape);
        assert!(marks(&b).is_none());
    }

    /// Drawing, cropping and redacting all want the mouse: the one that begins ends the others. What was begun with a
    /// tool isn't lost.
    #[test]
    fn only_one_thing_has_the_mouse() {
        let mut b = Bench::new(&["a.pdf"]);
        b.app.docs[0].fit = Fit::Page;
        b.app.settings.editing = true;
        b.app.settings.drawing = Default::default();
        b.step(Vec::new());
        let now = |b: &Bench| (b.app.pen, b.app.docs[0].crop.is_some(), b.app.docs[0].redact.is_some());
        b.act(Action::Draw(Do::Tool(Tool::Pen)));
        assert_eq!(now(&b), (true, false, false));
        b.act(Action::Redact);
        assert_eq!(now(&b), (false, false, true));
        b.asks();
        // A pull marks, and draws nothing.
        let held = |b: &Bench| crate::unsaved::held(&b.app.docs[0].path);
        assert!(!held(&b));
        b.pull(pos2(620.0, 350.0), pos2(720.0, 500.0));
        assert!(b.asks().is_empty() && b.app.docs[0].only_marked());
        b.step(Vec::new());
        assert!(held(&b));
        b.act(Action::Crop(None));
        assert_eq!(now(&b), (false, true, false));
        b.act(Action::Redact);
        assert_eq!(now(&b), (false, false, true));
        b.act(Action::TogglePen);
        assert_eq!(now(&b), (true, false, false));
        b.asks();
        b.pull(pos2(620.0, 350.0), pos2(720.0, 500.0));
        assert!(matches!(&b.asks()[..], [Req::Edit { edit: Edit::Ink { .. } | Edit::Mark(_), .. }]));
        assert_eq!(now(&b), (true, false, false));
    }

    /// The start screen doesn't go on showing the first page as it was before.
    #[test]
    fn a_saved_file_gets_a_new_picture() {
        let mut b = Bench::new(&["a.pdf", "b.pdf"]);
        let [one, two] = [0, 1].map(|k| b.app.docs[k].path.clone());
        b.app.covers = [&one, &two].map(|p| (p.clone(), (None, 3))).into();
        b.say(Resp::Saved { id: 1, path: one });
        b.step(Vec::new());
        assert_eq!(b.app.covers.keys().collect::<Vec<_>>(), [&two]);

        // The bookshelf's picture goes too, but only when something was blacked out.
        use crate::books::library::{Entry, Library};
        let dir = crate::settings::folder().unwrap().join("books");
        let id = "ab".repeat(16);
        Library::new(dir.clone()).change(|s| s.books.push(Entry { id: id.clone(), path: two.clone(), cover: true, ..Default::default() })).unwrap();
        let picture = dir.join("covers").join(format!("{id}.jpg"));
        std::fs::write(&picture, "picture").unwrap();
        b.say(Resp::Saved { id: 2, path: two.clone() });
        b.step(Vec::new());
        assert!(picture.is_file());
        b.say(Resp::Final { id: 2 });
        b.say(Resp::Saved { id: 2, path: two });
        b.step(Vec::new());
        assert!(!picture.is_file());
    }

    /// What ends cropping, and what only takes the frame away.
    #[test]
    fn a_frame_goes_when_its_page_changes() {
        let mut b = Bench::new(&["a.pdf"]);
        b.app.settings.editing = true;
        let begin = |b: &mut Bench| {
            b.app.docs[0].crop = None;
            b.act(Action::Crop(None));
            b.pull(pos2(620.0, 350.0), pos2(720.0, 500.0));
            assert!(b.frame().is_some());
        };
        begin(&mut b);
        // A mark that was added leaves it, other pages don't.
        b.edited(1);
        b.step(Vec::new());
        assert!(b.frame().is_some());
        b.say(pages_now(4, true));
        b.step(Vec::new());
        assert!(b.frame().is_none() && b.app.docs[0].crop.is_some());
        for a in [Action::ToggleEditing, Action::TogglePen, Action::CropEnd] {
            begin(&mut b);
            b.act(a);
            assert!(b.app.docs[0].crop.is_none());
            b.app.settings.editing = true;
            b.app.pen = false;
        }
        // Without Editing there is no cropping.
        b.app.settings.editing = false;
        b.key(Key::C);
        b.right_click(pos2(700.0, 300.0));
        assert!(b.app.docs[0].crop.is_none() && !b.has("Page 1") && !b.has("Page 2"));
    }

    #[test]
    fn chosen_pages_are_forgotten_when_pages_move() {
        let mut b = Bench::new(&["a.pdf"]);
        b.app.docs[0].selected = [1, 2].into();
        b.say(pages_now(3, false));
        b.step(Vec::new());
        assert_eq!(b.app.docs[0].targets(None), [1, 2]);
        b.say(pages_now(8, true));
        b.step(Vec::new());
        assert_eq!(b.app.docs[0].targets(None), [0]);
    }

    #[test]
    fn an_edit_with_find_open_doesn_t_move_the_view() {
        let hit = |page| Resp::Hits { id: 1, stamp: 0, page, hits: vec![crate::render::Found { rects: vec![[10.0, 10.0, 20.0, 20.0]], before: String::new(), matched: "x".into(), after: String::new() }] };
        let with = |r: Resp, now| match r {
            Resp::Hits { id, page, hits, .. } => Resp::Hits { id, stamp: now, page, hits },
            r => r,
        };
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::FindText("x".into()));
        b.say(with(hit(2), b.app.docs[0].search_stamp));
        b.step(Vec::new());
        assert!(b.app.docs[0].scroll.y > 0.0);
        b.act(Action::GoTo(0));
        b.step(Vec::new());
        let before = b.app.docs[0].scroll;
        b.say(pages_now(5, true));
        b.step(Vec::new());
        b.say(with(hit(4), b.app.docs[0].search_stamp));
        b.say(Resp::SearchDone { id: 1, stamp: b.app.docs[0].search_stamp });
        b.step(Vec::new());
        assert_eq!((b.app.docs[0].scroll, b.app.docs[0].active_hit), (before, Some(0)));
        // The arrows go there.
        b.act(Action::SearchStep(1));
        assert!(b.app.docs[0].scroll.y > before.y);
    }

    #[test]
    fn of_two_pages_the_right_one_counts_too() {
        let page = |x: f32, y: f32| Rect::from_min_size(pos2(x, y), vec2(100.0, 200.0));
        let pages = [(4, page(0.0, 0.0)), (5, page(110.0, 0.0)), (6, page(0.0, 210.0))];
        let at = |x: f32, y: f32| nearest(&pages, pos2(x, y)).unwrap().0;
        assert_eq!((at(50.0, 50.0), at(150.0, 50.0), at(400.0, 50.0), at(50.0, 300.0)), (4, 5, 5, 6));

        let mut b = Bench::new(&["a.pdf"]);
        b.say(pages_now(12, true));
        b.act(Action::TwoPage);
        b.step(Vec::new());
        b.act(Action::GoTo(5));
        b.step(Vec::new());
        b.step(Vec::new());
        assert_eq!(b.app.docs[0].current, 5);
        // A click on the left one, then scrolling on.
        let at = b.app.docs[0].page_x(4, b.app.docs[0].zoom) - b.app.docs[0].scroll.x;
        let side = if b.app.sidebar { SIDE_W } else { 0.0 };
        b.press(pos2(side + at + 20.0, 300.0));
        assert_eq!(b.app.docs[0].current, 4);
        b.app.docs[0].scroll.y = 0.0;
        b.step(Vec::new());
        assert_eq!(b.app.docs[0].current, 0);
        b.act(Action::TwoPage);
    }

    #[test]
    fn shift_and_space_go_up() {
        let mut b = Bench::new(&["a.pdf"]);
        b.act(Action::GoTo(2));
        b.step(Vec::new());
        let key = |modifiers| Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers };
        let y = |b: &Bench| b.app.docs[0].scroll.y;
        let start = y(&b);
        b.step(vec![key(Modifiers::SHIFT)]);
        let up = y(&b);
        assert!(up < start);
        b.step(vec![key(Modifiers::NONE)]);
        assert!(y(&b) > up);
    }

    #[test]
    fn pictures_in_the_old_colours_are_refused() {
        let mut b = Bench::new(&["a.pdf"]);
        let tex = b.ctx.load_texture("t", egui::ColorImage::filled([1, 1], Color32::WHITE), Default::default());
        let thumb = |night| Resp::Thumb { id: 1, epoch: 0, night, page: 0, tex: tex.clone() };
        let tile = |night| Resp::Tile { id: 1, epoch: 0, night, page: 0, scale: 1.0, tx: 0, ty: 0, tex: tex.clone(), bytes: 4 };
        b.app.set_night(true);
        b.say(thumb(false));
        b.say(tile(false));
        b.say(Resp::Cover { path: "old.pdf".into(), night: false, tex: Some(tex.clone()), pages: 1 });
        b.app.drain(&b.ctx.clone(), 0.0);
        assert!(b.app.docs[0].thumbs.is_empty() && b.app.docs[0].tiles.is_empty() && b.app.covers.is_empty());
        b.say(thumb(true));
        b.say(tile(true));
        b.app.drain(&b.ctx.clone(), 0.0);
        assert!(b.app.docs[0].thumbs.len() == 1 && b.app.docs[0].tiles.len() == 1);
        b.app.set_night(false);
    }

    #[test]
    fn a_copy_saved_elsewhere_is_a_recent_file() {
        let mut b = Bench::new(&["a.pdf"]);
        let path = testing::folder().join("elsewhere.pdf");
        b.say(Resp::Saved { id: 1, path: path.clone() });
        b.step(Vec::new());
        assert_eq!(b.app.settings.recent[0].path, path);
        assert!(Settings::load().recent.iter().any(|r| r.path == path));
    }

    #[test]
    fn later_stops_an_update_that_is_downloading() {
        let mut b = Bench::new(&["a.pdf"]);
        let version = "99.0.0".to_string();
        let ready = || Update::Ready(version.clone(), updates::Verified::made_up());
        b.app.update = Update::Downloading(version.clone());
        b.app.update_popup = true;
        b.click("Later");
        b.app.update_tx.send(ready()).unwrap();
        assert!(!b.step(Vec::new()).contains(&Cmd::Close));
        assert!(b.app.setup.is_none() && matches!(&b.app.update, Update::Available(v) if *v == version));
        // Not put off: it closes for the setup.
        b.app.update_tx.send(ready()).unwrap();
        assert!(b.step(Vec::new()).contains(&Cmd::Close));
        b.app.setup = None;
        b.app.settings.update_found = None;
        b.app.settings.update_later = None;
        b.app.settings.save();
    }

    /// What the self-test sends is counted like everything else, or the answers would count below zero.
    #[test]
    fn the_self_test_counts_what_it_sends() {
        let mut b = Bench::new(&["a.pdf"]);
        let test = |phase| SelfTest { dir: testing::folder(), phase, frames: 0, log: String::new(), zoom_started: None, max_ui: Duration::ZERO, sum_ui: Duration::ZERO, shots: Default::default() };
        // Its marks, an extract, a print and an insert.
        b.app.selftest = Some(test(71));
        b.app.last_copied = Some("made up".into());
        b.app.docs[0].can_redo = true;
        b.step(Vec::new());
        assert_eq!((b.app.jobs.load(Ordering::Relaxed), b.app.docs[0].waiting), (2, 5));
        // Its rotate, delete and save.
        b.app.selftest = Some(test(76));
        b.app.docs[0].set_sizes(vec![[400.0, 600.0]; 300], 0);
        b.step(Vec::new());
        assert_eq!((b.app.jobs.load(Ordering::Relaxed), b.app.docs[0].waiting), (3, 7));
        // With changes and jobs under way, nothing is asked.
        assert!(b.cross() && b.app.confirm.is_none());
        (0..7).for_each(|_| b.say(Resp::EditDone { id: 1 }));
        (0..3).for_each(|_| b.say(Resp::JobDone));
        b.step(Vec::new());
        assert_eq!((b.app.jobs.load(Ordering::Relaxed), b.app.docs[0].waiting), (0, 0));
        assert!(b.cross());
    }

    /// Waits for a thread of the window's own.
    fn aside_done(b: &mut Bench) -> Vec<Cmd> {
        for _ in 0..500 {
            let commands = b.step(Vec::new());
            if b.app.jobs.load(Ordering::Relaxed) == 0 {
                return commands;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("it never answered");
    }

    /// A copy from the shelf still counts as downloaded, and Shorui stays open until it is written.
    #[test]
    fn a_copy_from_the_shelf_is_whole_and_marked() {
        let dir = testing::folder();
        let (book, made, to) = (dir.join("shelf.pdf"), dir.join("shelf-out"), dir.join("shelf-copy.pdf"));
        std::fs::write(&book, "the book").unwrap();
        std::fs::write(&made, "the copy").unwrap();
        let mark = |p: &Path| PathBuf::from(format!("{}:Zone.Identifier", p.display()));
        std::fs::write(mark(&book), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        let mut b = Bench::new(&[]);
        b.app.shelf_copy(&b.ctx.clone(), &made, book, to.clone());
        assert!(!b.cross() || b.app.jobs.load(Ordering::Relaxed) == 0);
        aside_done(&mut b);
        assert_eq!(std::fs::read(&to).unwrap(), b"the copy");
        assert!(std::fs::read_to_string(mark(&to)).unwrap().contains("ZoneId=3"));
    }

    #[test]
    fn closing_waits_for_a_thread_of_its_own() {
        let mut closed = Vec::new();
        for saved in [Ok(()), Err("the drive is full".to_string())] {
            let mut b = Bench::new(&[]);
            let (go, wait) = std::sync::mpsc::channel();
            b.app.aside(&b.ctx.clone(), move || {
                let _ = wait.recv_timeout(std::time::Duration::from_secs(20));
                Aside::Copy(saved)
            });
            assert!(!b.cross());
            assert_eq!(b.app.confirm, Some(Confirm::Wait));
            assert!(!b.step(Vec::new()).contains(&Cmd::Close));
            go.send(()).unwrap();
            closed.push(aside_done(&mut b).contains(&Cmd::Close));
            assert!(b.app.confirm.is_none());
        }
        // One that failed is said, so the window stays.
        assert_eq!(closed, [true, false]);
    }

    /// What is written when Windows ends Shorui: the open tab, its page and the window's place.
    #[test]
    fn a_shutdown_keeps_tabs_and_pages() {
        let mut b = Bench::new(&["shutdown.pdf"]);
        b.app.settings.window = Some(crate::window::Placement { rect: [10, 20, 900, 700], maximized: false });
        b.act(Action::GoTo(2));
        b.step(Vec::new());
        b.step(Vec::new());
        assert_eq!(b.app.docs[0].current, 2);
        shutdown::save();
        let after = Settings::load();
        let path = testing::folder().join("shutdown.pdf");
        assert_eq!(after.session.iter().map(|s| (s.0.clone(), s.1)).collect::<Vec<_>>(), [(path.clone(), 2)]);
        assert_eq!(after.place(&path).map(|p| p.0), Some(2));
        assert_eq!(after.window.map(|w| w.rect), Some([10, 20, 900, 700]));
    }

    #[test]
    fn only_page_changes_need_editing() {
        let pages = [Action::Rotate(true, None), Action::Rotate(false, Some(1)), Action::Delete(None), Action::Delete(Some(0)), Action::MovePages(vec![1], 0), Action::InsertPdf(0), Action::Crop(None), Action::CropNow, Action::Uncrop(None), Action::UncropMeant, Action::Blank(0, true)];
        assert!(pages.iter().all(Action::edits_pages));
        let free = [
            Action::Highlight([0; 3]), Action::Markup(Markup::Underline), Action::NoteAt(0, Vec2::ZERO), Action::Unhighlight(0, Vec2::ZERO), Action::TogglePen,
            Action::Undo, Action::Redo, Action::Extract(None), Action::Save, Action::SaveAs, Action::Print, Action::Convert(Vec::new()), Action::ToggleEditing,
        ];
        assert!(!free.iter().any(Action::edits_pages));
    }
}
