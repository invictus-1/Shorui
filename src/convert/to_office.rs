//! DOCX, ODT and RTF.

use std::collections::{HashMap, HashSet};

use super::{
    doc::{Align, Block, Doc, Inline, Shown, Style, Table, plain},
    to_book::{Drawn, Pack, ending, fit, now, pictures, redrawn},
    to_text::{Manner, Slot, blank, cells, grid, language, leftward, manner, paged, places, spans, title, web, words},
};
use crate::books::xml::escape;

/// A4 and its margins, in twentieths of a point.
const PAPER: (i32, i32) = (11906, 16838);
const MARGIN: i32 = 1304;
/// Tables in tables in tables: no deeper.
const DEEPEST: u8 = 3;

/// The room between the margins, in twentieths of a point.
fn room(vertical: bool) -> (i32, i32) {
    let (w, h) = (PAPER.0 - 2 * MARGIN, PAPER.1 - 2 * MARGIN);
    if vertical { (h, w) } else { (w, h) }
}

/// The fonts for Latin and for East Asian letters.
fn fonts(lang: &str, vertical: bool, m: Manner) -> (&'static str, &'static str) {
    match lang.get(..2) {
        Some("ja") if vertical => ("Yu Mincho", "Yu Mincho"),
        Some("ja") => ("Yu Gothic", "Yu Gothic"),
        Some("zh") => ("Calibri", "Microsoft YaHei"),
        Some("ko") => ("Calibri", "Malgun Gothic"),
        _ if m.tight => ("Cambria", "Yu Mincho"),
        _ => ("Calibri", "Yu Gothic"),
    }
}

/// Half points, for Normal (0) and the headings.
const SIZES: [u32; 7] = [22, 34, 28, 25, 23, 22, 22];

/// How wide each column of a table is, by how much is in it.
fn columns(rows: &[Vec<Slot>], count: usize, room: i32) -> Vec<i32> {
    let mut need = vec![4usize; count];
    for row in rows.iter().take(300) {
        for (c, s) in row.iter().enumerate() {
            if let Slot::Cell(cell, 1, _) = s {
                let t = words(&cell.blocks);
                let letters = t.chars().take(60).map(|c| if c >= '\u{2e80}' { 2 } else { 1 }).sum::<usize>();
                need[c] = need[c].max(letters.min(60) + 2);
            }
        }
    }
    let all: usize = need.iter().sum::<usize>().max(1);
    // A small table doesn't have to fill the page.
    let wide = room.min(all as i32 * 130);
    need.iter().map(|n| (wide as i64 * *n as i64 / all as i64).max(60) as i32).collect()
}

/// Letters that need a tag of their own in a document.
fn pieces(t: &str, mut f: impl FnMut(Result<&str, char>)) {
    let mut from = 0;
    for (i, c) in t.char_indices().filter(|(_, c)| matches!(c, '\t' | '\n' | '\r' | '\u{ad}' | '\u{2011}')) {
        if i > from {
            f(Ok(&t[from..i]));
        }
        f(Err(c));
        from = i + c.len_utf8();
    }
    if from < t.len() {
        f(Ok(&t[from..]));
    }
}

fn is_leftward(t: &str) -> bool {
    t.chars().any(|c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}'))
}

/// Where a block stands.
#[derive(Clone, Copy)]
struct At {
    left: i32,
    room: i32,
    /// Which list its first paragraph belongs to, and how deep.
    item: Option<(usize, usize)>,
    lists: usize,
    tables: u8,
    quote: bool,
    /// Half points.
    size: Option<u32>,
    bold: bool,
}

impl At {
    fn new(room: i32) -> Self {
        Self { left: 0, room, item: None, lists: 0, tables: 0, quote: false, size: None, bold: false }
    }

    fn in_by(self, n: i32) -> Self {
        // Deep nesting must not leave the page.
        let left = (self.left + n).min(self.room / 2);
        Self { left, ..self }
    }

    fn cell(self, room: i32, columns: usize, head: bool) -> Self {
        let size = match columns {
            0..=6 => Some(20),
            7..=10 => Some(17),
            11..=16 => Some(13),
            _ => Some(10),
        };
        Self { tables: self.tables + 1, size, bold: head, ..At::new(room.max(200)) }
    }
}

// ---- DOCX ------------------------------------------------------------------------------------------

const W: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
/// A dot, for programs that don't know drawings.
const DOT: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\x0bIDATx\xdac\x60\0\x02\0\0\x05\0\x01\xe9\xfa\xdc\xd8\0\0\0\0IEND\xaeB\x60\x82";

