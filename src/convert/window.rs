//! The "Convert files" window, and the processes behind it.

use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
};

use eframe::egui::{self, Align2, CornerRadius, Id, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use super::{
    free,
    kinds::{self, GROUPS, Kind, WRITES},
    part,
};
use crate::{
    settings,
    theme::{self, *},
    unsaved, voice,
    words::{self, count, fill, tr},
};

#[derive(Clone, PartialEq)]
enum State {
    Waiting,
    Working(f32),
    /// With what isn't in it, if something is missing.
    Made(PathBuf, String),
    /// It has a password. What is typed so far, and whether one was wrong.
    Locked(String, bool),
    Failed(String),
}

struct File {
    path: PathBuf,
    name: String,
    state: State,
}

enum News {
    Step(f32),
    Note(String),
    Made(PathBuf),
    /// Why, and whether the problem log hears of it.
    Failed(String, bool),
}

/// The conversion that is running.
struct Job {
    /// Which files it is about: one, or all the pictures that become one.
    files: Vec<usize>,
    id: u64,
    to: PathBuf,
    /// With a password.
    tried: bool,
    /// What it said that isn't in the new file.
    notes: Vec<String>,
    child: Arc<Mutex<Option<Child>>>,
}

pub struct Window {
    pub open: bool,
    files: Vec<File>,
    to: &'static str,
    paper: usize,
    /// Pictures become one PDF or comic.
    together: bool,
    /// Where results go. None: beside each file.
    folder: Option<PathBuf>,
    /// "Convert" was pressed and not everything is done.
    going: bool,
    job: Option<Job>,
    news: (Sender<(u64, News)>, Receiver<(u64, News)>),
    jobs: u64,
    /// How many are made since the last message about it.
    made: usize,
}

const PAPERS: [(&str, &str); 3] = [("A4", ""), ("A5", "--a5"), ("Letter", "--letter")];

impl Default for Window {
    fn default() -> Self {
        Self { open: false, files: Vec::new(), to: "pdf", paper: 0, together: true, folder: None, going: false, job: None, news: channel(), jobs: 0, made: 0 }
    }
}

impl Window {
    /// Closed and empty. Tests can start it open: `SHORUI_CONVERT` has the files, with "|" between
    /// them, and `SHORUI_CONVERT_TO` starts converting.
    pub fn start_with() -> Self {
        let mut w = Self::default();
        if cfg!(debug_assertions) && let Ok(files) = std::env::var("SHORUI_CONVERT") {
            w.show(files.split('|').map(PathBuf::from).collect());
            if let Some(t) = std::env::var("SHORUI_CONVERT_TO").ok().and_then(|t| WRITES.iter().find(|w| w.0 == t)) {
                (w.to, w.going) = (t.0, true);
            }
        }
        w
    }

    /// Opens the window with these files in it. What was there and is done goes.
    pub fn show(&mut self, files: Vec<PathBuf>) {
        // A job knows its files by their numbers, so they stay while one is running.
        if !self.busy() && !self.open {
            self.files.clear();
        }
        self.open = true;
        for path in files {
            let path = std::path::absolute(&path).unwrap_or(path);
            if kinds::of(&path).is_none() || self.files.iter().any(|f| f.path == path) || self.files.len() >= 2000 {
                continue;
            }
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.files.push(File { path, name, state: State::Waiting });
        }
        // What people most likely want from this.
        if !self.busy() && !self.files.iter().any(|f| kinds::can(&f.path, self.to)) {
            self.to = ["epub", "pdf"].into_iter().find(|t| self.files.iter().any(|f| kinds::can(&f.path, t))).unwrap_or("pdf");
        }
    }

    /// Something is being converted. One file whose password was typed runs without `going`.
    fn busy(&self) -> bool {
        self.going || self.job.is_some()
    }

    fn pictures(&self) -> Vec<usize> {
        self.files.iter().enumerate().filter(|(_, f)| f.state == State::Waiting && matches!(kinds::of(&f.path), Some((_, Kind::Picture)))).map(|f| f.0).collect()
    }

    fn can_join(&self) -> bool {
        matches!(self.to, "pdf" | "cbz") && self.pictures().len() > 1
    }

    /// Starts the next one, if there is one.
    fn next(&mut self, ctx: &egui::Context) {
        let ready = |f: &File| f.state == State::Waiting && kinds::can(&f.path, self.to);
        let Some(first) = self.files.iter().position(ready) else {
            self.going = false;
            return;
        };
        let pictures = self.pictures();
        let files = if self.together && self.can_join() && pictures.contains(&first) { pictures } else { vec![first] };
        self.start(ctx, files, "");
    }

    fn start(&mut self, ctx: &egui::Context, files: Vec<usize>, password: &str) {
        let from: Vec<_> = files.iter().map(|i| self.files[*i].path.clone()).collect();
        if from.iter().any(|f| unsaved::held(f)) {
            for i in files {
                self.files[i].state = State::Failed(tr(unsaved::WHY).into());
            }
            return ctx.request_repaint();
        }
        let dir = self.folder.clone().or_else(|| from[0].parent().map(Path::to_path_buf)).unwrap_or_default();
        let name = from[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = name.strip_suffix(".fb2.zip").or(name.rsplit_once('.').map(|n| n.0)).unwrap_or(&name);
        let to = free(&dir.join(format!("{stem}.{}", self.to)));
        for i in &files {
            self.files[*i].state = State::Working(0.0);
        }
        self.jobs += 1;
        let id = self.jobs;
        let child = Arc::new(Mutex::new(None));
        let temp = std::env::temp_dir().join(format!("{TEMP}{}-{id}", std::process::id()));
        match begin(&from, &to, PAPERS[self.paper].1, password, &temp) {
            Ok(mut c) => {
                let out = c.stdout.take();
                *child.lock().unwrap() = Some(c);
                let (tell, ctx, child) = (self.news.0.clone(), ctx.clone(), child.clone());
                std::thread::spawn(move || {
                    let mut last = None;
                    for line in out.into_iter().flat_map(|o| BufReader::new(o).lines()).map_while(Result::ok) {
                        let news = match line.split_once(' ') {
                            Some(("step", v)) => News::Step(v.parse().unwrap_or(0.0)),
                            Some(("note", what)) => News::Note(what.into()),
                            Some(("made", p)) => News::Made(p.into()),
                            Some(("failed", why)) => News::Failed(why.into(), true),
                            Some(("refused", why)) => News::Failed(why.into(), false),
                            _ => continue,
                        };
                        if let News::Step(_) | News::Note(_) = news {
                            let _ = tell.send((id, news));
                            ctx.request_repaint();
                        } else {
                            last = Some(news);
                        }
                    }
                    if let Some(mut c) = child.lock().unwrap().take() {
                        let _ = c.wait();
                    }
                    // No last word: the file brought it down.
                    let last = last.unwrap_or(News::Failed(tr("This file is damaged, or too much for Shorui.").into(), true));
                    let _ = tell.send((id, last));
                    ctx.request_repaint();
                    // If it was stopped, its browser holds on to this for some seconds.
                    for _ in 0..30 {
                        if std::fs::remove_dir_all(&temp).is_ok() || !temp.exists() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                });
            }
            Err(e) => {
                // Without its number: one of them only comes when hundreds of pictures go into one file.
                shorui_problems::note(shorui_problems::Problem::ConvertStart, shorui_problems::Detail::None);
                let _ = self.news.0.send((id, News::Failed(fill("The conversion didn't start: {why}", &[("why", &e)]), false)));
                ctx.request_repaint();
            }
        }
        self.job = Some(Job { files, id, to, tried: !password.is_empty(), notes: Vec::new(), child });
    }

    /// Ends the conversion that is running. Also for when Shorui closes.
    pub fn stop(&mut self) {
        self.going = false;
        let Some(job) = self.job.take() else { return };
        if let Some(mut c) = job.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        clear(&job.to);
        for i in job.files {
            self.files[i].state = State::Waiting;
        }
    }

    /// Once per frame, also while the window is closed. Says something when all are done.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<String> {
        while let Ok((id, news)) = self.news.1.try_recv() {
            let Some(job) = self.job.as_mut().filter(|j| j.id == id) else { continue };
            let state = match news {
                News::Step(v) => State::Working(v),
                News::Note(what) => {
                    job.notes.push(what);
                    continue;
                }
                News::Made(p) => State::Made(p, job.notes.join(". ")),
                News::Failed(why, _) if why == "password" => State::Locked(String::new(), job.tried),
                News::Failed(why, problem) => {
                    if problem {
                        shorui_problems::note(shorui_problems::Problem::Convert, shorui_problems::Detail::None);
                    }
                    clear(&job.to);
                    State::Failed(why)
                }
            };
            for i in &job.files {
                self.files[*i].state = state.clone();
            }
            if !matches!(state, State::Working(_)) {
                self.made += usize::from(matches!(state, State::Made(..)));
                self.job = None;
            }
        }
        if self.going && self.job.is_none() {
            self.next(ctx);
            if !self.going && !self.open {
                let made = std::mem::take(&mut self.made);
                let bad = self.files.iter().filter(|f| matches!(f.state, State::Failed(_) | State::Locked(..))).count();
                let less = self.files.iter().any(|f| matches!(&f.state, State::Made(_, less) if !less.is_empty()));
                return Some(match bad {
                    0 if less => count("{n} files converted. Something was left out: Ctrl+E shows what.", made, &[]),
                    0 => count("{n} files converted.", made, &[]),
                    _ => count("{n} files converted, {bad} not. Ctrl+E shows why.", made, &[("bad", &bad)]),
                });
            }
        }
        None
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            self.show(dropped);
        }
        let primary = |text: &str| egui::Button::new(RichText::new(text).font(theme::label()).color(ON_ACCENT)).fill(ACCENT);
        let plain = |text: &str| egui::Button::new(RichText::new(text).font(theme::label()));
        let screen = ctx.content_rect();
        let wide = (screen.width() - 80.0).clamp(400.0, 600.0);
        let mut close = false;
        let modal = egui::Modal::new(Id::unique("convert")).frame(theme::modal_frame()).show(ctx, |ui| {
            ui.set_width(wide);
            ui.spacing_mut().item_spacing.y = SPACE_2;
            voice::cover(ui, tr("Convert files"));
            ui.horizontal(|ui| {
                voice::title(ui, tr("Convert files"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !self.files.is_empty() && ui.add(plain(tr("Add files"))).clicked() {
                        self.ask();
                    }
                });
            });
            ui.add_space(SPACE_1);
            if self.files.is_empty() {
                self.nothing(ui);
            } else {
                let most = (screen.height() - 470.0).clamp(54.0, 320.0);
                egui::ScrollArea::vertical().max_height(most).auto_shrink([false, true]).show(ui, |ui| self.list(ui));
            }
            ui.add_space(SPACE_2);
            self.targets(ui);
            ui.add_space(SPACE_3);
            ui.horizontal(|ui| {
                if self.busy() {
                    if ui.add(plain(tr("Stop"))).clicked() {
                        self.stop();
                    }
                } else {
                    let n = self.files.iter().filter(|f| f.state == State::Waiting && kinds::can(&f.path, self.to)).count();
                    let text = if n > 1 { count("Convert {n} files", n, &[]) } else { tr("Convert").into() };
                    if ui.add_enabled(n > 0, primary(&text)).clicked() {
                        (self.going, self.made) = (true, 0);
                        ctx.request_repaint();
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close |= ui.add(plain(if self.busy() { tr("Hide||button, the work goes on") } else { tr("Close") })).clicked();
                });
            });
        });
        if close || modal.should_close() {
            self.open = false;
        }
    }

    fn ask(&mut self) {
        let all: Vec<_> = kinds::READS.iter().map(|r| r.0).chain(["zip"]).collect();
        if let Some(files) = rfd::FileDialog::new().add_filter(tr("Documents, books and pictures"), &all).pick_files() {
            self.show(files);
        }
    }

    fn nothing(&mut self, ui: &mut Ui) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 120.0), Sense::click());
        let line = Stroke::new(1.0, if resp.hovered() || resp.has_focus() { ACCENT_BRIGHT } else { LINE_STRONG });
        let kinds = tr("PDFs, ebooks, Word, Excel, PowerPoint, web pages, text, pictures");
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {kinds}", tr("Drop files here, or click to choose"))));
        ui.painter().rect(rect, CornerRadius::same(RADIUS_MD), BG_100, line, StrokeKind::Inside);
        ui.painter().text(rect.center() - vec2(0.0, 11.0), Align2::CENTER_CENTER, tr("Drop files here, or click to choose"), theme::body(), INK);
        let mut job = egui::text::LayoutJob::simple(kinds.into(), theme::caption(), INK_MUTED, rect.width() - 2.0 * SPACE_3);
        job.halign = egui::Align::Center;
        ui.painter().galley(rect.center() + vec2(0.0, 5.0), ui.painter().layout_job(job), INK_MUTED);
        if resp.clicked() {
            self.ask();
        }
    }

    fn list(&mut self, ui: &mut Ui) {
        let (mut gone, mut unlock) = (None, None);
        ui.spacing_mut().item_spacing.y = SPACE_1;
        for (i, f) in self.files.iter_mut().enumerate() {
            let tall = match f.state {
                State::Locked(..) => 74.0,
                State::Failed(_) => 62.0,
                State::Made(_, ref less) if !less.is_empty() => 62.0,
                _ => 40.0,
            };
            let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), tall), Sense::hover());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let what = match &f.state {
                State::Waiting if !kinds::can(&f.path, self.to) => not_to(self.to),
                State::Waiting | State::Locked(..) => String::new(),
                State::Working(v) => format!("{:.0}%", *v * 100.0),
                State::Made(_, less) => [tr("Done"), less].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join(", "),
                State::Failed(why) => why.clone(),
            };
            row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, if what.is_empty() { f.name.clone() } else { format!("{}, {what}", f.name) }));
            if matches!(f.state, State::Made(..) | State::Failed(_)) {
                voice::loud(&row, egui::accesskit::Live::Polite);
            }
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_MD), BG_100);
            let mid = rect.min.y + 20.0;
            let mut right = rect.max.x - SPACE_2;
            let busy = matches!(f.state, State::Working(_));
            if !busy {
                let x = Rect::from_center_size(pos2(right - 10.0, mid), vec2(24.0, 24.0));
                let resp = ui.interact(x, Id::unique(("convert-x", i)), Sense::click()).on_hover_text(tr("Take off the list"));
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {}", tr("Take off the list"), f.name)));
                voice::ring(ui, &resp, x, RADIUS_SM);
                theme::paint_icon(ui.painter(), x.center(), Icon::Close, if resp.hovered() { INK } else { INK_MUTED });
                if resp.clicked() {
                    gone = Some(i);
                }
                right = x.min.x - SPACE_2;
            }
            let mut note = |ui: &Ui, text: &str, color| {
                let r = ui.painter().text(pos2(right, mid), Align2::RIGHT_CENTER, text, theme::caption(), color);
                right = r.min.x - SPACE_3;
            };
            match &mut f.state {
                State::Waiting if !kinds::can(&f.path, self.to) => {
                    note(ui, &not_to(self.to), INK_MUTED);
                }
                State::Waiting => {}
                State::Working(v) => {
                    note(ui, &format!("{:.0}%", *v * 100.0), INK_MUTED);
                    let v = ui.ctx().animate_value_with_time(Id::unique(("convert-bar", &f.path)), *v, 0.25);
                    let bar = Rect::from_min_max(pos2(rect.min.x + 4.0, rect.max.y - 3.0), pos2(rect.max.x - 4.0, rect.max.y - 1.0));
                    ui.painter().rect_filled(bar, 1, LINE);
                    ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * v, 2.0)), 1, ACCENT_BRIGHT);
                }
                State::Made(p, less) => {
                    if !less.is_empty() {
                        let row = Rect::from_min_max(pos2(rect.min.x, rect.min.y + 34.0), rect.max);
                        let g = cut(ui, less, theme::caption(), INK_MUTED, rect.width() - 2.0 * SPACE_3);
                        ui.painter().galley(pos2(rect.min.x + SPACE_3, rect.min.y + 36.0), g, INK_MUTED);
                        ui.interact(row, Id::unique(("convert-less", i)), Sense::hover()).on_hover_text(less.as_str());
                    }
                    let wide = width(ui, tr("Show in folder"), theme::label()).max(88.0) + 8.0;
                    let show = Rect::from_min_max(pos2(right - wide, mid - 13.0), pos2(right, mid + 13.0));
                    let resp = ui.interact(show, Id::unique(("convert-show", i)), Sense::click()).on_hover_text(p.display().to_string());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {}", tr("Show in folder"), f.name)));
                    voice::ring(ui, &resp, show, RADIUS_SM);
                    ui.painter().text(show.right_center(), Align2::RIGHT_CENTER, tr("Show in folder"), theme::label(), if resp.hovered() { INK } else { ACCENT_BRIGHT });
                    if resp.clicked() {
                        settings::show_in_folder(p);
                    }
                    right = show.min.x - SPACE_3;
                }
                State::Locked(text, wrong) => {
                    let hint = if *wrong { tr("Not that one. Try again") } else { tr("This PDF has a password") };
                    let wide = (width(ui, hint, theme::body()) + 20.0).clamp(230.0, rect.width() - 2.0 * SPACE_3);
                    let field = Rect::from_min_size(pos2(rect.min.x + SPACE_3, rect.min.y + 36.0), vec2(wide, 24.0));
                    let resp = ui.put(field, egui::TextEdit::singleline(text).password(true).hint_text(hint).font(theme::body())).accessible_name(format!("{}: {hint}", f.name));
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !text.is_empty() && self.job.is_none() {
                        unlock = Some((i, std::mem::take(text)));
                    }
                }
                State::Failed(why) => {
                    let g = cut(ui, why, theme::caption(), DANGER, rect.width() - 2.0 * SPACE_3);
                    ui.painter().galley(pos2(rect.min.x + SPACE_3, rect.min.y + 36.0), g, DANGER);
                    ui.interact(rect, Id::unique(("convert-why", i)), Sense::hover()).on_hover_text(why.as_str());
                }
            }
            let g = cut(ui, &f.name, theme::body(), INK, right - rect.min.x - SPACE_3);
            ui.painter().galley(pos2(rect.min.x + SPACE_3, mid - g.size().y / 2.0), g, INK);
        }
        if let Some((i, password)) = unlock {
            self.start(ui.ctx(), vec![i], &password);
        }
        // Numbers in a running job would point to the wrong files.
        if let Some(i) = gone.filter(|_| self.job.is_none()) {
            self.files.remove(i);
        }
    }

    fn targets(&mut self, ui: &mut Ui) {
        ui.add_enabled_ui(!self.busy(), |ui| {
            for (group, range) in GROUPS {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    side(ui, tr(group));
                    for (end, name, what) in &WRITES[range] {
                        let fits = self.files.is_empty() || self.files.iter().any(|f| kinds::can(&f.path, end));
                        let on = self.to == *end;
                        let text = RichText::new(tr(name)).font(theme::label());
                        let button = if on { egui::Button::new(text.color(ON_ACCENT)).fill(ACCENT) } else { egui::Button::new(text) };
                        let resp = ui.add_enabled(fits, button);
                        voice::chosen(&resp, on);
                        if resp.on_hover_text(tr(what)).on_disabled_hover_text(tr("Not from these files")).clicked() && !on {
                            self.to = end;
                            // The same files again, as something else.
                            for f in &mut self.files {
                                f.state = State::Waiting;
                            }
                        }
                    }
                });
            }
            let what = WRITES.iter().find(|w| w.0 == self.to).map_or("", |w| tr(w.2));
            // Pages of a PDF become pictures as they are. The rest is set anew.
            let anew = |f: &File| match kinds::of(&f.path) {
                Some((_, Kind::Office | Kind::Slides)) => true,
                Some((_, Kind::Pdf)) => !matches!(self.to, "cbz" | "jpg" | "png" | "txt" | "csv"),
                _ => false,
            };
            let simpler = self.files.iter().any(|f| kinds::can(&f.path, self.to) && anew(f));
            let what = if simpler { fill("{what}. Keeps text and pictures, not the exact layout||what: For Kindles, old ones too", &[("what", &what)]) } else { what.into() };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                side(ui, "");
                ui.add(egui::Label::new(RichText::new(what).font(theme::caption()).color(INK_MUTED)).wrap());
            });
            ui.add_space(SPACE_1);
            let row = |ui: &mut Ui| ui.spacing_mut().item_spacing.x = SPACE_3;
            let printed = |f: &File| !matches!(kinds::of(&f.path), Some((_, Kind::Picture | Kind::Comic)));
            if self.to == "pdf" && self.files.iter().any(printed) {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    side(ui, tr("Paper||size of the pages of a PDF: A4, A5, Letter"));
                    row(ui);
                    for (i, (name, _)) in PAPERS.iter().enumerate() {
                        ui.radio_value(&mut self.paper, i, RichText::new(*name).font(theme::body()));
                    }
                });
            }
            if self.can_join() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    side(ui, "");
                    ui.checkbox(&mut self.together, RichText::new(tr("Put all pictures into one file")).font(theme::body()));
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                side(ui, tr("Save||followed by: beside the original / in another folder"));
                row(ui);
                if ui.radio(self.folder.is_none(), RichText::new(tr("beside the original||follows: Save")).font(theme::body())).clicked() {
                    self.folder = None;
                }
                let name = self.folder.as_ref().map(|f| f.file_name().map_or(f.display().to_string(), |n| n.to_string_lossy().into_owned()));
                let text = name.map_or(tr("in another folder||follows: Save").into(), |n| fill("in {folder}||follows: Save", &[("folder", &n.chars().take(30).collect::<String>())]));
                if ui.radio(self.folder.is_some(), RichText::new(text).font(theme::body())).clicked() {
                    self.folder = rfd::FileDialog::new().pick_folder().or(self.folder.take());
                }
            });
        });
    }
}

