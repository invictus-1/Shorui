//! Reading aloud in the window: which text comes next, the bar, and the mark on the page. What reads, and the
//! cutting into sentences, is in aloud.rs. For books the page in ui/aloud.js shows it all; the reading itself
//! happens here too, so it goes on while the window is minimized.

use super::*;
use crate::aloud::{self, Line, Reader, SPEEDS, State, Turn, language, name_of, page_sentences};
use serde_json::{Value, json};

const NOT_SAID: &str = key("Windows couldn't read this aloud. Is a speaker connected?");
const NO_TEXT: &str = key("There is no text to read aloud.");
const NO_VOICE: &str = key("Windows has no voice for {language}. You can add one in Windows' settings.");
const NO_VOICES: &str = key("Windows has no voices on this PC. You can add one in Windows' settings.");

/// What can be asked of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// From the selection or the page in view. When it reads already: pause, or go on.
    Start,
    Stop,
    Step(i32),
    Speed(f32),
    Voice(String),
    /// Back to the sentence that is read.
    Show,
}

/// The PDF page that is read, or waited for.
struct Page {
    id: DocId,
    page: u32,
    /// The letter to begin at.
    from: usize,
    /// Coming from the page after it: begin with its last sentence.
    last: bool,
    /// Reading was paused when this page was asked for.
    quiet: bool,
    /// What its sentences belong to. None: still waited for.
    text: Option<Arc<PageText>>,
    /// Something was read since it started.
    spoke: bool,
}

/// The chapter of the open book.
struct Chapter {
    /// Where each letter is in JavaScript's count.
    places: Vec<u32>,
    /// Counts what the page began. News of an older one must not end a newer one.
    run: u64,
}

enum What {
    Page(Page),
    Chapter(Chapter),
}

#[derive(Default)]
pub struct Aloud {
    reader: Option<Reader>,
    what: Option<What>,
    note: Option<String>,
    /// It is about a missing voice, which Windows' settings can help with.
    voiceless: bool,
}

impl Aloud {
    #[cfg(test)]
    pub fn with(who: aloud::nobody::Nobody) -> Self {
        Self { reader: Some(Reader::new(Box::new(who), 1.0)), ..Self::default() }
    }

    #[cfg(test)]
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// The document it reads.
    fn doc(&self) -> Option<DocId> {
        match &self.what {
            Some(What::Page(p)) => Some(p.id),
            _ => None,
        }
    }

    pub fn reads(&self, id: DocId) -> bool {
        self.doc() == Some(id)
    }

    /// The page whose text is still waited for.
    fn waiting(&mut self) -> Option<&mut Page> {
        match &mut self.what {
            Some(What::Page(p)) if p.text.is_none() => Some(p),
            _ => None,
        }
    }

    /// Whether it reads, or will as soon as the text is there.
    fn playing(&self) -> bool {
        match &self.what {
            Some(What::Page(p)) if p.text.is_none() => !p.quiet,
            _ => self.reader.as_ref().is_some_and(|r| r.state == State::Playing),
        }
    }

    fn line(&self) -> Option<&Line> {
        self.reader.as_ref().and_then(|r| r.lines.get(r.at))
    }

    /// The sentence that is read: its page, and its lines there.
    pub fn mark(&self, id: DocId) -> Option<(u32, Vec<[f32; 4]>)> {
        let Some(What::Page(p)) = self.what.as_ref().filter(|_| self.doc() == Some(id)) else { return None };
        let (text, line) = (p.text.as_ref()?, self.line()?);
        Some((p.page, line_rects(text.boxes.get(line.from..line.to)?)))
    }

    /// Stops, and the bar goes.
    fn end(&mut self) {
        if let Some(r) = &mut self.reader {
            r.stop();
        }
        (self.what, self.note, self.voiceless) = (None, None, false);
    }

    /// The document is closed, or its pages are others now.
    pub fn gone(&mut self, id: DocId) {
        if self.doc() == Some(id) {
            self.end();
        }
    }