struct Word<'a> {
    places: HashMap<&'a str, usize>,
    drawn: &'a HashMap<usize, Drawn>,
    manner: Manner,
    tall: i32,
    ja: bool,
    out: String,
    /// What the document and its notes lead to: kind, target, and whether it is outside.
    rels: [Vec<(&'static str, String, bool)>; 2],
    /// For each list with numbers, how deep it is and where it starts.
    lists: Vec<(usize, u32)>,
    notes: Vec<String>,
    note: bool,
    /// The number of a note that still has to go into its first paragraph.
    mark: bool,
    link: bool,
    seen: HashSet<usize>,
    ids: usize,
    turn: bool,
    fresh: bool,
}

pub fn docx(doc: &Doc) -> Result<Vec<u8>, String> {
    let lang = language(doc);
    let vertical = doc.vertical && !paged(doc);
    let drawn = pictures(doc);
    let (wide, tall) = room(vertical);
    let mut w = Word {
        places: places(doc),
        drawn: &drawn,
        manner: manner(doc),
        tall,
        ja: lang.starts_with("ja") || lang.starts_with("zh"),
        out: String::new(),
        rels: [["styles", "numbering", "settings", "footnotes"].map(|k| (k, format!("{k}.xml"), false)).into(), Vec::new()],
        lists: Vec::new(),
        notes: Vec::new(),
        note: false,
        mark: false,
        link: false,
        seen: HashSet::new(),
        ids: 0,
        turn: false,
        fresh: true,
    };
    let at = At::new(wide);
    if let Some(c) = doc.cover {
        let run = w.picture(&Shown { picture: c, ..Default::default() }, at);
        if !run.is_empty() {
            w.para("", &run, Align::Center, at);
            w.turn = true;
        }
    }
    w.blocks(&doc.blocks, at);
    // A document ends with a paragraph, also behind a table.
    if w.out.is_empty() || w.out.ends_with("</w:tbl>") {
        w.out += "<w:p/>";
    }
    let (pw, ph) = if vertical { (PAPER.1, PAPER.0) } else { PAPER };
    let body = format!(
        "{XML}<w:document {W}><w:body>{}<w:sectPr><w:pgSz w:w=\"{pw}\" w:h=\"{ph}\"{}/><w:pgMar w:top=\"{MARGIN}\" w:right=\"{MARGIN}\" w:bottom=\"{MARGIN}\" w:left=\"{MARGIN}\" w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/><w:cols w:space=\"708\"/>{}</w:sectPr></w:body></w:document>",
        w.out,
        if vertical { " w:orient=\"landscape\"" } else { "" },
        if vertical { "<w:textDirection w:val=\"tbRl\"/>" } else { "" }
    );

    let mut media: Vec<usize> = drawn.keys().copied().collect();
    media.sort();
    let mut types: Vec<&str> = media.iter().map(|i| ending(drawn[i].mime)).collect();
    if types.contains(&"svg") {
        types.push("png");
    }
    types.sort();
    types.dedup();
    let types: String = types.iter().map(|e| format!("<Default Extension=\"{e}\" ContentType=\"image/{}\"/>", match *e { "jpg" => "jpeg", "svg" => "svg+xml", e => e })).collect();
    let main = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let parts: String = [("document", "document.main"), ("styles", "styles"), ("numbering", "numbering"), ("settings", "settings"), ("footnotes", "footnotes")].iter().map(|(f, k)| format!("<Override PartName=\"/word/{f}.xml\" ContentType=\"{main}.{k}+xml\"/>")).collect();
    let mut zip = Pack::new(Vec::new());
    zip.add("[Content_Types].xml", format!("{XML}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>{types}{parts}<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/><Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/></Types>").as_bytes(), true)?;
    let rels = |all: &str| format!("{XML}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{all}</Relationships>");
    zip.add("_rels/.rels", rels(&format!("<Relationship Id=\"rId1\" Type=\"{REL}/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/><Relationship Id=\"rId3\" Type=\"{REL}/extended-properties\" Target=\"docProps/app.xml\"/>")).as_bytes(), true)?;
    zip.add("word/document.xml", body.as_bytes(), true)?;
    for (name, list) in [("document", &w.rels[0]), ("footnotes", &w.rels[1])] {
        if !list.is_empty() {
            let all: String = list.iter().enumerate().map(|(i, (kind, to, out))| format!("<Relationship Id=\"rId{}\" Type=\"{REL}/{kind}\" Target=\"{}\"{}/>", i + 1, escape(to), if *out { " TargetMode=\"External\"" } else { "" })).collect();
            zip.add(&format!("word/_rels/{name}.xml.rels"), rels(&all).as_bytes(), true)?;
        }
    }
    let notes: String = w.notes.iter().enumerate().map(|(i, n)| format!("<w:footnote w:id=\"{}\">{n}</w:footnote>", i + 1)).collect();
    let line = |id: i32, kind: &str, tag: &str| format!("<w:footnote w:type=\"{kind}\" w:id=\"{id}\"><w:p><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:r><w:{tag}/></w:r></w:p></w:footnote>");
    zip.add("word/footnotes.xml", format!("{XML}<w:footnotes {W}>{}{}{notes}</w:footnotes>", line(-1, "separator", "separator"), line(0, "continuationSeparator", "continuationSeparator")).as_bytes(), true)?;
    zip.add("word/styles.xml", docx_styles(&lang, vertical, w.manner).as_bytes(), true)?;
    zip.add("word/numbering.xml", docx_lists(&w.lists).as_bytes(), true)?;
    zip.add("word/settings.xml", format!("{XML}<w:settings {W}><w:zoom w:percent=\"100\"/><w:defaultTabStop w:val=\"720\"/><w:characterSpacingControl w:val=\"doNotCompress\"/><w:footnotePr><w:footnote w:id=\"-1\"/><w:footnote w:id=\"0\"/></w:footnotePr><w:compat><w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"15\"/></w:compat></w:settings>").as_bytes(), true)?;
    let m = &doc.meta;
    let time = now();
    zip.add("docProps/core.xml", format!("{XML}<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><dc:title>{}</dc:title><dc:creator>{}</dc:creator>{}<dcterms:created xsi:type=\"dcterms:W3CDTF\">{time}</dcterms:created><dcterms:modified xsi:type=\"dcterms:W3CDTF\">{time}</dcterms:modified></cp:coreProperties>", escape(m.title.trim()), escape(m.author.trim()), if lang.is_empty() { String::new() } else { format!("<dc:language>{lang}</dc:language>") }).as_bytes(), true)?;
    zip.add("docProps/app.xml", format!("{XML}<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\"><Application>Shorui</Application></Properties>").as_bytes(), true)?;
    for i in media {
        let d = &drawn[&i];
        zip.add(&format!("word/media/image{i}.{}", ending(d.mime)), &d.bytes, d.mime == "image/svg+xml")?;
        if d.mime == "image/svg+xml" {
            zip.add(&format!("word/media/dot{i}.png"), DOT, false)?;
        }
    }
    zip.finish()
}

fn docx_styles(lang: &str, vertical: bool, m: Manner) -> String {
    let (latin, asian) = fonts(lang, vertical, m);
    let tongue = match lang.get(..2) {
        Some("ja") => "<w:lang w:val=\"en-US\" w:eastAsia=\"ja-JP\"/>".into(),
        Some("zh") => "<w:lang w:val=\"en-US\" w:eastAsia=\"zh-CN\"/>".into(),
        Some("ko") => "<w:lang w:val=\"en-US\" w:eastAsia=\"ko-KR\"/>".into(),
        Some("ar" | "he" | "fa" | "ur") => format!("<w:lang w:val=\"en-US\" w:bidi=\"{lang}\"/>"),
        Some(_) => format!("<w:lang w:val=\"{lang}\" w:eastAsia=\"ja-JP\"/>"),
        None => "<w:lang w:val=\"en-US\" w:eastAsia=\"ja-JP\"/>".into(),
    };
    let bidi = if leftward(lang) { "<w:bidi/>" } else { "" };
    let after = if m.tight { 0 } else { 140 };
    let mut out = format!(
        "{XML}<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"{latin}\" w:eastAsia=\"{asian}\" w:hAnsi=\"{latin}\" w:cs=\"Arial\"/><w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/>{tongue}</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"{after}\" w:line=\"276\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults>\
        <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/>{}</w:style>\
        <w:style w:type=\"character\" w:default=\"1\" w:styleId=\"DefaultParagraphFont\"><w:name w:val=\"Default Paragraph Font\"/><w:uiPriority w:val=\"1\"/><w:semiHidden/><w:unhideWhenUsed/></w:style>\
        <w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/><w:uiPriority w:val=\"99\"/><w:semiHidden/><w:unhideWhenUsed/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style>\
        <w:style w:type=\"numbering\" w:default=\"1\" w:styleId=\"NoList\"><w:name w:val=\"No List\"/><w:uiPriority w:val=\"99\"/><w:semiHidden/><w:unhideWhenUsed/></w:style>",
        if bidi.is_empty() { String::new() } else { format!("<w:pPr>{bidi}</w:pPr>") }
    );
    for n in 1..=6 {
        let (size, before) = (SIZES[n], if n == 1 { 360 } else { 240 });
        out += &format!("<w:style w:type=\"paragraph\" w:styleId=\"Heading{n}\"><w:name w:val=\"heading {n}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"9\"/>{}<w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before=\"{before}\" w:after=\"120\" w:line=\"259\" w:lineRule=\"auto\"/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:bCs/>{}<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr></w:style>", if n > 1 { "<w:unhideWhenUsed/>" } else { "" }, n - 1, if n == 6 { "<w:color w:val=\"595959\"/>" } else { "" });
    }
    let first = if lang.starts_with("ja") || lang.starts_with("zh") { "w:firstLineChars=\"100\" w:firstLine=\"220\"" } else { "w:firstLine=\"340\"" };
    let rest = [
        ("Indented", "Indented", "", format!("<w:pPr><w:ind {first}/></w:pPr>")),
        ("Quote", "Quote", "<w:uiPriority w:val=\"29\"/>", "<w:pPr><w:ind w:left=\"567\" w:right=\"567\"/></w:pPr><w:rPr><w:color w:val=\"404040\"/></w:rPr>".into()),
        ("Code", "Code", "", "<w:pPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F3F1EC\"/><w:spacing w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:rPr><w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/><w:sz w:val=\"19\"/><w:szCs w:val=\"19\"/></w:rPr>".into()),
        ("ListParagraph", "List Paragraph", "<w:uiPriority w:val=\"34\"/>", "<w:pPr><w:contextualSpacing/></w:pPr>".into()),
        ("TableText", "Table Text", "", "<w:pPr><w:spacing w:before=\"20\" w:after=\"20\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr>".into()),
        ("FootnoteText", "footnote text", "<w:uiPriority w:val=\"99\"/><w:unhideWhenUsed/>", "<w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:rPr><w:sz w:val=\"18\"/><w:szCs w:val=\"18\"/></w:rPr>".into()),
    ];
    for (id, name, how, looks) in rest {
        let own = if name == "Indented" || name == "Code" || name == "Table Text" { " w:customStyle=\"1\"" } else { "" };
        out += &format!("<w:style w:type=\"paragraph\"{own} w:styleId=\"{id}\"><w:name w:val=\"{name}\"/><w:basedOn w:val=\"Normal\"/>{how}{}{looks}</w:style>", if id == "FootnoteText" { "" } else { "<w:qFormat/>" });
    }
    out += "<w:style w:type=\"character\" w:styleId=\"FootnoteReference\"><w:name w:val=\"footnote reference\"/><w:basedOn w:val=\"DefaultParagraphFont\"/><w:uiPriority w:val=\"99\"/><w:unhideWhenUsed/><w:rPr><w:vertAlign w:val=\"superscript\"/></w:rPr></w:style>\
        <w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/><w:basedOn w:val=\"DefaultParagraphFont\"/><w:uiPriority w:val=\"99\"/><w:unhideWhenUsed/><w:rPr><w:color w:val=\"2D5F8B\"/><w:u w:val=\"single\"/></w:rPr></w:style>\
        <w:style w:type=\"table\" w:styleId=\"TableGrid\"><w:name w:val=\"Table Grid\"/><w:basedOn w:val=\"TableNormal\"/><w:uiPriority w:val=\"39\"/><w:tblPr><w:tblBorders>";
    for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
        out += &format!("<w:{side} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/>");
    }
    out + "</w:tblBorders></w:tblPr></w:style></w:styles>"
}

fn docx_lists(lists: &[(usize, u32)]) -> String {
    let mut out = format!("{XML}<w:numbering {W}>");
    for (id, kind) in ["bullet", "decimal"].iter().enumerate() {
        out += &format!("<w:abstractNum w:abstractNumId=\"{id}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>");
        for l in 0..9 {
            let text = if id == 0 { ["•", "◦", "▪"][l % 3].to_string() } else { format!("%{}.", l + 1) };
            let font = if id == 0 { "<w:rPr><w:rFonts w:ascii=\"Arial\" w:hAnsi=\"Arial\" w:cs=\"Arial\" w:hint=\"default\"/></w:rPr>" } else { "" };
            out += &format!("<w:lvl w:ilvl=\"{l}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{kind}\"/><w:lvlText w:val=\"{text}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{}\" w:hanging=\"360\"/></w:pPr>{font}</w:lvl>", 425 * (l + 1));
        }
        out += "</w:abstractNum>";
    }
    out += "<w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>";
    for (i, (level, start)) in lists.iter().enumerate() {
        out += &format!("<w:num w:numId=\"{}\"><w:abstractNumId w:val=\"1\"/><w:lvlOverride w:ilvl=\"{level}\"><w:startOverride w:val=\"{start}\"/></w:lvlOverride></w:num>", i + 2);
    }
    out + "</w:numbering>"
}

impl<'a> Word<'a> {
    fn rel(&mut self, kind: &'static str, to: String, outside: bool) -> usize {
        let list = &mut self.rels[usize::from(self.note)];
        if let Some(i) = list.iter().rev().take(1000).position(|r| r.1 == to) {
            return list.len() - i;
        }
        list.push((kind, to, outside));
        list.len()
    }

    fn look(&self, s: Style, at: At, leftward: bool) -> String {
        let mut r = String::new();
        if self.link {
            r += "<w:rStyle w:val=\"Hyperlink\"/>";
        }
        if s.code {
            r += "<w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/>";
        }
        if s.bold || at.bold {
            r += "<w:b/><w:bCs/>";
        }
        if s.italic {
            r += "<w:i/><w:iCs/>";
        }
        if s.strike {
            r += "<w:strike/>";
        }
        if let Some(c) = s.color {
            r += &format!("<w:color w:val=\"{:06X}\"/>", c & 0xff_ffff);
        }
        if let Some(n) = at.size {
            r += &format!("<w:sz w:val=\"{n}\"/><w:szCs w:val=\"{n}\"/>");
        }
        if s.under {
            r += "<w:u w:val=\"single\"/>";
        }
        if s.raised || s.lowered {
            r += &format!("<w:vertAlign w:val=\"{}\"/>", if s.raised { "superscript" } else { "subscript" });
        }
        if leftward {
            r += "<w:rtl/>";
        }
        if r.is_empty() { r } else { format!("<w:rPr>{r}</w:rPr>") }
    }

    fn text(&self, t: &str, s: Style, at: At) -> String {
        let mut inner = String::new();
        pieces(t, |p| match p {
            Ok(t) => {
                let t = escape(t);
                if !t.is_empty() {
                    inner += &format!("<w:t xml:space=\"preserve\">{t}</w:t>");
                }
            }
            Err('\t') => inner += "<w:tab/>",
            Err('\u{ad}') => inner += "<w:softHyphen/>",
            Err('\u{2011}') => inner += "<w:noBreakHyphen/>",
            Err('\n') => inner += "<w:br/>",
            Err(_) => {}
        });
        if inner.is_empty() { inner } else { format!("<w:r>{}{inner}</w:r>", self.look(s, at, is_leftward(t))) }
    }

