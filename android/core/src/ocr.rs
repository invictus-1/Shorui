// SPDX-License-Identifier: GPL-3.0-only

//! Android has no text recognition of its own, so scanned pages are only pictures there. This is what
//! src/render.rs wants to know from the Windows app's src/ocr.rs. It is never switched on.

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use crossbeam_channel::{Sender, unbounded};

use crate::render::{DocId, Req};

pub type Recognised = (Vec<char>, Vec<[f32; 4]>);
pub type SharedStatus = Arc<Mutex<()>>;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    None,
}

pub struct Job {
    pub id: DocId,
    pub page: u32,
    pub epoch: u64,
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

pub enum Msg {
    Read(Job),
    Use(Kind),
}

pub fn spawn(_: Sender<Req>, _: SharedStatus, _: egui::Context) -> Sender<Msg> {
    unbounded().0
}

pub fn file_key(_: &Path) -> Option<String> {
    None
}

pub fn cache_load(_: &str, _: Kind) -> Vec<(u32, Recognised)> {
    Vec::new()
}

pub fn cache_store(_: &str, _: Kind, _: u32, _: &Recognised) {}

pub fn cache_forget(_: &str) {}

pub fn cache_trim() {}