fn not_to(to: &str) -> String {
    let name = WRITES.iter().find(|w| w.0 == to).map_or("", |w| tr(w.1));
    fill("Not to {kind}||what a file can't become: Not to PDF", &[("kind", &name)])
}

fn width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    ui.painter().layout_no_wrap(text.into(), font, INK).size().x
}

/// Words on the left, all with the room the longest one needs.
fn side(ui: &mut Ui, text: &str) {
    let all = GROUPS.map(|g| tr(g.0)).into_iter().chain([tr("Paper||size of the pages of a PDF: A4, A5, Letter"), tr("Save||followed by: beside the original / in another folder")]);
    let wide = all.map(|t| width(ui, t, theme::label()) + 6.0).fold(62.0, f32::max);
    let (rect, _) = ui.allocate_exact_size(vec2(wide, 28.0), Sense::hover());
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, text, theme::label(), INK_MUTED);
    voice::words(ui, rect, text);
}

/// Takes away half of a result. The name was free before, so it is ours.
fn clear(to: &Path) {
    let half = part(to);
    let _ = if half.is_dir() { std::fs::remove_dir_all(&half) } else { std::fs::remove_file(&half) };
}

fn cut(ui: &Ui, text: &str, font: egui::FontId, color: egui::Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(20.0));
    ui.painter().layout_job(job)
}