    fn chosen<'a>(&self, settings: &'a Settings) -> Option<&'a str> {
        let lang = self.reader.as_ref().map_or("", |r| aloud::base(&r.lang));
        settings.voices.get(lang).map(String::as_str)
    }

    /// Reads these sentences. Says so if there is no voice for them.
    fn read(&mut self, lines: Vec<Line>, at: usize, lang: Option<&str>, quiet: bool, settings: &Settings) {
        let Some(r) = &mut self.reader else { return };
        if let Some(l) = lang {
            r.lang = l.into();
        }
        let chosen = settings.voices.get(aloud::base(&r.lang)).map(String::as_str);
        self.voiceless = false;
        self.note = None;
        if !r.read(lines, at, chosen) {
            self.voiceless = true;
            self.note = Some(if r.voices.is_empty() { tr(NO_VOICES).into() } else { fill(NO_VOICE, &[("language", &name_of(&r.lang))]) });
        } else if quiet {
            r.stop();
        }
    }
}

/// The first sentence that isn't over before this letter.
fn at_letter(lines: &[Line], from: usize) -> usize {
    lines.iter().position(|l| l.to > from).unwrap_or(lines.len().saturating_sub(1))
}

impl DocView {
    fn line_seen(&self, page: u32, r: &[f32; 4]) -> bool {
        let k = self.zoom * PT;
        let (y, x) = (self.top(page, self.zoom), self.page_x(page, self.zoom));
        y + r[1] * k >= self.scroll.y && y + r[3] * k <= self.scroll.y + self.view.y && x + r[2] * k >= self.scroll.x && x + r[0] * k <= self.scroll.x + self.view.x
    }

    /// Scrolls to a sentence unless all of it can be seen.
    fn show_line(&mut self, page: u32, rects: &[[f32; 4]]) {
        let (Some(first), Some(last)) = (rects.first().copied(), rects.last().copied()) else { return };
        if page >= self.n() || (self.line_seen(page, &first) && self.line_seen(page, &last)) {
            return;
        }
        let k = self.zoom * PT;
        self.scroll.y = self.top(page, self.zoom) + first[1] * k - self.view.y * 0.25;
        let x = self.page_x(page, self.zoom) + first[0] * k;
        if x < self.scroll.x + 20.0 || x > self.scroll.x + self.view.x - 60.0 {
            self.scroll.x = x - 40.0;
        }
        self.clamp_scroll();
        if self.two_page || self.current != page {
            self.current = page;
            self.side_scroll_to = Some(page);
        }
    }
}

impl App {
    /// The voices are only asked for when something is read for the first time.
    fn reader(&mut self, ctx: &egui::Context) -> &mut Reader {
        let speed = self.settings.speed;
        self.aloud.reader.get_or_insert_with(|| {
            let ctx = ctx.clone();
            Reader::new(aloud::speaker(move || ctx.request_repaint()), speed)
        })
    }

    pub(super) fn aloud_ask(&mut self, ctx: &egui::Context, ask: Ask) {
        match ask {
            Ask::Start => {
                let shown = self.docs.get(self.active).map(|d| d.id);
                if self.aloud.what.is_some() && (self.aloud.doc() == shown || self.books_open) {
                    if let Some(p) = self.aloud.waiting() {
                        p.quiet = !p.quiet;
                        return;
                    }
                    let chosen = self.aloud.chosen(&self.settings).map(String::from);
                    if let Some(r) = &mut self.aloud.reader {
                        if r.state == State::Playing { r.pause() } else { r.resume(chosen.as_deref()) }
                    }
                } else {
                    self.aloud_begin(ctx);
                }
            }
            Ask::Stop => self.aloud.end(),
            Ask::Step(_) if self.aloud.waiting().is_some() => {}
            Ask::Step(by) => {
                let chosen = self.aloud.chosen(&self.settings).map(String::from);
                let seen = self.aloud_seen();
                let turn = self.aloud.reader.as_mut().map(|r| r.step(by, chosen.as_deref()));
                self.aloud_turn(turn, seen);
            }
            Ask::Speed(s) => {
                self.settings.speed = s;
                self.aloud_changed();
            }
            Ask::Voice(name) => {
                let lang = self.aloud.reader.as_ref().map(|r| aloud::base(&r.lang).to_string()).unwrap_or_default();
                self.settings.voices.insert(lang, name);
                self.aloud_changed();
            }
            Ask::Show => self.aloud_show(),
        }
    }