    fn inline(&mut self, text: &'a [Inline], at: At) -> String {
        let mut out = String::new();
        for i in text {
            match i {
                Inline::Text(t, s) => out += &self.text(t, *s, at),
                Inline::Break => out += "<w:r><w:br/></w:r>",
                Inline::Link(to, t) => {
                    let to = match to.strip_prefix('#') {
                        Some(n) => self.places.get(n).map(|n| format!("w:anchor=\"a{n}\"")),
                        None => web(to).filter(|_| !self.link).map(|w| format!("r:id=\"rId{}\"", self.rel("hyperlink", w, true))),
                    };
                    match to.filter(|_| !self.link && !blank(t)) {
                        Some(to) => {
                            self.link = true;
                            out += &format!("<w:hyperlink {to} w:history=\"1\">{}</w:hyperlink>", self.inline(t, at));
                            self.link = false;
                        }
                        None => out += &self.inline(t, at),
                    }
                }
                Inline::Anchor(n) => {
                    if let Some(n) = self.places.get(n.as_str()).copied().filter(|n| self.seen.insert(*n)) {
                        out += &format!("<w:bookmarkStart w:id=\"{n}\" w:name=\"a{n}\"/><w:bookmarkEnd w:id=\"{n}\"/>");
                    }
                }
                Inline::Ruby(t, r) => out += &self.ruby(t, r, at),
                Inline::Picture(s) => out += &self.picture(s, at),
                Inline::Note(b) if self.note => out += &self.text(&format!(" [{}]", words(b)), Style::default(), at),
                Inline::Note(b) => {
                    let body = std::mem::take(&mut self.out);
                    let was = (self.link, self.turn, self.fresh);
                    (self.note, self.mark, self.link, self.turn) = (true, true, false, false);
                    self.blocks(b, At::new(at.room.max(3000)));
                    if self.mark || self.out.ends_with("</w:tbl>") {
                        self.para("FootnoteText", "", Align::Start, at);
                    }
                    self.note = false;
                    (self.link, self.turn, self.fresh) = was;
                    let note = std::mem::replace(&mut self.out, body);
                    self.notes.push(note);
                    out += &format!("<w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteReference w:id=\"{}\"/></w:r>", self.notes.len());
                }
            }
        }
        out
    }

    fn ruby(&mut self, t: &'a [Inline], r: &str, at: At) -> String {
        let (word, r) = (plain(t), r.trim());
        if !t.iter().all(|i| matches!(i, Inline::Text(..))) || word.is_empty() || r.is_empty() {
            let base = self.inline(t, at);
            return if r.is_empty() { base } else { base + &self.text(&format!("（{r}）"), Style::default(), at) };
        }
        let size = at.size.unwrap_or(if self.note { 18 } else { SIZES[0] });
        let half = size / 2;
        let base: String = t.iter().map(|i| if let Inline::Text(t, s) = i { self.text(t, *s, at) } else { String::new() }).collect();
        let top = self.text(r, Style::default(), At { size: Some(half), ..at });
        let look = self.look(Style::default(), at, false);
        format!("<w:r>{look}<w:ruby><w:rubyPr><w:rubyAlign w:val=\"distributeSpace\"/><w:hps w:val=\"{half}\"/><w:hpsRaise w:val=\"{}\"/><w:hpsBaseText w:val=\"{size}\"/><w:lid w:val=\"ja-JP\"/></w:rubyPr><w:rt>{top}</w:rt><w:rubyBase>{base}</w:rubyBase></w:ruby></w:r>", size - 2)
    }

    fn picture(&mut self, s: &Shown, at: At) -> String {
        let Some(d) = self.drawn.get(&s.picture) else { return String::new() };
        let (w, h) = fit(d.size, s.width, ((at.room - at.left) as f32 / 20.0, self.tall as f32 / 20.0 - 20.0));
        let (w, h) = ((w * 12700.0) as u64, (h * 12700.0) as u64);
        self.ids += 1;
        let (n, i) = (self.ids, s.picture);
        let svg = d.mime == "image/svg+xml";
        let file = format!("media/image{i}.{}", ending(d.mime));
        let blip = if svg {
            let (dot, svg) = (self.rel("image", format!("media/dot{i}.png"), false), self.rel("image", file, false));
            format!("<a:blip r:embed=\"rId{dot}\"><a:extLst><a:ext uri=\"{{96DAC541-7B7A-43D3-8B79-37D633B846F1}}\"><asvg:svgBlip xmlns:asvg=\"http://schemas.microsoft.com/office/drawing/2016/SVG/main\" r:embed=\"rId{svg}\"/></a:ext></a:extLst></a:blip>")
        } else {
            format!("<a:blip r:embed=\"rId{}\"/>", self.rel("image", file, false))
        };
        let alt = escape(&s.alt.split_whitespace().collect::<Vec<_>>().join(" "));
        format!("<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{w}\" cy=\"{h}\"/><wp:docPr id=\"{n}\" name=\"Picture {n}\" descr=\"{alt}\"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic><pic:nvPicPr><pic:cNvPr id=\"{n}\" name=\"Picture {n}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill>{blip}<a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{w}\" cy=\"{h}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>")
    }

    /// The order of what describes a paragraph is fixed: Word refuses any other.
    fn para(&mut self, style: &str, runs: &str, align: Align, at: At) {
        let mut p = String::new();
        if !style.is_empty() {
            p += &format!("<w:pStyle w:val=\"{style}\"/>");
        }
        if std::mem::take(&mut self.turn) {
            p += "<w:pageBreakBefore/>";
        }
        if let Some((list, level)) = at.item {
            p += &format!("<w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"{list}\"/></w:numPr>");
        }
        if at.left > 0 {
            p += &format!("<w:ind w:left=\"{}\"{}/>", at.left, if at.item.is_some() { " w:hanging=\"360\"" } else { "" });
        }
        p += match align {
            Align::Start => "",
            Align::Center => "<w:jc w:val=\"center\"/>",
            Align::End => "<w:jc w:val=\"right\"/>",
            Align::Justify => "<w:jc w:val=\"both\"/>",
        };
        let p = if p.is_empty() { p } else { format!("<w:pPr>{p}</w:pPr>") };
        let mark = if std::mem::take(&mut self.mark) { "<w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteRef/></w:r><w:r><w:t xml:space=\"preserve\"> </w:t></w:r>" } else { "" };
        self.out += &format!("<w:p>{p}{mark}{runs}</w:p>");
    }

    fn blocks(&mut self, blocks: &'a [Block], mut at: At) {
        for b in blocks {
            let plain = if self.note { "FootnoteText" } else if at.tables > 0 { "TableText" } else if at.lists > 0 { "ListParagraph" } else if at.quote { "Quote" } else { "" };
            let fresh = std::mem::take(&mut self.fresh);
            match b {
                Block::Heading(n, t) if !self.note => {
                    let n = (*n).clamp(1, 6) as usize;
                    // Furigana have to know how large the letters are.
                    let runs = self.inline(t, At { size: Some(SIZES[n]).filter(|_| t.iter().any(|i| matches!(i, Inline::Ruby(..)))), bold: false, ..at });
                    self.para(&format!("Heading{n}"), &runs, Align::Start, at);
                    self.fresh = true;
                }
                Block::Heading(_, t) => {
                    let runs = self.inline(t, At { bold: true, ..at });
                    self.para(plain, &runs, Align::Start, at);
                }
                Block::Para(t, a) => {
                    let runs = self.inline(t, at);
                    let indent = plain.is_empty() && self.manner.indent && matches!(a, Align::Start | Align::Justify) && (!fresh || self.ja) && !t.is_empty();
                    self.para(if indent { "Indented" } else { plain }, &runs, *a, at);
                    self.fresh = t.is_empty();
                }
                Block::Code(t) => {
                    let runs = self.text(t.trim_end(), Style::default(), At { size: at.size.map(|s| s.min(19)), ..at });
                    self.para("Code", &runs, Align::Start, at);
                }
                Block::Quote(b) => self.blocks(b, At { quote: true, ..at.in_by(567) }),
                Block::List(start, items) => {
                    let level = at.lists.min(8);
                    let list = match start {
                        None => 1,
                        Some(n) => {
                            // Word counts its lists with 15 bits.
                            if self.lists.len() < 30_000 {
                                self.lists.push((level, (*n).min(32_767)));
                            }
                            self.lists.len() + 1
                        }
                    };
                    for i in items {
                        let inner = At { lists: at.lists + 1, item: Some((list, level)), ..at.in_by(425) };
                        // The number needs a paragraph.
                        if !matches!(i.first(), Some(Block::Para(..) | Block::Heading(..) | Block::Code(_))) {
                            self.para(plain, "", Align::Start, inner);
                            self.blocks(i, At { item: None, ..inner });
                        } else {
                            self.blocks(i, inner);
                        }
                    }
                }
                Block::Table(t) if at.tables >= DEEPEST => {
                    let runs = self.text(&words(&t.rows.iter().flatten().flat_map(|c| c.blocks.clone()).collect::<Vec<_>>()), Style::default(), at);
                    self.para(plain, &runs, Align::Start, at);
                }
                Block::Table(t) => self.table(t, at),
                Block::Picture(s) => {
                    let runs = self.picture(s, at);
                    if !runs.is_empty() {
                        self.para(plain, &runs, Align::Center, at);
                    }
                }
                Block::Rule => {
                    let turn = if std::mem::take(&mut self.turn) { "<w:pageBreakBefore/>" } else { "" };
                    let side = (at.room - at.left) / 3;
                    self.out += &format!("<w:p><w:pPr>{turn}<w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"A6A6A6\"/></w:pBdr><w:spacing w:before=\"120\" w:after=\"240\"/><w:ind w:left=\"{}\" w:right=\"{side}\"/></w:pPr></w:p>", at.left + side);
                    self.fresh = true;
                }
                Block::PageBreak => {
                    self.turn |= at.tables == 0 && !self.note && !self.out.is_empty();
                    self.fresh = true;
                }
            }
            at.item = None;
        }
    }

