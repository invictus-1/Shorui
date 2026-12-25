//! "Look up": a card with what a selected Japanese word means, and the part of the settings where the dictionary is
//! downloaded. In a book the page shows the card (ui/lookup.js), with the same answers.

use super::*;
use crate::dictionary::{self, Found, No, Shelf, Shown};
use egui::{Popup, PopupCloseBehavior, WidgetInfo};
use std::sync::mpsc;

/// The licence asks for the source to be named, and this is where it can be read.
const LICENCE: &str = "https://www.edrdg.org/edrdg/licence.html";
/// Names, the same in every language.
const SOURCE: &str = "JMdict/EDICT, EDRDG, CC BY-SA 4.0";
const COPYRIGHT: &str = "© James William Breen, Electronic Dictionary Research and Development Group";
/// An answer is there at once, but for the first one. Until then nothing is shown, unless it takes this long.
const PATIENCE: f64 = 0.25;

pub enum Ask {
    Word(String),
    /// Show where the dictionary is downloaded.
    Settings,
}

enum News {
    Found(u64, Result<Found, No>),
    /// The dictionary was taken away. False if something had to stay.
    Removed(bool),
}

struct Card {
    /// What it was asked with. An answer to an older one is dropped.
    n: u64,
    /// The document, and which state of it: what was cut out since isn't shown any more.
    of: (DocId, u64),
    at: egui::Pos2,
    since: f64,
    answer: Option<Result<Found, No>>,
    /// It is on the screen, and has had the keyboard.
    open: bool,
    begun: bool,
    /// How far the keys move it.
    moved: f32,
    /// What the keyboard goes back to: the page, unless the mouse was used.
    back: Option<Id>,
}

pub struct Lookup {
    pub shelf: Arc<Shelf>,
    card: Option<Card>,
    asked: u64,
    tx: mpsc::Sender<News>,
    rx: mpsc::Receiver<News>,
    pack_tx: mpsc::Sender<neural::Progress>,
    pack_rx: mpsc::Receiver<neural::Progress>,
    /// Bytes done and in all.
    download: Option<(u64, u64)>,
    error: Option<String>,
    removing: bool,
    /// The settings were opened for the dictionary: for how many frames they still go there. A window that just
    /// opened doesn't know its size in the first ones.
    point: u8,
}

impl Default for Lookup {
    fn default() -> Self {
        let ((tx, rx), (pack_tx, pack_rx)) = (mpsc::channel(), mpsc::channel());
        Self { shelf: dictionary::shelf().clone(), card: None, asked: 0, tx, rx, pack_tx, pack_rx, download: None, error: None, removing: false, point: 0 }
    }
}

impl Lookup {
    /// Whether an answer is still to come.
    pub fn waiting(&self) -> bool {
        self.card.as_ref().is_some_and(|c| c.answer.is_none())
    }

    /// The button that downloads the newest dictionary, and why that didn't work.
    fn fetch(&mut self, ui: &mut Ui, ctx: &egui::Context, name: &str) {
        let size = self.shelf.newest().pack.bytes;
        let text = fill("{name}, {n} MB download", &[("name", &name), ("n", &size.div_ceil(1 << 20))]);
        if ui.add_enabled(!self.removing, egui::Button::new(RichText::new(text).font(theme::label()))).clicked() {
            self.error = None;
            self.download = Some((0, size));
            neural::install_dictionary(self.shelf.clone(), self.pack_tx.clone(), ctx.clone());
        }
        if let Some(why) = self.error.as_deref().or(self.shelf.damaged().then(|| tr("The dictionary is damaged. Download it again."))) {
            voice::loud(&ui.label(RichText::new(why).font(theme::caption()).color(DANGER)), egui::accesskit::Live::Assertive);
        }
    }
}

/// The beginning of the selected text, if it is Japanese.
pub fn word(d: &DocView) -> Option<String> {
    let ((page, from), (last, to)) = d.sel_range()?;
    let chars = d.texts.get(&page)?.chars.as_slice();
    let end = if page == last { (to as usize).saturating_add(1).min(chars.len()) } else { chars.len() };
    dictionary::wanted(chars.get(from as usize..end)?.iter().copied())
}

fn id() -> Id {
    Id::unique("look up")
}