    fn aloud_changed(&mut self) {
        let chosen = self.aloud.chosen(&self.settings).map(String::from);
        if let Some(r) = &mut self.aloud.reader {
            r.speed = self.settings.speed;
            r.changed(chosen.as_deref());
        }
        if self.selftest.is_none() {
            self.settings.save();
        }
    }

    /// From the selection, or the page in view.
    fn aloud_begin(&mut self, ctx: &egui::Context) {
        self.aloud.end();
        let Some(d) = self.docs.get(self.active).filter(|d| !d.loading && d.error.is_none() && d.n() > 0) else { return };
        let (page, from) = d.sel_range().map_or((d.current, 0), |(a, _)| (a.0, a.1 as usize));
        let id = d.id;
        // The last text's language isn't this one's.
        self.reader(ctx).lang.clear();
        self.aloud.what = Some(What::Page(Page { id, page, from, last: false, quiet: false, text: None, spoke: false }));
        self.aloud_page();
    }

    /// Whether the sentence that is read is on the screen. If it isn't, someone looks at something else.
    fn aloud_seen(&self) -> bool {
        let Some(d) = self.docs.get(self.active) else { return false };
        self.aloud.mark(d.id).is_none_or(|(page, rects)| page < d.n() && rects.iter().any(|r| d.line_seen(page, r)))
    }

    fn aloud_show(&mut self) {
        let Some(id) = self.aloud.doc() else { return };
        let mark = self.aloud.mark(id);
        if let (Some((page, rects)), Some(d)) = (mark, self.docs.iter_mut().find(|d| d.id == id)) {
            d.show_line(page, &rects);
        }
    }

    /// Takes the text of the page that is waited for, once it is there. Pages without any are passed over.
    fn aloud_page(&mut self) {
        let mut follow = false;
        while let Some(What::Page(p)) = &mut self.aloud.what {
            if p.text.is_some() {
                break;
            }
            let Some(d) = self.docs.iter_mut().find(|d| d.id == p.id) else { return self.aloud.end() };
            let Some(text) = d.texts.get(&p.page).cloned() else {
                if d.text_pending.insert(p.page) {
                    let _ = self.req.send(Req::Text { id: p.id, page: p.page });
                }
                return;
            };
            let lines = page_sentences(&text.chars, &text.boxes);
            // Nothing after the selection's start: the next page.
            let past = !p.last && p.from > 0 && lines.last().is_some_and(|l| l.to <= p.from);
            if lines.is_empty() || past {
                let to = if p.last { p.page.checked_sub(1) } else { Some(p.page + 1).filter(|n| *n < d.n()) };
                if let Some(to) = to {
                    (p.page, p.from) = (to, 0);
                    continue;
                }
                // Between empty pages and the end of the document.
                if p.spoke {
                    return self.aloud.end();
                }
                if let Some(r) = &mut self.aloud.reader {
                    r.stop();
                    r.lines = Default::default();
                }
                p.text = Some(text);
                self.aloud.note = Some(tr(NO_TEXT).into());
                return;
            }
            let at = if p.last { lines.len() - 1 } else { at_letter(&lines, p.from) };
            // A page with a few words can't tell its language. Then it's that of the page before.
            let lang = language(&text.chars);
            p.text = Some(text);
            p.spoke = true;
            let quiet = p.quiet;
            self.aloud.read(lines, at, lang, quiet, &self.settings);
            follow = true;
        }
        if follow {
            self.aloud_show();
        }
    }

    /// `seen`: the sentence before was on the screen, so the page follows.
    fn aloud_turn(&mut self, turn: Option<Turn>, seen: bool) {
        let quiet = !self.aloud.playing();
        match turn {
            Some(Turn::Moved) if seen => self.aloud_show(),
            Some(Turn::Failed) => self.aloud.note = Some(tr(NOT_SAID).into()),
            Some(t @ (Turn::End | Turn::Before)) => match &mut self.aloud.what {
                Some(What::Page(p)) => {
                    let n = self.docs.iter().find(|d| d.id == p.id).map_or(0, DocView::n);
                    let to = if t == Turn::End { Some(p.page + 1).filter(|to| *to < n) } else { p.page.checked_sub(1) };
                    match to {
                        Some(page) => {
                            *p = Page { id: p.id, page, from: 0, last: t == Turn::Before, quiet, text: None, spoke: true };
                            if let Some(r) = &mut self.aloud.reader {
                                r.stop();
                            }
                            self.aloud_page();
                        }
                        // The end of the document. Before its beginning, the first sentence begins again.
                        None if t == Turn::End => self.aloud.end(),
                        None => {}
                    }
                }
                Some(What::Chapter(_)) => {
                    if let Some(r) = &mut self.aloud.reader {
                        r.stop();
                    }
                    self.tell_book(json!({"more": if t == Turn::End { 1 } else { -1 }, "quiet": quiet}));
                }
                None => {}
            },
            _ => {}
        }
    }