    fn table(&mut self, t: &'a Table, at: At) {
        let rows = grid(t);
        let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
        if wide == 0 {
            return;
        }
        // Two tables in a row would become one, and a table can't start a page or a note.
        if self.out.ends_with("</w:tbl>") || self.turn || self.mark {
            let style = if self.note { "FootnoteText" } else { "" };
            self.para(style, "", Align::Start, At { item: None, ..at });
        }
        for (from, to) in spans(wide) {
            let part: Vec<Vec<Slot>> = rows.iter().map(|r| r.get(from..to.min(r.len())).unwrap_or(&[]).to_vec()).collect();
            let widths = columns(&part, to - from, at.room - at.left);
            if from > 0 {
                self.out += "<w:p/>";
            }
            let ind = if at.left > 0 { format!("<w:tblInd w:w=\"{}\" w:type=\"dxa\"/>", at.left) } else { String::new() };
            self.out += &format!("<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/><w:tblW w:w=\"{}\" w:type=\"dxa\"/>{ind}{}<w:tblLook w:val=\"04A0\" w:firstRow=\"1\" w:lastRow=\"0\" w:firstColumn=\"0\" w:lastColumn=\"0\" w:noHBand=\"1\" w:noVBand=\"1\"/></w:tblPr><w:tblGrid>", widths.iter().sum::<i32>(), if to - from > 10 { "<w:tblLayout w:type=\"fixed\"/><w:tblCellMar><w:left w:w=\"40\" w:type=\"dxa\"/><w:right w:w=\"40\" w:type=\"dxa\"/></w:tblCellMar>" } else { "" });
            widths.iter().for_each(|w| self.out += &format!("<w:gridCol w:w=\"{w}\"/>"));
            self.out += "</w:tblGrid>";
            for (r, row) in part.iter().enumerate() {
                let head = r < t.head;
                self.out += if head && t.head < 10 { "<w:tr><w:trPr><w:cantSplit/><w:tblHeader/></w:trPr>" } else { "<w:tr>" };
                let mut c = 0;
                for (slot, n) in cells(row, 0, to - from) {
                    let w: i32 = widths[c..c + n].iter().sum();
                    c += n;
                    self.out += &format!("<w:tc><w:tcPr><w:tcW w:w=\"{w}\" w:type=\"dxa\"/>");
                    if n > 1 {
                        self.out += &format!("<w:gridSpan w:val=\"{n}\"/>");
                    }
                    match slot {
                        Slot::Cell(_, _, d) if d > 1 => self.out += "<w:vMerge w:val=\"restart\"/>",
                        Slot::Below(_) => self.out += "<w:vMerge/>",
                        _ => {}
                    }
                    if head {
                        self.out += "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/>";
                    }
                    self.out += "</w:tcPr>";
                    let start = self.out.len();
                    if let Slot::Cell(cell, ..) = slot {
                        self.blocks(&cell.blocks, at.cell(w - 216, to - from, head));
                    }
                    // Every cell ends with a paragraph.
                    if self.out.len() == start || self.out.ends_with("</w:tbl>") {
                        self.out += "<w:p><w:pPr><w:pStyle w:val=\"TableText\"/></w:pPr></w:p>";
                    }
                    self.out += "</w:tc>";
                }
                self.out += "</w:tr>";
            }
            self.out += "</w:tbl>";
        }
        self.fresh = true;
        // Space below, as a table has none of its own.
        if at.tables == 0 && !self.note {
            self.out += "<w:p><w:pPr><w:spacing w:after=\"60\" w:line=\"120\" w:lineRule=\"exact\"/></w:pPr></w:p>";
        }
    }
}

// ---- ODT -------------------------------------------------------------------------------------------

const O: &str = "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" office:version=\"1.3\"";
const ODT: &str = "application/vnd.oasis.opendocument.text";

struct Open<'a> {
    places: HashMap<&'a str, usize>,
    drawn: &'a HashMap<usize, Drawn>,
    manner: Manner,
    tall: i32,
    ja: bool,
    out: String,
    /// Looks that are needed, by what they say, and their names.
    styles: HashMap<String, String>,
    made: String,
    /// The lists we are in: which kind, and the tag that is open.
    lists: Vec<(&'static str, &'static str)>,
    noted: usize,
    note: bool,
    link: bool,
    seen: HashSet<usize>,
    ids: usize,
    turn: bool,
    fresh: bool,
}

pub fn odt(doc: &Doc) -> Result<Vec<u8>, String> {
    let lang = language(doc);
    let vertical = doc.vertical && !paged(doc);
    let drawn = pictures(doc);
    let (wide, tall) = room(vertical);
    let mut o = Open {
        places: places(doc),
        drawn: &drawn,
        manner: manner(doc),
        tall,
        ja: lang.starts_with("ja") || lang.starts_with("zh"),
        out: String::new(),
        styles: HashMap::new(),
        made: String::new(),
        lists: Vec::new(),
        noted: 0,
        note: false,
        link: false,
        seen: HashSet::new(),
        ids: 0,
        turn: false,
        fresh: true,
    };
    let at = At::new(wide);
    if let Some(c) = doc.cover {
        let p = o.picture(&Shown { picture: c, ..Default::default() }, at);
        if !p.is_empty() {
            o.para("Standard", &p, Align::Center, at);
            o.turn = true;
        }
    }
    o.blocks(&doc.blocks, at);
    if o.out.is_empty() || o.out.ends_with("</table:table>") {
        o.out += "<text:p text:style-name=\"Standard\"/>";
    }
    let content = format!("{XML}<office:document-content {O}><office:font-face-decls><style:font-face style:name=\"Consolas\" svg:font-family=\"Consolas\"/></office:font-face-decls><office:automatic-styles>{}</office:automatic-styles><office:body><office:text>{}</office:text></office:body></office:document-content>", o.made, o.out);

    let mut files = String::new();
    let mut media: Vec<usize> = drawn.keys().copied().collect();
    media.sort();
    for i in &media {
        files += &format!("<manifest:file-entry manifest:full-path=\"Pictures/{i}.{}\" manifest:media-type=\"{}\"/>", ending(drawn[i].mime), drawn[i].mime);
    }
    let m = &doc.meta;
    let (title, author, time) = (escape(m.title.trim()), escape(m.author.trim()), now());
    let tongue = if lang.is_empty() { String::new() } else { format!("<dc:language>{lang}</dc:language>") };
    let mut zip = Pack::new(Vec::new());
    zip.add("mimetype", ODT.as_bytes(), false)?;
    zip.add("META-INF/manifest.xml", format!("{XML}<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\"><manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.3\" manifest:media-type=\"{ODT}\"/><manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/><manifest:file-entry manifest:full-path=\"styles.xml\" manifest:media-type=\"text/xml\"/><manifest:file-entry manifest:full-path=\"meta.xml\" manifest:media-type=\"text/xml\"/>{files}</manifest:manifest>").as_bytes(), true)?;
    zip.add("content.xml", content.as_bytes(), true)?;
    zip.add("styles.xml", odt_styles(&lang, vertical, o.manner).as_bytes(), true)?;
    zip.add("meta.xml", format!("{XML}<office:document-meta {O}><office:meta><meta:generator>Shorui</meta:generator><dc:title>{title}</dc:title><meta:initial-creator>{author}</meta:initial-creator><dc:creator>{author}</dc:creator><meta:creation-date>{0}</meta:creation-date><dc:date>{0}</dc:date>{tongue}</office:meta></office:document-meta>", time.trim_end_matches('Z')).as_bytes(), true)?;
    for i in media {
        zip.add(&format!("Pictures/{i}.{}", ending(drawn[&i].mime)), &drawn[&i].bytes, drawn[&i].mime == "image/svg+xml")?;
    }
    zip.finish()
}

fn odt_styles(lang: &str, vertical: bool, m: Manner) -> String {
    let (latin, asian) = fonts(lang, vertical, m);
    let faces: String = [latin, asian, "Consolas"].iter().collect::<std::collections::BTreeSet<_>>().iter().map(|f| format!("<style:font-face style:name=\"{f}\" svg:font-family=\"&apos;{f}&apos;\"/>")).collect();
    let (mut tongue, country) = (lang.split('-').next().unwrap_or(""), lang.split('-').next_back().filter(|c| c.len() == 2 && lang.len() > 2).unwrap_or("none").to_uppercase().replace("NONE", "none"));
    if tongue.is_empty() || matches!(tongue, "ja" | "zh" | "ko") {
        tongue = "en";
    }
    let east = match lang.get(..2) {
        Some("zh") => ("zh", "CN"),
        Some("ko") => ("ko", "KR"),
        _ => ("ja", "JP"),
    };
    let (pw, ph) = if vertical { (PAPER.1, PAPER.0) } else { PAPER };
    let pt = |n: i32| n as f32 / 20.0;
    let way = if leftward(lang) { "rl-tb" } else { "lr-tb" };
    let mut out = format!(
        "{XML}<office:document-styles {O}><office:font-face-decls>{faces}</office:font-face-decls><office:styles>\
        <style:default-style style:family=\"paragraph\"><style:paragraph-properties style:writing-mode=\"page\" style:tab-stop-distance=\"36pt\"/><style:text-properties style:font-name=\"{latin}\" fo:font-size=\"11pt\" fo:language=\"{tongue}\" fo:country=\"{country}\" style:font-name-asian=\"{asian}\" style:font-size-asian=\"11pt\" style:language-asian=\"{}\" style:country-asian=\"{}\"/></style:default-style>\
        <style:default-style style:family=\"graphic\"><style:graphic-properties/></style:default-style><style:default-style style:family=\"table\"><style:table-properties table:border-model=\"collapsing\"/></style:default-style>\
        <style:style style:name=\"Standard\" style:family=\"paragraph\" style:class=\"text\"><style:paragraph-properties fo:margin-bottom=\"{}\" fo:line-height=\"120%\"/></style:style>",
        east.0,
        east.1,
        if m.tight { "0pt" } else { "7pt" }
    );
    for n in 1..=6 {
        let size = SIZES[n] as f32 / 2.0;
        out += &format!("<style:style style:name=\"Heading_20_{n}\" style:display-name=\"Heading {n}\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:next-style-name=\"Standard\" style:default-outline-level=\"{n}\" style:class=\"text\"><style:paragraph-properties fo:margin-top=\"{}pt\" fo:margin-bottom=\"6pt\" fo:keep-with-next=\"always\"/><style:text-properties fo:font-size=\"{size}pt\" fo:font-weight=\"bold\" style:font-size-asian=\"{size}pt\" style:font-weight-asian=\"bold\"/></style:style>", if n == 1 { 18 } else { 12 });
    }
    for (name, paragraph, text) in [
        ("Indented", if lang.starts_with("ja") || lang.starts_with("zh") { "fo:text-indent=\"11pt\"" } else { "fo:text-indent=\"17pt\"" }, ""),
        ("Quotations", "fo:margin-left=\"28pt\" fo:margin-right=\"28pt\"", "<style:text-properties fo:color=\"#404040\"/>"),
        ("Preformatted_20_Text", "fo:background-color=\"#f3f1ec\" fo:line-height=\"100%\"", "<style:text-properties style:font-name=\"Consolas\" fo:font-size=\"9.5pt\" style:font-size-asian=\"9.5pt\"/>"),
        ("Table_20_Contents", "fo:margin-top=\"1pt\" fo:margin-bottom=\"1pt\" fo:line-height=\"100%\"", ""),
        ("List_20_Contents", "fo:margin-bottom=\"2pt\"", ""),
        ("Footnote", "fo:margin-bottom=\"0pt\" fo:line-height=\"100%\"", "<style:text-properties fo:font-size=\"9pt\" style:font-size-asian=\"9pt\"/>"),
    ] {
        out += &format!("<style:style style:name=\"{name}\" style:display-name=\"{}\" style:family=\"paragraph\" style:parent-style-name=\"Standard\"><style:paragraph-properties {paragraph}/>{text}</style:style>", name.replace("_20_", " "));
    }
    out += "<style:style style:name=\"Internet_20_link\" style:display-name=\"Internet link\" style:family=\"text\"><style:text-properties fo:color=\"#2d5f8b\" style:text-underline-style=\"solid\" style:text-underline-width=\"auto\" style:text-underline-color=\"font-color\"/></style:style>\
        <style:style style:name=\"Footnote_20_anchor\" style:display-name=\"Footnote anchor\" style:family=\"text\"><style:text-properties style:text-position=\"super 58%\"/></style:style><style:style style:name=\"Footnote_20_Symbol\" style:display-name=\"Footnote Symbol\" style:family=\"text\"/>\
        <text:outline-style style:name=\"Outline\">";
    (1..=10).for_each(|n| out += &format!("<text:outline-level-style text:level=\"{n}\" style:num-format=\"\"/>"));
    out += "</text:outline-style>";
    for name in ["Bullets", "Numbers"] {
        out += &format!("<text:list-style style:name=\"{name}\">");
        for n in 1..=10 {
            let place = format!("<style:list-level-properties text:list-level-position-and-space-mode=\"label-alignment\"><style:list-level-label-alignment text:label-followed-by=\"listtab\" text:list-tab-stop-position=\"{0}pt\" fo:text-indent=\"-18pt\" fo:margin-left=\"{0}pt\"/></style:list-level-properties>", 21 * n);
            out += &if name == "Bullets" { format!("<text:list-level-style-bullet text:level=\"{n}\" text:bullet-char=\"{}\">{place}</text:list-level-style-bullet>", ["•", "◦", "▪"][(n - 1) % 3]) } else { format!("<text:list-level-style-number text:level=\"{n}\" style:num-suffix=\".\" style:num-format=\"1\">{place}</text:list-level-style-number>") };
        }
        out += "</text:list-style>";
    }
    out += "<text:notes-configuration text:note-class=\"footnote\" text:citation-style-name=\"Footnote_20_Symbol\" text:citation-body-style-name=\"Footnote_20_anchor\" style:num-suffix=\" \" style:num-format=\"1\" text:start-value=\"0\" text:footnotes-position=\"page\" text:start-numbering-at=\"document\"/></office:styles>";
    let (wide, high, edge) = (pt(pw), pt(ph), pt(MARGIN));
    let (turned, way) = if vertical { ("landscape", "tb-rl") } else { ("portrait", way) };
    out + &format!("<office:automatic-styles><style:page-layout style:name=\"Page\"><style:page-layout-properties fo:page-width=\"{wide}pt\" fo:page-height=\"{high}pt\" style:print-orientation=\"{turned}\" fo:margin-top=\"{edge}pt\" fo:margin-bottom=\"{edge}pt\" fo:margin-left=\"{edge}pt\" fo:margin-right=\"{edge}pt\" style:writing-mode=\"{way}\"><style:footnote-sep style:width=\"0.5pt\" style:distance-before-sep=\"3pt\" style:distance-after-sep=\"3pt\" style:line-style=\"solid\" style:adjustment=\"left\" style:rel-width=\"25%\" style:color=\"#808080\"/></style:page-layout-properties></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name=\"Standard\" style:page-layout-name=\"Page\"/></office:master-styles></office:document-styles>")
}

