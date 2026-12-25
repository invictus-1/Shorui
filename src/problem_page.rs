//! Settings › Problems: what went wrong lately, as a list for people and as a report to copy. Both hold only
//! Shorui's own words and a few numbers; see `shorui_problems`.

use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Ui, vec2};
use shorui_problems::{self as log, Detail, Keeper, Problem, Shown};

use crate::{
    theme::{self, *},
    voice,
    words::{count, fill, key, tr},
};

/// The page in place of the settings, and what it shows.
#[derive(Default)]
pub struct ProblemPage {
    pub open: bool,
    seen: Option<Seen>,
    /// What the last click did, until the list changes. Its key.
    said: &'static str,
}

/// What the log said a moment ago.
struct Seen {
    at: Instant,
    on: bool,
    keeper: Keeper,
    list: Vec<Shown>,
    report: String,
}

/// For Settings, above the button that leads here.
pub const SHORT: &str = key("What went wrong lately, without names of files or anything you typed. It stays on this PC.");
const ABOUT: &str = key("When something goes wrong, Shorui writes down what, when, and in which part of the app, so it's easier to fix. It never writes down names of files or folders, what is in them, or anything you typed. Most problems are written down only once in a few days, however often they happen. The list stays on this PC, and entries older than 30 days are removed.");
const REPORT: &str = key("This is all that gets copied. Shorui never sends it: paste it wherever you ask for help.");
const ANOTHER: &str = key("Another Shorui window keeps the list, as only one can. Look there, under Settings, Problems. What goes wrong in this window is in that list too.");
const NOBODY: &str = key("This Shorui writes nothing down. It runs as administrator, or it can't write to its own folder.");
pub const NOT_COPIED: &str = key("That didn't work, as another program is using the clipboard. Wait a moment and try again.");
const STUCK: &str = key("That didn't work, so nothing has changed. Another program may be using the file with the list. Wait a moment and try again.");

impl Seen {
    fn now() -> Self {
        // The list first: it reads the file again if that failed before, and so decides what is on.
        let (keeper, list) = (log::keeper(), log::list());
        Self { at: Instant::now(), on: log::is_on(), keeper, list, report: log::report() }
    }
}

impl ProblemPage {
    /// The page, inside the Settings window. `height` is what its scrolling part may take. True for "Done".
    pub fn ui(&mut self, ui: &mut Ui, height: f32) -> bool {
        const LOOK: Duration = Duration::from_secs(2);
        if self.seen.as_ref().is_none_or(|s| s.at.elapsed() >= LOOK) {
            let new = Seen::now();
            // "Copied" and "Deleted" are about what was on the screen then. What didn't work stays until the next click:
            // a clipboard that can't be used gets into the list itself.
            if !self.failed() && self.seen.as_ref().is_some_and(|s| s.report != new.report) {
                self.said = "";
            }
            self.seen = Some(new);
        }
        ui.ctx().request_repaint_after(LOOK);
        let Some(seen) = self.seen.take() else { return false };
        let mut again = false;

        voice::cover(ui, tr("Problems"));
        voice::title(ui, tr("Problems"));
        egui::ScrollArea::vertical().id_salt("problems").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.set_width(452.0);
            words(ui, tr(ABOUT));
            ui.add_space(SPACE_2);
            match seen.keeper {
                Keeper::Here => again = self.list(ui, &seen),
                Keeper::Another => drop(ui.label(RichText::new(tr(ANOTHER)).font(theme::body()))),
                Keeper::Nobody => drop(ui.label(RichText::new(tr(NOBODY)).font(theme::body()))),
            }
        });
        ui.add_space(SPACE_3);
        let mut done = false;
        ui.horizontal(|ui| {
            if ui.add(plain(tr("Back||button"))).clicked() {
                self.open = false;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| done = ui.add(primary(tr("Done"))).clicked());
        });

        if !self.open {
            *self = Self::default();
        } else if again {
            // After a click the log is asked again, in the next frame.
            ui.ctx().request_repaint();
        } else {
            self.seen = Some(seen);
        }
        done
    }

    fn failed(&self) -> bool {
        self.said == STUCK || self.said == NOT_COPIED
    }

    fn say(&self, ui: &mut Ui) {
        if !self.said.is_empty() {
            ui.label(RichText::new(tr(self.said)).font(theme::body()).color(if self.failed() { DANGER } else { INK }));
        }
    }

    /// The list, the report and the switch. True if a click changed them.
    fn list(&mut self, ui: &mut Ui, seen: &Seen) -> bool {
        let mut again = false;
        if seen.list.is_empty() {
            ui.label(RichText::new(if seen.on { tr("Nothing has gone wrong lately.") } else { tr("Recording is off.") }).font(theme::body()));
        }
        for e in &seen.list {
            entry(ui, e);
        }
        if !seen.list.is_empty() {
            section(ui, tr("Report||heading over the report about problems"));
            words(ui, tr(REPORT));
            card(ui, |ui| drop(ui.label(RichText::new(seen.report.trim_end()).font(theme::caption()))));
            ui.horizontal(|ui| {
                if ui.add(primary(tr("Copy report"))).clicked() {
                    self.said = if copy(&seen.report, None) { key("Copied.") } else { NOT_COPIED };
                }
                if ui.add(plain(tr("Delete all"))).clicked() {
                    self.said = if log::clear() { key("Deleted.") } else { STUCK };
                    again = true;
                }
            });
            self.say(ui);
        }
        section(ui, tr("Recording||heading: whether problems are written down"));
        let mut on = seen.on;
        if ui.checkbox(&mut on, RichText::new(tr("Keep a list of problems")).font(theme::body())).changed() {
            self.said = match log::set_on(on) {
                false => STUCK,
                true if !on && !seen.list.is_empty() => key("Deleted."),
                true => "",
            };
            again = true;
        }
        words(ui, tr("Turning it off also deletes the list."));
        if seen.list.is_empty() {
            self.say(ui);
        }
        again
    }
}

fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).font(theme::label()).color(ON_ACCENT)).fill(ACCENT)
}

fn plain(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).font(theme::label()))
}

fn section(ui: &mut Ui, text: &str) {
    ui.add_space(SPACE_3);
    ui.label(RichText::new(text).font(theme::label()).color(INK_MUTED));
}

fn words(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::caption()).color(INK_MUTED));
}

fn card(ui: &mut Ui, what: impl FnOnce(&mut Ui)) {
    egui::Frame::new().fill(BG_300).stroke(egui::Stroke::new(1.0, LINE)).corner_radius(RADIUS_MD).inner_margin(SPACE_3).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = vec2(SPACE_2, SPACE_1);
        what(ui);
    });
}

fn entry(ui: &mut Ui, e: &Shown) {
    card(ui, |ui| {
        ui.label(RichText::new(tr(e.place)).font(theme::body()));
        ui.label(RichText::new(tr(e.what)).font(theme::body()));
        ui.label(RichText::new(tr(e.fix)).font(theme::body()).color(INK_MUTED));
        ui.label(RichText::new(small_print(e)).font(theme::caption()).color(INK_MUTED));
    });
}

fn small_print(e: &Shown) -> String {
    let mut s = e.when.clone();
    if e.times > 1 {
        s += &format!(", {}", count("{n} times", e.times as usize, &[]));
    }
    s += "  ·  ";
    s += &fill("code {code}", &[("code", &e.code)]);
    for more in [&e.detail, &e.spot] {
        if !more.is_empty() {
            s += "  ·  ";
            s += more;
        }
    }
    s + &format!("  ·  Shorui {}", e.version)
}

/// Puts text on Windows' clipboard; false if that didn't work, most likely because another program holds it.
/// egui's own copying stays inside Shorui, as it's built without its clipboard part.
/// `window` is the one copying, or none for the one in front: a scan may be read while another program is.
pub fn copy(text: &str, window: Option<isize>) -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HWND},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
        UI::Input::KeyboardAndMouse::GetActiveWindow,
    };
    const UNICODE_TEXT: u32 = 13;
    let wide = for_windows(text);
    // SAFETY: the memory is as large as the text with its closing zero, and belongs to Windows once
    // SetClipboardData took it; until then it is freed here.
    let taken = unsafe {
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else { return false };
        let place = GlobalLock(memory).cast::<u16>();
        let mut taken = Ok(false);
        let owner = window.map_or_else(|| GetActiveWindow(), |w| HWND(w as _));
        if !place.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), place, wide.len());
            let _ = GlobalUnlock(memory);
            // Another program may be reading it just now.
            for wait in [0, 10, 30, 60, 100] {
                std::thread::sleep(Duration::from_millis(wait));
                taken = OpenClipboard(Some(owner)).and_then(|()| {
                    let put = EmptyClipboard().and_then(|()| SetClipboardData(UNICODE_TEXT, Some(HANDLE(memory.0))));
                    let _ = CloseClipboard();
                    put.map(|_| true)
                });
                if taken.is_ok() {
                    break;
                }
            }
        }
        if !matches!(taken, Ok(true)) {
            let _ = GlobalFree(Some(memory));
        }
        taken
    };
    if let Err(e) = &taken {
        log::note(Problem::Clipboard, Detail::System(e.code().0));
    }
    matches!(taken, Ok(true))
}

/// With Windows' line ends, which Notepad and others want, and a zero at the end. One before it would cut the
/// text off, and a PDF may hold some.
fn for_windows(text: &str) -> Vec<u16> {
    text.replace('\0', "").replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_gets_windows_line_ends() {
        let text = String::from_utf16(&for_windows("Shorui\n\na\r\nb\0\n")).unwrap();
        assert_eq!(text, "Shorui\r\n\r\na\r\nb\r\n\0");
    }

    #[test]
    fn an_entry_says_only_what_it_has() {
        let mut e = Shown { when: "2026-12-13 22:10".into(), version: "1.4.0".into(), place: "", what: "", fix: "", code: 10, detail: String::new(), spot: "lib.rs 30".into(), times: 1 };
        assert_eq!(small_print(&e), "2026-12-13 22:10  ·  code 10  ·  lib.rs 30  ·  Shorui 1.4.0");
        (e.times, e.detail) = (3, "Windows error 5".into());
        assert_eq!(small_print(&e), "2026-12-13 22:10, 3 times  ·  code 10  ·  Windows error 5  ·  lib.rs 30  ·  Shorui 1.4.0");
    }

    /// Every text fits a small window: the page scrolls, and no word is wider than it.
    #[test]
    fn the_page_is_laid_out_in_a_small_window() {
        for l in crate::words::Lang::ALL.into_iter().chain([crate::words::Lang::Long]) {
            crate::words::set(l);
            laid_out();
        }
    }

    fn laid_out() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut page = ProblemPage { open: true, ..Default::default() };
        let input = || egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(560.0, 360.0))), ..Default::default() };
        let mut used = egui::Rect::NOTHING;
        for _ in 0..3 {
            let mut out = ctx.run_ui(input(), |ui| {
                egui::Modal::new(egui::Id::unique("test")).frame(theme::modal_frame()).show(ui.ctx(), |ui| {
                    ui.set_width(460.0);
                    assert!(!page.ui(ui, 180.0));
                    used = ui.min_rect();
                });
            });
            // Nothing draws here, and egui insists that its pictures are taken.
            out.textures_delta.clear();
        }
        assert!(page.open && used.height() < 320.0 && used.width() <= 461.0, "{used:?}");
    }
}