    /// Before each picture of the window, and while it is minimized.
    pub(super) fn aloud_poll(&mut self, ctx: &egui::Context) {
        self.aloud_books(ctx);
        if self.aloud.what.is_none() {
            return;
        }
        // The Books page lies over the PDF and its bar.
        if self.books_open && self.aloud.doc().is_some() {
            if let Some(r) = &mut self.aloud.reader {
                r.pause();
            }
            return;
        }
        self.aloud_page();
        let chosen = self.aloud.chosen(&self.settings).map(String::from);
        let seen = self.aloud_seen();
        let turn = self.aloud.reader.as_mut().and_then(|r| r.poll(chosen.as_deref()));
        if turn.is_some() {
            self.aloud_turn(turn, seen);
            if matches!(self.aloud.what, Some(What::Chapter(_))) && matches!(turn, Some(Turn::Moved | Turn::Failed)) {
                self.tell_book(self.aloud_now());
            }
        }
    }

    // ---- books

    fn tell_book(&self, v: Value) {
        if let Some(b) = &self.books {
            b.tell(&self.aloud_news(v));
        }
    }

    pub(super) fn aloud_news(&self, mut v: Value) -> Value {
        v["type"] = "aloud".into();
        if let Some(What::Chapter(c)) = &self.aloud.what {
            v["run"] = c.run.into();
        }
        v
    }

    /// What the page shows: the sentence, and what can be chosen.
    pub(super) fn aloud_now(&self) -> Value {
        let (Some(What::Chapter(c)), Some(r)) = (&self.aloud.what, &self.aloud.reader) else { return json!({"state": "off"}) };
        let place = |i: usize| c.places.get(i).copied();
        let state = match r.state {
            State::Playing => "playing",
            State::Paused | State::Stopped => "paused",
        };
        let voice = r.voice(self.aloud.chosen(&self.settings)).map(|v| v.name.clone());
        let voices: Vec<&str> = r.fitting().into_iter().map(|v| v.name.as_str()).collect();
        json!({
            "state": state, "from": self.aloud.line().and_then(|l| place(l.from)), "to": self.aloud.line().and_then(|l| place(l.to)),
            "voice": voice, "voices": voices, "speed": r.speed, "speeds": SPEEDS, "note": self.aloud.note, "voiceless": self.aloud.voiceless,
        })
    }

    /// What the page with the book asks for.
    fn aloud_books(&mut self, ctx: &egui::Context) {
        let asked = self.books.as_mut().map(Books::aloud).unwrap_or_default();
        for v in asked {
            match v["act"].as_str().unwrap_or_default() {
                "read" => self.aloud_chapter(ctx, &v),
                "toggle" => self.aloud_ask(ctx, Ask::Start),
                "step" => self.aloud_ask(ctx, Ask::Step(if v["by"].as_i64() == Some(-1) { -1 } else { 1 })),
                "speed" => {
                    if let Some(s) = v["speed"].as_f64().map(|s| s as f32).filter(|s| SPEEDS.contains(s)) {
                        self.aloud_ask(ctx, Ask::Speed(s));
                    }
                }
                "voice" => {
                    let name = v["voice"].as_str().unwrap_or_default();
                    if self.aloud.reader.as_ref().is_some_and(|r| r.voices.iter().any(|v| v.name == name)) {
                        self.aloud_ask(ctx, Ask::Voice(name.into()));
                    }
                }
                "windows" => settings::open_url(VOICES),
                // The page knows, and may have begun again already.
                "stop" if matches!(self.aloud.what, Some(What::Chapter(_))) => {
                    self.aloud.end();
                    continue;
                }
                _ => continue,
            }
            self.tell_book(self.aloud_now());
        }
        // The page went away with the book: it was started again, say.
        if matches!(self.aloud.what, Some(What::Chapter(_))) && self.books.as_ref().is_none_or(|b| !b.running()) {
            self.aloud.end();
        }
    }