impl<'a> Open<'a> {
    /// The name of a look: made the first time it is needed.
    fn style(&mut self, family: &str, parent: &str, inner: &str) -> String {
        let key = format!("{family}|{parent}|{inner}");
        if let Some(n) = self.styles.get(&key) {
            return n.clone();
        }
        let name = format!("S{}", self.styles.len() + 1);
        let parent = if parent.is_empty() { String::new() } else { format!(" style:parent-style-name=\"{parent}\"") };
        self.made += &format!("<style:style style:name=\"{name}\" style:family=\"{family}\"{parent}>{inner}</style:style>");
        self.styles.insert(key, name.clone());
        name
    }

    fn text(&mut self, t: &str, s: Style, at: At) -> String {
        let mut inner = String::new();
        pieces(t, |p| match p {
            Ok(t) => {
                let mut spaces = 0;
                let mut line = String::new();
                for c in t.chars() {
                    if c == ' ' {
                        spaces += 1;
                        continue;
                    }
                    match std::mem::take(&mut spaces) {
                        0 => {}
                        1 if !line.is_empty() || !inner.is_empty() => line.push(' '),
                        n => line += &format!("\0{n};"),
                    }
                    line.push(c);
                }
                if spaces > 0 {
                    line += &format!("\0{spaces};");
                }
                // Spaces next to a tag or in a row need one of their own.
                let mut parts = line.split('\0');
                inner += &escape(parts.next().unwrap_or(""));
                for p in parts {
                    let (n, rest) = p.split_once(';').unwrap_or(("1", p));
                    inner += &format!("<text:s text:c=\"{n}\"/>{}", escape(rest));
                }
            }
            Err('\t') => inner += "<text:tab/>",
            Err('\n') => inner += "<text:line-break/>",
            Err('\r') => {}
            Err(c) => inner.push(c),
        });
        let mut p = String::new();
        if s.code {
            p += " style:font-name=\"Consolas\"";
        }
        if s.bold || at.bold {
            p += " fo:font-weight=\"bold\" style:font-weight-asian=\"bold\" style:font-weight-complex=\"bold\"";
        }
        if s.italic {
            p += " fo:font-style=\"italic\" style:font-style-asian=\"italic\" style:font-style-complex=\"italic\"";
        }
        if s.strike {
            p += " style:text-line-through-style=\"solid\" style:text-line-through-type=\"single\"";
        }
        if let Some(c) = s.color {
            p += &format!(" fo:color=\"#{:06x}\"", c & 0xff_ffff);
        }
        if let Some(n) = at.size {
            p += &format!(" fo:font-size=\"{0}pt\" style:font-size-asian=\"{0}pt\"", n as f32 / 2.0);
        }
        if s.under {
            p += " style:text-underline-style=\"solid\" style:text-underline-width=\"auto\" style:text-underline-color=\"font-color\"";
        }
        if s.raised || s.lowered {
            p += &format!(" style:text-position=\"{} 58%\"", if s.raised { "super" } else { "sub" });
        }
        if p.is_empty() || inner.is_empty() {
            return inner;
        }
        let name = self.style("text", "", &format!("<style:text-properties{p}/>"));
        format!("<text:span text:style-name=\"{name}\">{inner}</text:span>")
    }

    fn inline(&mut self, text: &'a [Inline], at: At) -> String {
        let mut out = String::new();
        for i in text {
            match i {
                Inline::Text(t, s) => out += &self.text(t, *s, at),
                Inline::Break => out += "<text:line-break/>",
                Inline::Link(to, t) => {
                    let to = match to.strip_prefix('#') {
                        Some(n) => self.places.get(n).map(|n| format!("#a{n}")),
                        None => web(to),
                    };
                    match to.filter(|_| !self.link && !blank(t)) {
                        Some(to) => {
                            self.link = true;
                            out += &format!("<text:a xlink:type=\"simple\" xlink:href=\"{}\" text:style-name=\"Internet_20_link\" text:visited-style-name=\"Internet_20_link\">{}</text:a>", escape(&to), self.inline(t, at));
                            self.link = false;
                        }
                        None => out += &self.inline(t, at),
                    }
                }
                Inline::Anchor(n) => {
                    if let Some(n) = self.places.get(n.as_str()).copied().filter(|n| self.seen.insert(*n)) {
                        out += &format!("<text:bookmark text:name=\"a{n}\"/>");
                    }
                }
                Inline::Ruby(t, r) if r.trim().is_empty() => out += &self.inline(t, at),
                Inline::Ruby(t, r) => {
                    let name = self.style("ruby", "", "<style:ruby-properties style:ruby-align=\"distribute-space\" style:ruby-position=\"above\"/>");
                    out += &format!("<text:ruby text:style-name=\"{name}\"><text:ruby-base>{}</text:ruby-base><text:ruby-text>{}</text:ruby-text></text:ruby>", self.inline(t, at), escape(r.trim()));
                }
                Inline::Picture(s) => out += &self.picture(s, at),
                Inline::Note(b) if self.note => out += &self.text(&format!(" [{}]", words(b)), Style::default(), at),
                Inline::Note(b) => {
                    self.noted += 1;
                    let n = self.noted;
                    let (body, lists) = (std::mem::take(&mut self.out), std::mem::take(&mut self.lists));
                    let was = (self.link, self.turn, self.fresh);
                    (self.note, self.link, self.turn) = (true, false, false);
                    self.blocks(b, At::new(at.room.max(3000)));
                    if self.out.is_empty() {
                        self.out += "<text:p text:style-name=\"Footnote\"/>";
                    }
                    self.note = false;
                    (self.link, self.turn, self.fresh) = was;
                    self.lists = lists;
                    let note = std::mem::replace(&mut self.out, body);
                    out += &format!("<text:note text:id=\"ftn{n}\" text:note-class=\"footnote\"><text:note-citation>{n}</text:note-citation><text:note-body>{note}</text:note-body></text:note>");
                }
            }
        }
        out
    }

    fn picture(&mut self, s: &Shown, at: At) -> String {
        let Some(d) = self.drawn.get(&s.picture) else { return String::new() };
        let (w, h) = fit(d.size, s.width, ((at.room - at.left) as f32 / 20.0, self.tall as f32 / 20.0 - 20.0));
        self.ids += 1;
        let name = self.style("graphic", "", "<style:graphic-properties style:vertical-pos=\"top\" style:vertical-rel=\"baseline\" fo:border=\"none\" fo:padding=\"0pt\"/>");
        let alt = if s.alt.trim().is_empty() { String::new() } else { format!("<svg:desc>{}</svg:desc>", escape(s.alt.trim())) };
        format!("<draw:frame draw:style-name=\"{name}\" draw:name=\"Picture{}\" text:anchor-type=\"as-char\" svg:width=\"{w:.2}pt\" svg:height=\"{h:.2}pt\"><draw:image xlink:href=\"Pictures/{}.{}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>{alt}</draw:frame>", self.ids, s.picture, ending(d.mime))
    }

    fn look(&mut self, style: &str, align: Align, at: At, more: &str) -> String {
        let mut p = String::from(more);
        if std::mem::take(&mut self.turn) {
            p += " fo:break-before=\"page\"";
        }
        if at.left > 0 && self.lists.is_empty() {
            p += &format!(" fo:margin-left=\"{}pt\"", at.left as f32 / 20.0);
        }
        p += match align {
            Align::Start => "",
            Align::Center => " fo:text-align=\"center\"",
            Align::End => " fo:text-align=\"end\"",
            Align::Justify => " fo:text-align=\"justify\"",
        };
        if p.is_empty() { style.into() } else { self.style("paragraph", style, &format!("<style:paragraph-properties{p}/>")) }
    }