impl App {
    pub(super) fn lookup_ask(&mut self, ctx: &egui::Context, ask: Ask) {
        let text = match ask {
            Ask::Word(text) => text,
            Ask::Settings => {
                self.lookup.card = None;
                self.lookup.point = 20;
                self.settings_open = true;
                return;
            }
        };
        // What is just being cut out isn't told any more, also not by this.
        let Some(d) = self.docs.get(self.active).filter(|d| !d.cutting) else { return };
        self.lookup.asked += 1;
        let (n, of) = (self.lookup.asked, (d.id, d.epoch));
        let at = ctx.pointer_latest_pos().unwrap_or(ctx.content_rect().center());
        self.lookup.card = Some(Card { n, of, at, since: ctx.input(|i| i.time), answer: None, open: false, begun: false, moved: 0.0, back: None });
        let (shelf, tx, ctx) = (self.lookup.shelf.clone(), self.lookup.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(News::Found(n, shelf.look(&text)));
            ctx.request_repaint();
        });
    }

    /// Before the window's own shortcuts: with the card open, these keys are the card's. True if there is one.
    pub(super) fn lookup_keys(&mut self, ctx: &egui::Context) -> bool {
        let Some(card) = &mut self.lookup.card else { return false };
        let page = ctx.content_rect().height() / 2.0;
        let gone = ctx.input_mut(|i| {
            for (key, by) in [(Key::ArrowDown, 48.0), (Key::ArrowUp, -48.0), (Key::PageDown, page), (Key::PageUp, -page), (Key::Home, -1e6), (Key::End, 1e6)] {
                if i.consume_key(Modifiers::NONE, key) {
                    card.moved += by;
                }
            }
            i.consume_key(Modifiers::NONE, Key::Escape)
        });
        if gone {
            self.lookup_close(ctx);
        }
        true
    }

    /// Closed by a key or by its button: the keyboard is where it was.
    fn lookup_close(&mut self, ctx: &egui::Context) {
        Popup::close_id(ctx, id());
        if let Some(page) = self.lookup.card.take().and_then(|c| c.back) {
            ctx.memory_mut(|m| m.request_focus(page));
        }
    }

    pub(super) fn lookup_poll(&mut self, now: f64) {
        while let Ok(news) = self.lookup.rx.try_recv() {
            match news {
                News::Found(n, answer) => {
                    if let Some(c) = self.lookup.card.as_mut().filter(|c| c.n == n) {
                        c.answer = Some(answer);
                    }
                }
                News::Removed(whole) => {
                    self.lookup.removing = false;
                    if !whole {
                        self.say(tr("Some files of the dictionary stayed. Shorui will retry busy files next time. Unverified files stay."), true, now);
                    }
                }
            }
        }
        while let Ok(p) = self.lookup.pack_rx.try_recv() {
            match p {
                neural::Progress::Bytes { done, total } => self.lookup.download = Some((done, total)),
                neural::Progress::Failed(why) => (self.lookup.download, self.lookup.error) = (None, Some(why)),
                neural::Progress::Done(_) | neural::Progress::Dictionary => {
                    self.lookup.download = None;
                    self.say(tr("The dictionary is ready."), false, now);
                }
            }
        }
    }

    pub(super) fn lookup_card(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        // While something is cut out of the pages, the card could still tell a word of it.
        let shown = self.docs.get(self.active).filter(|d| !d.cutting).map(|d| (d.id, d.epoch));
        let covered = self.books_open || self.settings_open || self.confirm.is_some();
        let Some(card) = self.lookup.card.as_mut().filter(|c| shown == Some(c.of) && !covered && (!c.open || Popup::is_id_open(ctx, id()))) else {
            if self.lookup.card.take().is_some() {
                Popup::close_id(ctx, id());
            }
            return;
        };
        let now = ctx.input(|i| i.time);
        if card.answer.is_none() && now - card.since < PATIENCE {
            return ctx.request_repaint_after(Duration::from_millis(30));
        }
        if !std::mem::replace(&mut card.open, true) {
            card.back = self.docs[self.active].read.filter(|page| voice::keyed(ctx, *page));
            Popup::open_id(ctx, id());
        }
        let screen = ctx.content_rect();
        let room = screen.size() - Vec2::splat(2.0 * SPACE_2 + 2.0 * SPACE_4 + 2.0);
        let (width, height) = (room.x.min(400.0), room.y.min(420.0));
        let popup = Popup::new(id(), ctx.clone(), card.at, egui::LayerId::background())
            .open_memory(None)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .accessible_name(tr("Dictionary"))
            .frame(theme::modal_frame().inner_margin(egui::Margin::same(SPACE_4 as i8)))
            .width(width);
        let mut asked = None;
        let open = popup.show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(SPACE_2, SPACE_1);
            let close = head(ui, card, width);
            let left = height - ui.min_rect().height() - 20.0;
            egui::ScrollArea::vertical().max_height(left.max(60.0)).auto_shrink([false, true]).show(ui, |ui| {
                ui.set_width(width - SPACE_3);
                if card.moved != 0.0 {
                    ui.scroll_with_delta(vec2(0.0, -std::mem::take(&mut card.moved)));
                }
                match &card.answer {
                    None => drop(ui.label(RichText::new(tr("Looking it up")).font(theme::body()).color(INK_MUTED))),
                    Some(Err(no)) => {
                        ui.label(RichText::new(no.why()).font(theme::body()).color(INK));
                        if ui.add(egui::Button::new(RichText::new(tr("Settings")).font(theme::label()))).clicked() {
                            asked = Some(Ask::Settings);
                        }
                    }
                    Some(Ok(f)) if f.entries.is_empty() => drop(ui.label(RichText::new(tr("Not found in the dictionary.")).font(theme::body()).color(INK))),
                    Some(Ok(f)) => {
                        for (n, e) in f.entries.iter().enumerate() {
                            entry(ui, e, &f.word, n);
                        }
                    }
                }
            });
            if matches!(&card.answer, Some(Ok(_))) {
                ui.add_space(SPACE_1);
                ui.label(RichText::new(SOURCE).font(theme::caption()).color(INK_MUTED));
            }
            close
        });
        if open.as_ref().is_some_and(|o| o.inner) {
            self.lookup_close(ctx);
        } else if open.is_none() || asked.is_some() || !Popup::is_id_open(ctx, id()) {
            Popup::close_id(ctx, id());
            self.lookup.card = None;
        }
        actions.extend(asked.map(Action::Lookup));
    }

    /// The part of the settings about the dictionary.
    pub(super) fn lookup_settings(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.add_space(SPACE_3);
        let title = ui.label(RichText::new(tr("Japanese dictionary")).font(theme::label()).color(INK_MUTED));
        if self.lookup.point > 0 {
            self.lookup.point -= 1;
            title.scroll_to_me_animation(Some(egui::Align::TOP), egui::style::ScrollAnimation::none());
            ctx.request_repaint();
        }
        let small = |ui: &mut Ui, text: &str, color| ui.label(RichText::new(text).font(theme::caption()).color(color));
        let l = &mut self.lookup;
        if let Some((done, total)) = l.download {
            let mb = |b: u64| format!("{:.0}", b as f32 / (1 << 20) as f32);
            ui.add(egui::ProgressBar::new(if total > 0 { done as f32 / total as f32 } else { 0.0 }).desired_height(6.0).fill(ACCENT));
            small(ui, &fill("Downloading {done} of {total} MB", &[("done", &mb(done)), ("total", &mb(total))]), INK_MUTED);
        } else if let Some(has) = l.shelf.has() {
            ui.label(RichText::new(tr("It's ready. Select a word in a PDF or a book, right-click it and choose \"Look up\".")).font(theme::body()));
            small(ui, &fill("Word list of {date}", &[("date", &has.made)]), INK_MUTED);
            let newest = l.shelf.newest();
            if !std::ptr::eq(has, newest) {
                small(ui, &fill("There is a newer word list, of {date}. This one works until the newer one is ready.", &[("date", &newest.made)]), INK_MUTED);
                l.fetch(ui, ctx, tr("Update the dictionary"));
            }
            if ui.add_enabled(!l.removing, egui::Link::new(RichText::new(tr("Remove the dictionary")).font(theme::caption()))).clicked() {
                l.removing = true;
                l.error = None;
                let (shelf, tx, ctx) = (l.shelf.clone(), l.tx.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(News::Removed(shelf.remove()));
                    ctx.request_repaint();
                });
            }
        } else {
            l.fetch(ui, ctx, tr("Japanese dictionary"));
        }
        small(ui, tr("Shows how a Japanese word is read and what it means, also for forms like 食べた. The meanings are in English only."), INK_MUTED);
        small(ui, tr("A one-time download from Shorui's GitHub releases, checked against a fixed checksum. After that it works without the internet. Nothing you look up is sent anywhere."), INK_MUTED);
        small(ui, tr("This uses the JMdict/EDICT dictionary files. They are the property of the Electronic Dictionary Research and Development Group, and are used in conformance with the Group's licence (CC BY-SA 4.0)."), INK_MUTED);
        small(ui, COPYRIGHT, INK_MUTED);
        if ui.link(RichText::new("edrdg.org").font(theme::caption())).clicked() {
            settings::open_url(LICENCE);
        }
    }
}

