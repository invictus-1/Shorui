//! The copy with searchable scans, as the window shows it: where it goes, how far it is, and the button that stops it.

use std::path::{Path, PathBuf};

use egui::{ProgressBar, RichText, Ui};

use crate::{
    render::scans::Step,
    theme::{self, *},
    words::{fill, key, tr},
};

pub const ONE: &str = key("One searchable copy is being made already.");

/// Asks where the copy goes.
pub fn place(of: &Path) -> Option<PathBuf> {
    let stem = of.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = fill("{name} searchable||name of a new file: a copy of that PDF whose scanned pages can be searched", &[("name", &stem)]) + ".pdf";
    let mut dialog = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(name);
    if let Some(dir) = of.parent() {
        dialog = dialog.set_directory(dir);
    }
    dialog.save_file()
}

/// The bar below the pages. True if it is to stop.
pub fn bar(ui: &mut Ui, name: &str, step: Step, pages: u32) -> bool {
    let mut stop = false;
    let (text, part) = match step {
        Step::Reading(page) => (fill("Reading page {page} of {pages}", &[("page", &(page + 1)), ("pages", &pages)]), page as f32 / pages.max(1) as f32),
        Step::Writing => (tr("Writing the searchable copy").to_string(), 1.0),
    };
    ui.add_space(SPACE_2);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            stop = ui.add(egui::Button::new(RichText::new(tr("Stop")).font(theme::label()))).clicked();
            ui.add(ProgressBar::new(part).desired_width(160.0).desired_height(6.0).fill(ACCENT));
            ui.label(RichText::new(text).font(theme::body()).color(INK_MUTED));
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(name).font(theme::body()).color(INK)).truncate());
            });
        });
    });
    ui.add_space(SPACE_2);
    stop
}