    fn para(&mut self, style: &str, text: &str, align: Align, at: At) {
        let name = self.look(style, align, at, "");
        self.out += &format!("<text:p text:style-name=\"{name}\">{text}</text:p>");
    }

    /// Lists hold nothing but paragraphs. For anything else they are closed and go on behind it.
    fn outside(&mut self, f: impl FnOnce(&mut Self)) {
        let mut lists = std::mem::take(&mut self.lists);
        lists.iter().rev().for_each(|l| self.out += &format!("</text:{}></text:list>", l.1));
        f(self);
        for l in &mut lists {
            l.1 = "list-header";
            self.out += &format!("<text:list text:style-name=\"{}\" text:continue-numbering=\"true\"><text:list-header>", l.0);
        }
        self.lists = lists;
    }

    fn blocks(&mut self, blocks: &'a [Block], at: At) {
        for b in blocks {
            let plain = if self.note { "Footnote" } else if at.tables > 0 { "Table_20_Contents" } else if !self.lists.is_empty() { "List_20_Contents" } else if at.quote { "Quotations" } else { "Standard" };
            let fresh = std::mem::take(&mut self.fresh);
            match b {
                Block::Heading(n, t) if !self.note => {
                    let n = (*n).clamp(1, 6);
                    let text = self.inline(t, At { size: None, bold: false, ..at });
                    let name = self.look(&format!("Heading_20_{n}"), Align::Start, at, "");
                    self.out += &format!("<text:h text:style-name=\"{name}\" text:outline-level=\"{n}\">{text}</text:h>");
                    self.fresh = true;
                }
                Block::Heading(_, t) => {
                    let text = self.inline(t, At { bold: true, ..at });
                    self.para(plain, &text, Align::Start, at);
                }
                Block::Para(t, a) => {
                    let text = self.inline(t, at);
                    let indent = plain == "Standard" && self.manner.indent && matches!(a, Align::Start | Align::Justify) && (!fresh || self.ja) && !t.is_empty();
                    self.para(if indent { "Indented" } else { plain }, &text, *a, at);
                    self.fresh = t.is_empty();
                }
                Block::Code(t) => {
                    let text = self.text(t.trim_end(), Style::default(), At { size: at.size.map(|s| s.min(19)), ..at });
                    self.para("Preformatted_20_Text", &text, Align::Start, at);
                }
                Block::Quote(b) => self.blocks(b, At { quote: true, ..at.in_by(567) }),
                Block::List(_, items) if items.is_empty() => {}
                Block::List(start, items) => {
                    let name = if start.is_some() { "Numbers" } else { "Bullets" };
                    self.out += &format!("<text:list text:style-name=\"{name}\">");
                    self.lists.push((name, "list-item"));
                    for (n, i) in items.iter().enumerate() {
                        self.out += &match start {
                            Some(s) if n == 0 => format!("<text:list-item text:start-value=\"{s}\">"),
                            _ => "<text:list-item>".into(),
                        };
                        if let Some(l) = self.lists.last_mut() {
                            l.1 = "list-item";
                        }
                        // The number needs a paragraph.
                        if !matches!(i.first(), Some(Block::Para(..) | Block::Heading(..) | Block::Code(_))) {
                            self.para("List_20_Contents", "", Align::Start, at);
                        }
                        self.blocks(i, at.in_by(425));
                        let tag = self.lists.last().map_or("list-item", |l| l.1);
                        self.out += &format!("</text:{tag}>");
                    }
                    self.lists.pop();
                    self.out += "</text:list>";
                }
                Block::Table(t) if at.tables >= DEEPEST => {
                    let text = self.text(&words(&t.rows.iter().flatten().flat_map(|c| c.blocks.clone()).collect::<Vec<_>>()), Style::default(), at);
                    self.para(plain, &text, Align::Start, at);
                }
                Block::Table(t) => self.outside(|o| o.table(t, at)),
                Block::Picture(s) => {
                    let p = self.picture(s, at);
                    if !p.is_empty() {
                        self.para(plain, &p, Align::Center, at);
                    }
                }
                Block::Rule => {
                    let side = (at.room - at.left) as f32 / 60.0;
                    let name = self.look("Standard", Align::Start, At { left: 0, ..at }, &format!(" fo:margin-left=\"{side:.1}pt\" fo:margin-right=\"{side:.1}pt\" fo:margin-bottom=\"14pt\" fo:border-bottom=\"0.75pt solid #a6a6a6\""));
                    self.out += &format!("<text:p text:style-name=\"{name}\"/>");
                    self.fresh = true;
                }
                Block::PageBreak => {
                    self.turn |= at.tables == 0 && !self.note && !self.out.is_empty();
                    self.fresh = true;
                }
            }
        }
    }

    fn table(&mut self, t: &'a Table, at: At) {
        let rows = grid(t);
        let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
        if wide == 0 {
            return;
        }
        if self.turn {
            self.para("Standard", "", Align::Start, at);
        }
        let pt = |n: i32| n as f32 / 20.0;
        for (from, to) in spans(wide) {
            let part: Vec<Vec<Slot>> = rows.iter().map(|r| r.get(from..to.min(r.len())).unwrap_or(&[]).to_vec()).collect();
            let wide = to - from;
            self.ids += 1;
            let widths = columns(&part, wide, at.room - at.left);
            let name = self.style("table", "", &format!("<style:table-properties style:width=\"{:.2}pt\" table:align=\"left\" fo:margin-left=\"{:.2}pt\" fo:margin-top=\"4pt\" fo:margin-bottom=\"10pt\"/>", pt(widths.iter().sum()), pt(at.left)));
            self.out += &format!("<table:table table:name=\"Table{}\" table:style-name=\"{name}\">", self.ids);
            for w in &widths {
                let name = self.style("table-column", "", &format!("<style:table-column-properties style:column-width=\"{:.2}pt\"/>", pt(*w)));
                self.out += &format!("<table:table-column table:style-name=\"{name}\"/>");
            }
            let pad = if wide > 10 { "2pt" } else { "4pt" };
            for (r, row) in part.iter().enumerate() {
                let head = r < t.head;
                if head && r == 0 {
                    self.out += "<table:table-header-rows>";
                }
                let looks = format!("<style:table-cell-properties fo:border=\"0.5pt solid #a6a6a6\" fo:padding-left=\"{pad}\" fo:padding-right=\"{pad}\" fo:padding-top=\"1pt\" fo:padding-bottom=\"1pt\"{}/>", if head { " fo:background-color=\"#f2f2f2\"" } else { "" });
                let name = self.style("table-cell", "", &looks);
                self.out += "<table:table-row>";
                let mut c = 0;
                for (slot, n) in cells(row, 0, wide) {
                    match slot {
                        Slot::Cell(cell, _, down) => {
                            let mut span = String::new();
                            if n > 1 || down > 1 {
                                span = format!(" table:number-columns-spanned=\"{n}\" table:number-rows-spanned=\"{down}\"");
                            }
                            self.out += &format!("<table:table-cell table:style-name=\"{name}\" office:value-type=\"string\"{span}>");
                            let start = self.out.len();
                            self.blocks(&cell.blocks, at.cell(widths[c..c + n].iter().sum::<i32>() - 160, wide, head));
                            if self.out.len() == start {
                                self.out += "<text:p text:style-name=\"Table_20_Contents\"/>";
                            }
                            self.out += "</table:table-cell>";
                            self.out += &"<table:covered-table-cell/>".repeat(n - 1);
                        }
                        Slot::Below(_) => self.out += &"<table:covered-table-cell/>".repeat(n),
                        // Covered here is the rest of a cell in the part before.
                        Slot::Empty | Slot::Covered => self.out += &format!("<table:table-cell table:style-name=\"{name}\" office:value-type=\"string\"><text:p text:style-name=\"Table_20_Contents\"/></table:table-cell>"),
                    }
                    c += n;
                }
                self.out += "</table:table-row>";
                if head && r + 1 == t.head.min(rows.len()) {
                    self.out += "</table:table-header-rows>";
                }
            }
            self.out += "</table:table>";
        }
        self.fresh = true;
    }
}

// ---- RTF -------------------------------------------------------------------------------------------

/// Letters as RTF has them: anything but plain ones by number.
fn rich(t: &str, out: &mut String) {
    for c in t.chars() {
        match c {
            '\\' | '{' | '}' => out.extend(['\\', c]),
            '\t' => *out += "\\tab ",
            '\n' => *out += "\\line ",
            '\u{a0}' => *out += "\\~",
            '\u{ad}' => *out += "\\-",
            '\u{2011}' => *out += "\\_",
            ' '..='~' => out.push(c),
            c if c.is_control() => {}
            c => c.encode_utf16(&mut [0; 2]).iter().for_each(|u| *out += &format!("\\u{}?", *u as i16)),
        }
    }
}

struct Rich<'a> {
    places: HashMap<&'a str, usize>,
    drawn: &'a HashMap<usize, Drawn>,
    manner: Manner,
    tall: i32,
    ja: bool,
    colors: Vec<u32>,
    lists: Vec<(usize, u32)>,
    note: bool,
    link: bool,
    seen: HashSet<usize>,
    turn: bool,
    fresh: bool,
}

/// What is ready as it is (a table), or a paragraph without its end.
type Piece = (bool, String);