/// The word that was looked up, and the button that closes the card. True if it was pressed.
fn head(ui: &mut Ui, card: &mut Card, width: f32) -> bool {
    let word = match &card.answer {
        Some(Ok(f)) => f.word.as_str(),
        _ => tr("Dictionary"),
    };
    ui.allocate_ui_with_layout(vec2(width, 28.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let close = theme::icon_button(ui, Icon::Close, tr("Close"), true, false);
        close.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, tr("Close")));
        let close = close.clicked();
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let galley = elided(ui, word, theme::label(), INK_MUTED, ui.available_width());
            let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::focusable_noninteractive());
            ui.painter().galley(rect.min, galley, INK_MUTED);
            // A screen reader hears the first answer at once, and can go on to the rest from there.
            let said = match &card.answer {
                Some(Ok(f)) => f.entries.first().map_or_else(|| format!("{word}. {}", tr("Not found in the dictionary.")), |e| format!("{word}. {}", spoken(e))),
                Some(Err(no)) => no.why().into(),
                None => tr("Looking it up").into(),
            };
            resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &said));
            if card.answer.is_some() && !std::mem::replace(&mut card.begun, true) {
                resp.request_focus();
            }
            // The arrows move the text, not the keyboard.
            let filter = egui::EventFilter { vertical_arrows: true, ..Default::default() };
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
        });
        close
    })
    .inner
}

