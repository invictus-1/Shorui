// SPDX-License-Identifier: GPL-3.0-only

//! Stands in for egui, so Android has the same PDF worker (src/render.rs): a "texture" is just the picture.

use std::sync::Arc;

#[derive(Clone, Default)]
pub struct Context;

impl Context {
    pub fn request_repaint(&self) {}
    pub fn load_texture(&self, _: &str, image: ColorImage, _: TextureOptions) -> TextureHandle {
        Arc::new(image)
    }
}

#[derive(Clone, Copy)]
pub struct Color32([u8; 4]);

impl Color32 {
    pub fn to_array(self) -> [u8; 4] {
        self.0
    }
    pub fn r(self) -> u8 {
        self.0[0]
    }
    pub fn g(self) -> u8 {
        self.0[1]
    }
    pub fn b(self) -> u8 {
        self.0[2]
    }
}

pub struct ColorImage {
    pub size: [usize; 2],
    pub pixels: Vec<Color32>,
}

impl ColorImage {
    pub fn from_rgba_premultiplied(size: [usize; 2], rgba: &[u8]) -> Self {
        Self { size, pixels: rgba.as_chunks::<4>().0.iter().map(|p| Color32(*p)).collect() }
    }
}

pub type TextureHandle = Arc<ColorImage>;

pub struct TextureOptions;

impl TextureOptions {
    pub const LINEAR: Self = Self;
}