pub fn rtf(doc: &Doc) -> Result<Vec<u8>, String> {
    let lang = language(doc);
    let vertical = doc.vertical && !paged(doc);
    let drawn: HashMap<usize, Drawn> = pictures(doc).into_iter().filter(|d| d.1.mime != "image/svg+xml").filter_map(|(i, d)| Some((i, if d.mime == "image/gif" { redrawn(&d.bytes, false)? } else { d }))).collect();
    let (wide, tall) = room(vertical);
    let mut r = Rich { places: places(doc), drawn: &drawn, manner: manner(doc), tall, ja: lang.starts_with("ja") || lang.starts_with("zh"), colors: vec![0x2d5f8b, 0xa6a6a6, 0x404040, 0xf2f2f2], lists: Vec::new(), note: false, link: false, seen: HashSet::new(), turn: false, fresh: true };
    let at = At::new(wide);
    let mut all = Vec::new();
    if let Some(c) = doc.cover {
        let p = r.picture(&Shown { picture: c, ..Default::default() }, at);
        if !p.is_empty() {
            let p = r.para(0, &p, Align::Center, at);
            all.push((false, p));
            r.turn = true;
        }
    }
    r.blocks(&doc.blocks, at, &mut all);
    // A table at the very end would swallow what closes the file.
    if all.last().is_none_or(|p| p.0) {
        all.push((false, "\\pard\\plain ".into()));
    }

    let (latin, asian) = fonts(&lang, vertical, r.manner);
    let set = match lang.get(..2) {
        Some("zh") => 134,
        Some("ko") => 129,
        _ => 128,
    };
    let (pw, ph) = if vertical { (PAPER.1, PAPER.0) } else { PAPER };
    let mut out = format!("{{\\rtf1\\ansi\\ansicpg1252\\uc1\\deff0\\stshfdbch1\\stshfloch0\\stshfhich0\n{{\\fonttbl{{\\f0\\fswiss\\fcharset0 {latin};}}{{\\f1\\fnil\\fcharset{set} {asian};}}{{\\f2\\fmodern\\fcharset0 Consolas;}}}}\n{{\\colortbl;");
    r.colors.iter().for_each(|c| out += &format!("\\red{}\\green{}\\blue{};", c >> 16 & 255, c >> 8 & 255, c & 255));
    out += "}\n{\\stylesheet{\\s0 Normal;}";
    (1..=6).for_each(|n| out += &format!("{{\\s{n}\\outlinelevel{}\\b\\fs{} heading {n};}}", n - 1, SIZES[n]));
    out += "{\\s7 Quote;}{\\s8\\f2 Code;}{\\s9\\fs18 footnote text;}}\n{\\*\\listtable";
    // Not every program starts a list again at 1, so each with numbers is one of its own.
    for id in 1..=r.lists.len() + 1 {
        let (nfc, level, start) = if id == 1 { (23, 9, 1) } else { (0, r.lists[id - 2].0, r.lists[id - 2].1) };
        out += &format!("{{\\list\\listtemplateid{id}\\listhybrid");
        for l in 0..9 {
            out += &format!("{{\\listlevel\\levelnfc{nfc}\\levelnfcn{nfc}\\leveljc0\\leveljcn0\\levelfollow0\\levelstartat{}\\levelindent0{{\\leveltext", if l == level { start } else { 1 });
            out += &if id == 1 { format!("\\'01\\u{}?;}}{{\\levelnumbers;}}", [8226, 9702, 9642][l % 3]) } else { format!("\\'02\\'0{l}.;}}{{\\levelnumbers\\'01;}}") };
            out += &format!("\\fi-360\\li{}}}", 425 * (l + 1));
        }
        out += &format!("\\listid{id}}}");
    }
    out += "}\n{\\*\\listoverridetable";
    (1..=r.lists.len() + 1).for_each(|id| out += &format!("{{\\listoverride\\listid{id}\\listoverridecount0\\ls{id}}}"));
    out += "}\n{\\info";
    for (tag, v) in [("title", if doc.meta.title.trim().is_empty() { title(doc) } else { doc.meta.title.clone() }), ("author", doc.meta.author.clone())] {
        if !v.trim().is_empty() {
            out += &format!("{{\\{tag} ");
            rich(v.trim(), &mut out);
            out.push('}');
        }
    }
    out += &format!("}}\n\\paperw{pw}\\paperh{ph}\\margl{MARGIN}\\margr{MARGIN}\\margt{MARGIN}\\margb{MARGIN}\\widowctrl\\ftnbj{}\\sectd{}\n", if vertical { "\\landscape" } else { "" }, if vertical { "\\lndscpsxn\\stextflow1" } else { "" });
    let last = all.len() - 1;
    for (i, (ready, p)) in all.into_iter().enumerate() {
        out += &p;
        if !ready && i < last {
            out += "\\par\n";
        }
    }
    out += "\\par}\n";
    Ok(out.into_bytes())
}

impl<'a> Rich<'a> {
    fn text(&mut self, t: &str, s: Style, at: At) -> String {
        let mut p = String::new();
        for (on, word) in [(s.code, "\\f2"), (s.bold || at.bold, "\\b"), (s.italic, "\\i"), (s.strike, "\\strike"), (s.under, "\\ul"), (s.raised, "\\super"), (s.lowered && !s.raised, "\\sub")] {
            if on {
                p += word;
            }
        }
        if let Some(c) = s.color {
            let c = c & 0xff_ffff;
            let n = self.colors.iter().position(|k| *k == c).unwrap_or_else(|| {
                // Black, if there are more than anyone needs.
                if self.colors.len() < 1000 {
                    self.colors.push(c);
                    self.colors.len() - 1
                } else {
                    usize::MAX
                }
            });
            p += &format!("\\cf{}", n.wrapping_add(1));
        } else if self.link {
            p += "\\ul\\cf1";
        }
        let mut inner = String::new();
        rich(t, &mut inner);
        if p.is_empty() { inner } else { format!("{{{p} {inner}}}") }
    }

    fn inline(&mut self, text: &'a [Inline], at: At) -> String {
        let mut out = String::new();
        for i in text {
            match i {
                Inline::Text(t, s) => out += &self.text(t, *s, at),
                Inline::Break => out += "\\line ",
                Inline::Link(to, t) => {
                    let to = match to.strip_prefix('#') {
                        Some(n) => self.places.get(n).map(|n| format!("\\\\l \"a{n}\"")),
                        None => web(to).map(|w| {
                            let mut to = String::new();
                            rich(&w, &mut to);
                            format!("\"{to}\"")
                        }),
                    };
                    match to.filter(|_| !self.link && !blank(t)) {
                        Some(to) => {
                            self.link = true;
                            out += &format!("{{\\field{{\\*\\fldinst{{HYPERLINK {to}}}}}{{\\fldrslt{{{}}}}}}}", self.inline(t, at));
                            self.link = false;
                        }
                        None => out += &self.inline(t, at),
                    }
                }
                Inline::Anchor(n) => {
                    if let Some(n) = self.places.get(n.as_str()).copied().filter(|n| self.seen.insert(*n)) {
                        out += &format!("{{\\*\\bkmkstart a{n}}}{{\\*\\bkmkend a{n}}}");
                    }
                }
                Inline::Ruby(t, r) => {
                    out += &self.inline(t, at);
                    if !r.trim().is_empty() {
                        out += &self.text(&format!("（{}）", r.trim()), Style::default(), at);
                    }
                }
                Inline::Picture(s) => out += &self.picture(s, at),
                Inline::Note(b) if self.note => out += &self.text(&format!(" [{}]", words(b)), Style::default(), at),
                Inline::Note(b) => {
                    let was = (self.link, self.turn, self.fresh);
                    (self.note, self.link, self.turn) = (true, false, false);
                    let mut parts = Vec::new();
                    // Tables don't go into notes.
                    self.blocks(b, At { tables: DEEPEST, ..At::new(at.room.max(3000)) }, &mut parts);
                    self.note = false;
                    (self.link, self.turn, self.fresh) = was;
                    let mut body = parts.into_iter().map(|p| p.1).collect::<Vec<_>>().join("\\par ");
                    if body.is_empty() {
                        body = "\\pard\\plain\\s9 ".into();
                    }
                    // The number goes behind what describes the first paragraph.
                    let cut = body.find(' ').map_or(0, |i| i + 1);
                    body.insert_str(cut, "{\\super\\chftn} ");
                    out += &format!("{{\\super\\chftn}}{{\\footnote {body}}}");
                }
            }
        }
        out
    }

    fn picture(&mut self, s: &Shown, at: At) -> String {
        let Some(d) = self.drawn.get(&s.picture) else { return String::new() };
        let (w, h) = fit(d.size, s.width, ((at.room - at.left) as f32 / 20.0, self.tall as f32 / 20.0 - 20.0));
        let kind = if d.mime == "image/png" { "pngblip" } else { "jpegblip" };
        let mut out = String::with_capacity(d.bytes.len() * 2 + 100);
        out += &format!("{{\\pict\\{kind}\\picw{}\\pich{}\\picwgoal{}\\pichgoal{} ", d.size.0, d.size.1, (w * 20.0) as i32, (h * 20.0) as i32);
        for b in d.bytes.iter() {
            out.extend([b >> 4, b & 15].map(|n| char::from_digit(n as u32, 16).unwrap_or('0')));
        }
        out.push('}');
        out
    }

    fn para(&mut self, style: u8, text: &str, align: Align, at: At) -> String {
        let mut p = format!("\\pard\\plain\\s{style}");
        if at.tables > 0 && !self.note {
            p += "\\intbl";
        }
        if std::mem::take(&mut self.turn) {
            p += "\\pagebb";
        }
        if (1..=6).contains(&style) {
            p += &format!("\\keepn\\sb{}\\sa120\\outlinelevel{}", if style == 1 { 360 } else { 240 }, style - 1);
        } else if at.tables > 0 || self.note || at.item.is_some() {
            p += "\\sa40";
        } else if !self.manner.tight {
            p += "\\sa140";
        }
        if !self.note && at.tables == 0 {
            p += "\\sl276\\slmult1";
        }
        let left = at.left;
        match at.item {
            Some((list, level)) => p += &format!("\\ls{list}\\ilvl{level}\\fi-360\\li{left}"),
            None if left > 0 => p += &format!("\\li{left}"),
            None => {}
        }
        p += match align {
            Align::Start => "\\ql",
            Align::Center => "\\qc",
            Align::End => "\\qr",
            Align::Justify => "\\qj",
        };
        let size = match style {
            1..=6 => SIZES[style as usize],
            8 => at.size.unwrap_or(19).min(19),
            9 => 18,
            _ => at.size.unwrap_or(SIZES[0]),
        };
        p += &format!("\\f{}\\fs{size}\\dbch\\af1\\loch{}{}", if style == 8 { 2 } else { 0 }, if (1..=6).contains(&style) { "\\b" } else { "" }, if style == 7 { "\\cf3" } else { "" });
        // For programs that don't know lists.
        let mark = match at.item {
            Some((1, _)) => "{\\listtext\\u8226?\\tab}".to_string(),
            Some((n, _)) => format!("{{\\listtext {}.\\tab}}", self.lists.get(n - 2).map_or(1, |l| l.1)),
            None => String::new(),
        };
        format!("{p} {mark}{text}")
    }