fn spoken(e: &Shown) -> String {
    let first = e.meanings.first().map(|m| format!("{}. {}", m.kinds(), m.text)).unwrap_or_default();
    format!("{}. {}. {first}", e.heading(), e.reading())
}

fn entry(ui: &mut Ui, e: &Shown, text: &str, n: usize) {
    if n > 0 {
        ui.add_space(SPACE_2);
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().hline(line.x_range(), line.center().y, Stroke::new(1.0, LINE));
        ui.add_space(SPACE_1);
    }
    let head = e.heading();
    voice::is_heading(&ui.add(egui::Label::new(RichText::new(&head).font(theme::title()).color(INK)).wrap()), &head);
    if !e.readings.is_empty() {
        ui.add(egui::Label::new(RichText::new(e.reading()).font(theme::body()).color(ACCENT_BRIGHT)).wrap());
    }
    if e.bent {
        ui.label(RichText::new(fill("{form} is a form of it.", &[("form", &text)])).font(theme::caption()).color(INK_MUTED));
    }
    let many = e.meanings.len() > 1;
    for (i, m) in e.meanings.iter().enumerate() {
        if !m.kinds.is_empty() {
            ui.add_space(SPACE_1);
            ui.label(RichText::new(m.kinds()).font(theme::label()).color(INK_MUTED));
        }
        let mut job = egui::text::LayoutJob::default();
        let as_is = |color| egui::TextFormat { font_id: theme::body(), color, ..Default::default() };
        if many {
            job.append(&format!("{}. ", i + 1), 0.0, as_is(INK_MUTED));
        }
        job.append(&m.text, 0.0, as_is(INK));
        if !m.notes.is_empty() {
            job.append(&format!(" ({})", m.notes), 0.0, egui::TextFormat { font_id: theme::caption(), ..as_is(INK_MUTED) });
        }
        ui.add(egui::Label::new(job).wrap());
    }
}
