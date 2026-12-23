//! What every document looks like to the converter. Readers make one, writers take one, so each
//! kind of file has to be understood only once.

use std::sync::Arc;

pub use crate::books::book::Meta;

#[derive(Default, Clone, Debug)]
pub struct Doc {
    pub meta: Meta,
    pub blocks: Vec<Block>,
    pub pictures: Vec<Picture>,
    /// One of `pictures`. Not in `blocks` as well.
    pub cover: Option<usize>,
    /// Meant for vertical lines (Japanese).
    pub vertical: bool,
    /// Rows, columns and sheets that have something in them but aren't shown, and so aren't here.
    pub hidden: [usize; 3],
}

/// The longest address of a link. A document can have one link around thousands of paragraphs, and
/// each gets its own copy. Of a longer one, only the words stay.
pub const LONGEST_LINK: usize = 4000;

/// JPEG, PNG, GIF, WebP, BMP or SVG, exactly as it was in the file.
#[derive(Clone, Debug)]
pub struct Picture {
    pub bytes: Arc<[u8]>,
    pub mime: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// 1 to 6. The headings are the contents of the document, too.
    Heading(u8, Vec<Inline>),
    Para(Vec<Inline>, Align),
    /// Lines that stay as they are.
    Code(String),
    Quote(Vec<Block>),
    /// The first number, or none for dots.
    List(Option<u32>, Vec<Vec<Block>>),
    Table(Table),
    Picture(Shown),
    /// A line across the page, or stars between two scenes.
    Rule,
    /// What follows starts on a new page.
    PageBreak,
}

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Table {
    /// How many rows at the top are the table's head.
    pub head: usize,
    pub rows: Vec<Vec<Cell>>,
}

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Cell {
    pub blocks: Vec<Block>,
    /// Columns and rows it covers, at least 1. Cells that are covered aren't in `rows`.
    pub across: u16,
    pub down: u16,
}

/// A picture on the page.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Shown {
    pub picture: usize,
    pub alt: String,
    /// In points, if the document says so.
    pub width: Option<f32>,
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Justify,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text(String, Style),
    /// A new line in the same paragraph.
    Break,
    /// To a web address, or with "#" to an `Anchor` in this document.
    Link(String, Vec<Inline>),
    Anchor(String),
    /// A word and its furigana.
    Ruby(Vec<Inline>, String),
    Picture(Shown),
    /// A footnote: what it says. Writers number them.
    Note(Vec<Block>),
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub under: bool,
    pub strike: bool,
    pub code: bool,
    pub raised: bool,
    pub lowered: bool,
    /// Only where the document gives a word a colour of its own: 0xRRGGBB.
    pub color: Option<u32>,
}

/// How a conversion tells how far it is (0 to 1), and hears that it isn't wanted any more.
pub struct Work<'a> {
    pub step: &'a dyn Fn(f32),
}

impl Doc {
    /// Keeps a picture and gives its number. The same one twice is kept once.
    pub fn picture(&mut self, bytes: &[u8], mime: &'static str) -> usize {
        if let Some(i) = self.pictures.iter().position(|p| *p.bytes == *bytes) {
            return i;
        }
        self.pictures.push(Picture { bytes: bytes.into(), mime });
        self.pictures.len() - 1
    }
}

/// The letters alone.
pub fn plain(text: &[Inline]) -> String {
    let mut out = String::new();
    for i in text {
        match i {
            Inline::Text(t, _) => out.push_str(t),
            Inline::Break => out.push(' '),
            Inline::Link(_, t) | Inline::Ruby(t, _) => out.push_str(&plain(t)),
            Inline::Anchor(_) | Inline::Picture(_) | Inline::Note(_) => {}
        }
    }
    out
}