    fn blocks(&mut self, blocks: &'a [Block], mut at: At, out: &mut Vec<Piece>) {
        for b in blocks {
            let plain = if self.note { 9 } else if at.quote { 7 } else { 0 };
            let fresh = std::mem::take(&mut self.fresh);
            match b {
                Block::Heading(n, t) => {
                    let runs = self.inline(t, At { bold: self.note, ..at });
                    let p = self.para(if self.note { 9 } else { (*n).clamp(1, 6) }, &runs, Align::Start, at);
                    out.push((false, p));
                    self.fresh = true;
                }
                Block::Para(t, a) => {
                    let mut runs = self.inline(t, at);
                    if plain == 0 && at.tables == 0 && at.lists == 0 && self.manner.indent && matches!(a, Align::Start | Align::Justify) && (!fresh || self.ja) && !t.is_empty() {
                        runs = format!("\\fi{} {runs}", if self.ja { 220 } else { 340 });
                    }
                    let p = self.para(plain, &runs, *a, at);
                    out.push((false, p));
                    self.fresh = t.is_empty();
                }
                Block::Code(t) => {
                    let runs = self.text(&t.replace('\r', "").trim_end().to_string(), Style::default(), at);
                    let p = self.para(8, &runs, Align::Start, at);
                    out.push((false, p));
                }
                Block::Quote(b) => self.blocks(b, At { quote: true, ..at.in_by(567) }, out),
                Block::List(start, items) => {
                    let level = at.lists.min(8);
                    let list = match start {
                        None => 1,
                        Some(n) => {
                            if self.lists.len() < 1900 {
                                self.lists.push((level, (*n).min(32_767)));
                            }
                            self.lists.len() + 1
                        }
                    };
                    for i in items {
                        let inner = At { lists: at.lists + 1, item: Some((list, level)), ..at.in_by(425) };
                        if matches!(i.first(), Some(Block::Para(..) | Block::Heading(..) | Block::Code(_))) {
                            self.blocks(i, inner, out);
                        } else {
                            let p = self.para(plain, "", Align::Start, inner);
                            out.push((false, p));
                            self.blocks(i, At { item: None, ..inner }, out);
                        }
                        // Programs without lists show the number that is written.
                        if let (Some(_), Some(l)) = (start, self.lists.get_mut(list.wrapping_sub(2))) {
                            l.1 = l.1.wrapping_add(1);
                        }
                    }
                    if let (Some(n), Some(l)) = (start, self.lists.get_mut(list.wrapping_sub(2))) {
                        l.1 = (*n).min(32_767);
                    }
                }
                // Only tables in the text itself: programs differ on those in cells.
                Block::Table(t) if at.tables > 0 => {
                    for row in &t.rows {
                        let line = row.iter().map(|c| words(&c.blocks)).collect::<Vec<_>>().join("\t");
                        let runs = self.text(&line, Style::default(), at);
                        let p = self.para(plain, &runs, Align::Start, at);
                        out.push((false, p));
                    }
                }
                Block::Table(t) => self.table(t, at, out),
                Block::Picture(s) => {
                    let runs = self.picture(s, at);
                    if !runs.is_empty() {
                        let p = self.para(plain, &runs, Align::Center, at);
                        out.push((false, p));
                    }
                }
                Block::Rule => {
                    let side = (at.room - at.left) / 3;
                    let cell = if at.tables > 0 && !self.note { "\\intbl" } else { "" };
                    let turn = if std::mem::take(&mut self.turn) { "\\pagebb" } else { "" };
                    out.push((false, format!("\\pard\\plain{cell}{turn}\\li{}\\ri{side}\\sb120\\sa240\\brdrb\\brdrs\\brdrw15\\brsp20\\brdrcf2 ", at.left + side)));
                    self.fresh = true;
                }
                Block::PageBreak => {
                    self.turn |= at.tables == 0 && !self.note && !out.is_empty();
                    self.fresh = true;
                }
            }
            at.item = None;
        }
    }

    fn table(&mut self, t: &'a Table, at: At, out: &mut Vec<Piece>) {
        let rows = grid(t);
        let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
        if wide == 0 {
            return;
        }
        if self.turn || out.last().is_some_and(|p| p.0) {
            let p = self.para(0, "", Align::Start, at);
            out.push((false, p));
        }
        for (from, to) in spans(wide) {
            let part: Vec<Vec<Slot>> = rows.iter().map(|r| r.get(from..to.min(r.len())).unwrap_or(&[]).to_vec()).collect();
            let widths = columns(&part, to - from, at.room - at.left);
            if from > 0 {
                out.push((false, "\\pard\\plain ".into()));
            }
            let pad = if to - from > 10 { 40 } else { 100 };
            for (r, row) in part.iter().enumerate() {
                let head = r < t.head;
                let mut line = format!("\\trowd\\trgaph{pad}\\trleft{}\\trpaddl{pad}\\trpaddr{pad}\\trpaddfl3\\trpaddfr3{}", at.left, if head && t.head < 10 { "\\trkeep\\trhdr" } else { "" });
                let (mut body, mut c, mut x) = (String::new(), 0, at.left);
                for (slot, n) in cells(row, 0, to - from) {
                    let w: i32 = widths[c..c + n].iter().sum();
                    (c, x) = (c + n, x + w);
                    line += match slot {
                        Slot::Cell(_, _, d) if d > 1 => "\\clvmgf",
                        Slot::Below(_) => "\\clvmrg",
                        _ => "",
                    };
                    ['t', 'l', 'b', 'r'].iter().for_each(|s| line += &format!("\\clbrdr{s}\\brdrs\\brdrw10\\brdrcf2"));
                    line += &format!("{}\\cellx{x}", if head { "\\clcbpat4" } else { "" });
                    let mut parts = Vec::new();
                    if let Slot::Cell(cell, ..) = slot {
                        self.blocks(&cell.blocks, at.cell(w - 2 * pad, to - from, head), &mut parts);
                    }
                    if parts.is_empty() {
                        parts.push((false, "\\pard\\plain\\intbl ".into()));
                    }
                    body += &parts.into_iter().map(|p| p.1).collect::<Vec<_>>().join("\\par ");
                    body += "\\cell ";
                }
                out.push((true, format!("{line}\n{body}\\row\n")));
            }
        }
        out.push((false, "\\pard\\plain\\sl-120\\slmult0 ".into()));
        self.fresh = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            to_book::tests::{all_well, with},
            to_text::tests::{cell, deep, p, sample},
        },
        *,
    };
    use crate::books::{
        xml::{El, parse},
        zip::Zip,
    };

    fn each<'e>(e: &'e El, f: &mut dyn FnMut(&'e El)) {
        f(e);
        e.els().for_each(|k| each(k, f));
    }

    /// Word refuses a file for any of these.
    fn word(b: &[u8]) {
        all_well("w.docx", b);
        with("x.docx", b, |f| {
            let zip = Zip::open(f).unwrap();
            let rels = String::from_utf8(zip.read("word/_rels/document.xml.rels").unwrap()).unwrap();
            let x = parse(&String::from_utf8(zip.read("word/document.xml").unwrap()).unwrap());
            let order = |e: &El, names: &str| {
                let at: Vec<_> = e.els().map(|k| names.split(' ').position(|n| n == k.name).unwrap_or_else(|| panic!("{} in {}", k.name, e.name))).collect();
                assert!(at.windows(2).all(|w| w[0] < w[1]), "{} {:?}", e.name, e.els().map(|k| &k.name).collect::<Vec<_>>());
            };
            each(&x, &mut |e| match e.name.as_str() {
                "pPr" => order(e, "pStyle keepNext keepLines pageBreakBefore widowControl numPr pBdr shd tabs bidi snapToGrid spacing ind contextualSpacing jc textAlignment outlineLvl rPr sectPr"),
                "rPr" => order(e, "rStyle rFonts b bCs i iCs strike color spacing position sz szCs highlight u shd vertAlign rtl cs lang"),
                "tcPr" => order(e, "tcW gridSpan vMerge tcBorders shd vAlign"),
                "tblPr" => order(e, "tblStyle bidiVisual tblW jc tblInd tblBorders tblLayout tblCellMar tblLook"),
                "tc" => assert_eq!(e.els().last().unwrap().name, "p"),
                "tbl" => {
                    let k: Vec<_> = e.els().map(|k| k.name.as_str()).collect();
                    assert!(k.len() > 2 && k[..2] == ["tblPr", "tblGrid"] && k[2..].iter().all(|k| *k == "tr"));
                    assert!(e.els().nth(1).unwrap().els().count() <= 63);
                }
                "blip" => assert!(rels.contains(&format!("\"{}\"", e.attr("embed").unwrap()))),
                _ => {}
            });
        });
    }

    fn docs() -> [Doc; 4] {
        let wide = Table { head: 1, rows: (0..5).map(|r| (0..90).map(|c| cell("x", if c == 12 { 9 } else { 1 }, if r == 2 { 3 } else { 1 })).collect()).collect() };
        [sample(), deep(90), Doc::default(), Doc { blocks: vec![Block::Table(wide.clone()), Block::Table(wide)], vertical: true, ..Default::default() }]
    }

    #[test]
    fn docx_is_sound() {
        docs().iter().for_each(|d| word(&docx(d).unwrap()));
    }

    #[test]
    fn odt_is_sound() {
        for d in docs() {
            let b = odt(&d).unwrap();
            assert_eq!(&b[30..77], format!("mimetype{ODT}").as_bytes());
            assert_eq!(b[8..10], [0, 0]);
            all_well("a.odt", &b);
        }
    }

    #[test]
    fn rtf_is_sound() {
        for d in docs() {
            let b = rtf(&d).unwrap();
            assert!(b.starts_with(b"{\\rtf1") && b.iter().all(|c| (32..127).contains(c) || *c == b'\n'));
            let (mut open, mut skip) = (0i32, false);
            for (i, c) in b.iter().enumerate() {
                match c {
                    _ if skip => skip = false,
                    b'\\' => skip = true,
                    b'{' => open += 1,
                    b'}' => open -= 1,
                    _ => {}
                }
                assert!(open > 0 || i + 2 >= b.len());
            }
            assert_eq!(open, 0);
        }
        let mut s = String::new();
        rich("a{b}\\é😀", &mut s);
        assert_eq!(s, "a\\{b\\}\\\\\\u233?\\u-10179?\\u-8704?");
    }

    #[test]
    fn read_again() {
        use crate::convert::{from_office, from_text};
        let d = sample();
        for (name, b) in [("r.docx", docx(&d)), ("r.odt", odt(&d)), ("r.rtf", rtf(&d))] {
            let back = with(name, &b.unwrap(), |f| if name == "r.rtf" { from_text::rtf(f) } else { from_office::docx(f) }).unwrap();
            let all = format!("{:?}", back.blocks);
            for s in ["Heading(1, [Text(\"One & two\"", "Text(\"bold\", Style { bold: true", "Note([Para([Text(\"The <note>.\"", "Link(\"https://example.com/?a=1&b=2\"", "Text(\"deep\"", "Text(\"inner\"", "Picture(", "The end."] {
                assert!(all.contains(s), "{name}: {s}\n{all}");
            }
        }
        let _ = p("");
    }
}