    /// `text`: the chapter; `breaks`: where paragraphs start; `at`: where to begin, in JavaScript's letters.
    pub(super) fn aloud_chapter(&mut self, ctx: &egui::Context, v: &Value) {
        let (chars, places) = letters(v["text"].as_str().unwrap_or_default());
        let breaks: HashSet<u32> = v["breaks"].as_array().into_iter().flatten().filter_map(|b| Some(b.as_u64()? as u32)).collect();
        let lines = aloud::sentences(&chars, |i| breaks.contains(&places[i]));
        let from = places.partition_point(|p| u64::from(*p) < v["at"].as_u64().unwrap_or(0));
        let last = v["last"] == true;
        let past = !last && lines.last().is_some_and(|l| l.to <= from);
        if v["first"] == true {
            self.aloud.end();
            self.reader(ctx).lang.clear();
        }
        self.reader(ctx);
        self.aloud.what = Some(What::Chapter(Chapter { places, run: v["run"].as_u64().unwrap_or(0) }));
        if lines.is_empty() || past {
            // A picture, say.
            if let Some(r) = &mut self.aloud.reader {
                (r.lines, r.at) = (Default::default(), 0);
            }
            return self.tell_book(json!({"more": if last { -1 } else { 1 }, "quiet": v["quiet"] == true}));
        }
        let at = if last { lines.len() - 1 } else { at_letter(&lines, from) };
        // What the book says of itself is a guess at times; its letters are not.
        let own = v["lang"].as_str().filter(|l| !l.is_empty() && l.len() < 20);
        let told = language(&chars);
        let lang = match (own, told) {
            (Some(o), Some(t)) if aloud::base(o).eq_ignore_ascii_case(t) => Some(o),
            (own, told) => told.or(own),
        };
        self.aloud.read(lines, at, lang, v["quiet"] == true, &self.settings);
    }

    // ---- the bar and the mark

    /// The bar is there as long as something is read or paused.
    pub(super) fn aloud_bar_open(&self) -> bool {
        self.aloud.doc().is_some() && self.present.is_none() && !self.books_open
    }