/// What a conversion needs on the way lies in a folder of its own with this name, in Windows' one.
const TEMP: &str = "shorui-convert-";

fn begin(from: &[PathBuf], to: &Path, paper: &str, password: &str, temp: &Path) -> std::io::Result<Child> {
    use std::os::windows::process::CommandExt;
    const BELOW_NORMAL: u32 = 0x4000;
    // Left behind when Shorui was closed in the middle of it, or the PC went off.
    let old = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().starts_with(TEMP) && e.metadata().is_ok_and(|m| m.is_dir() && m.modified().is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > 86_400)));
    for e in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten().filter(old) {
        let _ = std::fs::remove_dir_all(e.path());
    }
    std::fs::create_dir_all(temp)?;
    let mut c = Command::new(std::env::current_exe()?);
    c.env("TEMP", temp).env("TMP", temp).arg("--convert").arg(format!("--lang={}", words::lang().tag())).args(Some(paper).filter(|p| !p.is_empty())).args(from).arg(to);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(BELOW_NORMAL);
    let mut c = shorui_problems::quietly(|| c.spawn())?;
    if let Some(mut i) = c.stdin.take() {
        let _ = writeln!(i, "{password}");
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file whose password was typed is converted while the window is closed, and opened again.
    #[test]
    fn a_job_keeps_its_files() {
        let mut w = Window::default();
        w.show(vec!["C:/made up/a.pdf".into(), "C:/made up/b.pdf".into()]);
        w.job = Some(Job { files: vec![1], id: 1, to: "C:/made up/b.txt".into(), tried: true, notes: Vec::new(), child: Default::default() });
        w.open = false;
        w.show(vec!["C:/made up/c.pdf".into()]);
        for news in [News::Step(0.5), News::Note("Something".into()), News::Made("C:/made up/b.txt".into())] {
            w.news.0.send((1, news)).unwrap();
        }
        w.poll(&egui::Context::default());
        assert_eq!(w.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["a.pdf", "b.pdf", "c.pdf"]);
        assert!(w.files[1].state == State::Made("C:/made up/b.txt".into(), "Something".into()) && w.files[0].state == State::Waiting);
        // Done, so the next time starts afresh.
        w.open = false;
        w.show(vec!["C:/made up/d.pdf".into()]);
        assert_eq!(w.files.len(), 1);
    }

    /// What is only marked, or redacted but not saved, is still in the file on the disk.
    #[test]
    fn a_file_with_unsaved_changes_is_not_converted() {
        let dir = std::env::temp_dir();
        let mut w = Window::default();
        w.show(vec![dir.join("shorui made up.PDF")]);
        w.to = "txt";
        let mut signs = unsaved::Signs::default();
        signs.set([dir.join("x").join("..").join("Shorui made up.pdf").as_path()].into_iter());
        w.going = true;
        w.poll(&egui::Context::default());
        assert!(w.job.is_none() && w.files[0].state == State::Failed(tr(unsaved::WHY).into()));
    }

    /// Longer languages, in a small window: what doesn't fit goes to the next line, nothing makes the window wider.
    #[test]
    fn longer_languages_fit() {
        for l in crate::words::Lang::ALL.into_iter().chain([crate::words::Lang::Long]) {
            crate::words::set(l);
            for size in [vec2(560.0, 600.0), vec2(1200.0, 800.0)] {
                for full in [false, true] {
                    let ctx = egui::Context::default();
                    theme::apply(&ctx);
                    let mut w = Window { open: true, ..Default::default() };
                    if full {
                        w.show(["a.pdf", "b.pdf", "c.docx", "d.png", "e.png", "f.txt"].map(|n| Path::new("C:/made up").join(n)).to_vec());
                        w.files[0].state = State::Locked(String::new(), true);
                        w.files[1].state = State::Failed(tr("This PDF is damaged.").repeat(5));
                        w.files[2].state = State::Made("C:/made up/c.pdf".into(), "Something".into());
                    }
                    for _ in 0..3 {
                        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() };
                        let mut out = ctx.run_ui(input, |ui| w.ui(ui.ctx()));
                        out.textures_delta.clear();
                    }
                    let used = ctx.memory(|m| m.area_rect(Id::unique("convert"))).unwrap();
                    let most = (size.x - 80.0).clamp(400.0, 600.0) + 2.0 * theme::modal_frame().total_margin().left + 1.0;
                    assert!(used.width() <= most && used.height() <= size.y, "{l:?} {size} {full}: {used:?}, at most {most} wide");
                }
            }
        }
    }
}