    pub(super) fn aloud_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(r) = &self.aloud.reader else { return };
        let other = self.docs.iter().find(|d| Some(d.id) == self.aloud.doc()).filter(|d| self.docs.get(self.active).is_none_or(|a| a.id != d.id));
        let (mut asked, mut front) = (Vec::new(), None);
        let mut ask = |a: Ask| asked.push(Action::Aloud(a));
        let playing = self.aloud.playing();
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_2;
            let can = !r.lines.is_empty() && !self.aloud.voiceless;
            if theme::icon_button(ui, Icon::Before, tr("Previous sentence"), can, false).clicked() && can {
                ask(Ask::Step(-1));
            }
            let (icon, tip) = if playing { (Icon::Pause, tr("Pause")) } else { (Icon::Play, tr("Go on reading aloud")) };
            // For the document it reads, whichever is in front.
            if theme::icon_button(ui, icon, &with_key(tip, "Ctrl+Shift+U"), can, false).clicked() && can {
                front = other.and_then(|o| self.docs.iter().position(|d| d.id == o.id)).map(Action::Activate);
                ask(Ask::Start);
            }
            if theme::icon_button(ui, Icon::After, tr("Next sentence"), can, false).clicked() && can {
                ask(Ask::Step(1));
            }
            let plain = |text: String| egui::Button::new(RichText::new(text).font(theme::label()).color(INK)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE);
            let speed = ui.add(plain(speed_name(r.speed))).on_hover_text(tr("Speed||of reading aloud")).accessible_name(format!("{} {}", tr("Speed||of reading aloud"), speed_name(r.speed)));
            egui::Popup::menu(&speed).show(|ui| {
                ui.set_min_width(90.0);
                for s in SPEEDS {
                    let text = RichText::new(speed_name(s)).font(theme::body()).color(if s == r.speed { ACCENT_BRIGHT } else { INK });
                    if ui.button(text).clicked() {
                        ask(Ask::Speed(s));
                    }
                }
            });
            if let Some(now) = r.voice(self.aloud.chosen(&self.settings)) {
                let voice = ui.add(plain(short(&now.name).into())).on_hover_text(tr("Voice||that reads aloud")).accessible_name(format!("{}: {}", tr("Voice||that reads aloud"), short(&now.name)));
                egui::Popup::menu(&voice).show(|ui| {
                    ui.set_min_width(200.0);
                    for v in r.fitting() {
                        let text = RichText::new(format!("{} ({})", short(&v.name), v.lang)).font(theme::body()).color(if v.name == now.name { ACCENT_BRIGHT } else { INK });
                        if ui.button(text).clicked() {
                            ask(Ask::Voice(v.name.clone()));
                        }
                    }
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::icon_button(ui, Icon::Close, tr("Stop reading aloud"), true, false).clicked() {
                    ask(Ask::Stop);
                }
                if self.aloud.voiceless && ui.button(RichText::new(tr("Windows' settings")).font(theme::label())).clicked() {
                    settings::open_url(VOICES);
                }
                let waiting = matches!(&self.aloud.what, Some(What::Page(p)) if p.text.is_none());
                let text = match (&self.aloud.note, other) {
                    (Some(n), _) => n.clone(),
                    (None, Some(d)) => d.title.clone(),
                    (None, None) if waiting => tr("Looking for text on the page").into(),
                    _ => self.aloud.line().map(|l| l.text.clone()).unwrap_or_default(),
                };
                let color = if self.aloud.note.is_some() { INK } else { INK_MUTED };
                let galley = elided(ui, &text, theme::body(), color, (ui.available_width() - SPACE_4).max(0.0));
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), if other.is_none() { Sense::click() } else { Sense::hover() });
                ui.painter().galley(pos2(rect.min.x + SPACE_2, rect.center().y - galley.size().y / 2.0), galley, color);
                // The sentence is heard already, and it may be what is being cut out.
                let read = self.aloud.note.is_none() && other.is_none() && !waiting;
                let name = if read { tr("Show what is read") } else { &text };
                resp.widget_info(|| egui::WidgetInfo::labeled(if other.is_none() { egui::Role::Button } else { egui::Role::Label }, true, name));
                if self.aloud.note.is_some() {
                    voice::loud(&resp, egui::accesskit::Live::Assertive);
                }
                voice::ring(ui, &resp, rect, RADIUS_MD);
                let resp = if self.aloud.note.is_some() { resp.on_hover_text(&text) } else { resp };
                if resp.clicked() {
                    ask(Ask::Show);
                }
            });
        });
        actions.extend(front);
        actions.extend(asked);
    }
}

/// Where Windows lets you add voices.
const VOICES: &str = "ms-settings:speech";

fn speed_name(s: f32) -> String {
    format!("{s}×")
}

/// "Microsoft Hedda" is Hedda.
fn short(name: &str) -> &str {
    name.strip_prefix("Microsoft ").unwrap_or(name)
}

/// The letters of a text, and where each is in JavaScript's count, with its end.
fn letters(text: &str) -> (Vec<char>, Vec<u32>) {
    let (mut chars, mut places, mut at) = (Vec::new(), Vec::new(), 0);
    for c in text.chars() {
        chars.push(c);
        places.push(at);
        at += c.len_utf16() as u32;
    }
    places.push(at);
    (chars, places)
}

/// Marks the sentence that is read, on the pages in view.
pub fn paint(aloud: &Aloud, id: DocId, vis: &[(u32, Rect)], painter: &egui::Painter, scale: f32) {
    let Some((page, rects)) = aloud.mark(id) else { return };
    let Some((_, at)) = vis.iter().find(|v| v.0 == page) else { return };
    for r in rects {
        let r = Rect::from_min_max(at.min + vec2(r[0], r[1]) * scale, at.min + vec2(r[2], r[3]) * scale);
        painter.rect_filled(r, 2, Color32::from_rgba_unmultiplied(167, 139, 250, 60));
        painter.hline(r.x_range(), r.max.y + 1.5, Stroke::new(2.0, ACCENT));
    }
}
