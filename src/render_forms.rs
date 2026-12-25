//! Filling in the forms of a PDF. PDFium writes the values and draws the fields anew, so that every reader shows them.
//! What a PDF wants to run by itself (JavaScript) is never run: Shorui gives PDFium nothing to run it with.

use std::os::raw::{c_uint, c_ulong};

use super::*;

const ANNOT_WIDGET: c_int = 20;
/// Not seen, or only when printed.
const HIDDEN: c_int = 1 | 2 | 32;
/// Beginnings of names of fields, in case the notes of a page were changed meanwhile.
const MANY: usize = 4000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FieldKind {
    Text,
    Tick,
    Radio,
    /// A list that opens.
    Drop,
    List,
}

/// A place on a page to fill in.
#[derive(Clone, Debug)]
pub struct Field {
    /// Its number among the page's notes and fields.
    pub index: c_int,
    /// In points from the top-left corner.
    pub area: [f32; 4],
    pub kind: FieldKind,
    pub name: String,
    pub value: String,
    pub on: bool,
    pub options: Vec<String>,
    pub chosen: Vec<usize>,
    pub read_only: bool,
    pub lines: bool,
    pub password: bool,
    /// In a list that opens, something else can be typed.
    pub free: bool,
    /// More than one can be chosen.
    pub several: bool,
    /// The most letters it takes.
    pub limit: Option<usize>,
    /// How large its letters are, 0 if the reader decides.
    pub size: f32,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Text(String),
    On(bool),
    Chosen(Vec<usize>),
}

/// Reads one of PDFium's texts: asked for its length first.
fn said(get: impl Fn(*mut FPDF_WCHAR, c_ulong) -> c_ulong) -> String {
    let len = get(std::ptr::null_mut(), 0) as usize;
    let mut buf = vec![0u16; len / 2 + 1];
    get(buf.as_mut_ptr(), (buf.len() * 2) as _);
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

impl PdfForms<'_> {
    /// One field of the page. None if it is something else, a button for commands or a signature.
    fn field(&self, index: c_int) -> Option<Field> {
        let (b, form) = (self.page.bindings(), self.form);
        unsafe {
            let a = b.FPDFPage_GetAnnot(self.handle, index);
            if a.is_null() {
                return None;
            }
            let read = || {
                if b.FPDFAnnot_GetSubtype(a) != ANNOT_WIDGET || b.FPDFAnnot_GetFlags(a) & HIDDEN != 0 {
                    return None;
                }
                let flags = b.FPDFAnnot_GetFormFieldFlags(form, a);
                let bit = |n: u32| flags & 1 << (n - 1) != 0;
                // As PDFium numbers them.
                let kind = match b.FPDFAnnot_GetFormFieldType(form, a) {
                    2 => FieldKind::Tick,
                    3 => FieldKind::Radio,
                    4 => FieldKind::Drop,
                    5 => FieldKind::List,
                    6 => FieldKind::Text,
                    _ => return None,
                };
                let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
                if !b.is_true(b.FPDFAnnot_GetRect(a, &mut r)) {
                    return None;
                }
                let lie = Lie::of(self.page).ok()?;
                let list = matches!(kind, FieldKind::Drop | FieldKind::List);
                let count = if list { b.FPDFAnnot_GetOptionCount(form, a).clamp(0, 5000) } else { 0 };
                let (mut size, mut limit) = (0.0, 0.0);
                b.FPDFAnnot_GetFontSize(form, a, &mut size);
                let limited = kind == FieldKind::Text && b.is_true(b.FPDFAnnot_GetNumberValue(a, "MaxLen", &mut limit));
                Some(Field {
                    index,
                    area: between(lie.to_view([r.left, r.bottom]), lie.to_view([r.right, r.top])),
                    kind,
                    name: said(|p, n| b.FPDFAnnot_GetFormFieldName(form, a, p, n)),
                    value: said(|p, n| b.FPDFAnnot_GetFormFieldValue(form, a, p, n)).replace("\r\n", "\n").replace('\r', "\n"),
                    on: matches!(kind, FieldKind::Tick | FieldKind::Radio) && b.is_true(b.FPDFAnnot_IsChecked(form, a)),
                    options: (0..count).map(|k| said(|p, n| b.FPDFAnnot_GetOptionLabel(form, a, k, p, n))).collect(),
                    chosen: (0..count).filter(|k| b.is_true(b.FPDFAnnot_IsOptionSelected(form, a, *k))).map(|k| k as usize).collect(),
                    read_only: bit(1) || b.FPDFAnnot_GetFlags(a) & 64 != 0,
                    lines: kind == FieldKind::Text && bit(13),
                    password: kind == FieldKind::Text && bit(14),
                    free: kind == FieldKind::Drop && bit(19),
                    several: kind == FieldKind::List && bit(22),
                    limit: (limited && limit >= 1.0).then_some(limit as usize),
                    size,
                })
            };
            let f = read();
            b.FPDFPage_CloseAnnot(a);
            f
        }
    }

    fn all(&self) -> Vec<Field> {
        let count = unsafe { self.page.bindings().FPDFPage_GetAnnotCount(self.handle) };
        (0..count).filter_map(|k| self.field(k)).take(MANY).collect()
    }

    /// On how many places the field is shown.
    fn places(&self, index: c_int) -> c_int {
        let b = self.page.bindings();
        unsafe {
            let a = b.FPDFPage_GetAnnot(self.handle, index);
            let n = b.FPDFAnnot_GetFormControlCount(self.form, a);
            b.FPDFPage_CloseAnnot(a);
            n
        }
    }

    /// Does what a person at the field would do.
    fn put(&self, f: &Field, value: &Value) -> bool {
        let (b, form, page) = (self.page.bindings(), self.form, self.handle);
        unsafe {
            let a = b.FPDFPage_GetAnnot(page, f.index);
            if a.is_null() {
                return false;
            }
            let there = b.is_true(b.FORM_SetFocusedAnnot(form, a));
            b.FPDFPage_CloseAnnot(a);
            let done = there && match value {
                Value::Text(t) => {
                    let mut wide: Vec<u16> = t.replace("\r\n", "\n").replace('\n', "\r").encode_utf16().collect();
                    wide.push(0);
                    b.FORM_SelectAllText(form, page);
                    b.FORM_ReplaceSelection(form, page, wide.as_ptr());
                    true
                }
                // Space, as on the keyboard.
                Value::On(on) => *on == f.on || b.is_true(b.FORM_OnChar(form, page, 32, 0)),
                Value::Chosen(which) if f.kind == FieldKind::Drop => which.first().is_some_and(|k| b.is_true(b.FORM_SetIndexSelected(form, page, *k as c_int, 1))),
                Value::Chosen(which) => {
                    if !f.several {
                        which.first().is_some_and(|k| b.is_true(b.FORM_SetIndexSelected(form, page, *k as c_int, 1)))
                    } else {
                        (0..f.options.len()).for_each(|k| { b.FORM_SetIndexSelected(form, page, k as c_int, which.contains(&k) as _); });
                        true
                    }
                }
            };
            b.FORM_ForceToKillFocus(form);
            done
        }
    }
}

/// A page whose fields PDFium knows, until it is dropped.
struct PdfForms<'a> {
    page: &'a PdfPage<'static>,
    handle: FPDF_PAGE,
    form: FPDF_FORMHANDLE,
}

impl<'a> PdfForms<'a> {
    fn of(doc: &PdfDocument<'static>, page: &'a PdfPage<'static>) -> Option<Self> {
        let b = page.bindings();
        let (form, handle) = (b.get_handle_from_form(doc.form()?), b.get_handle_from_page(page));
        unsafe { b.FORM_OnAfterLoadPage(handle, form) };
        Some(Self { page, handle, form })
    }
}

impl Drop for PdfForms<'_> {
    fn drop(&mut self) {
        unsafe { self.page.bindings().FORM_OnBeforeClosePage(self.handle, self.form) };
    }
}

/// A form of the other kind, which PDFium shows only a likeness of. Other readers wouldn't see what is filled in.
fn other_kind(doc: &PdfDocument<'static>) -> bool {
    doc.form().is_some_and(|f| matches!(f.form_type(), PdfFormType::XfaFull | PdfFormType::XfaForeground))
}

impl Worker {
    pub(super) fn fields(&mut self, id: DocId, page: u32) {
        let Some(d) = self.docs.get(&id) else { return };
        let (epoch, signed, other) = (d.epoch, d.signed, other_kind(&d.doc));
        let fields = d.doc.pages().get(page as PdfPageIndex).ok().and_then(|p| Some(PdfForms::of(&d.doc, &p)?.all())).unwrap_or_default();
        self.send(Resp::Fields { id, epoch, page, fields: Arc::new(fields), signed, other });
    }

    /// Fills in one field. Its undo step is the value before, or the whole document where a person couldn't put that back.
    pub(super) fn fill(&mut self, id: DocId, page: u32, index: c_int, name: Option<&str>, value: Value) -> Result<Option<(Step, Changed)>, PdfiumError> {
        self.drop_pages(id);
        let gone = || PdfiumError::IoError(std::io::Error::other(tr(NOT_THERE)));
        let d = self.docs.get(&id).ok_or_else(gone)?;
        if other_kind(&d.doc) {
            return Err(PdfiumError::IoError(std::io::Error::other(tr(OTHER))));
        }
        let mut p = d.doc.pages().get(page as PdfPageIndex)?;
        p.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
        let forms = PdfForms::of(&d.doc, &p).ok_or_else(gone)?;
        let f = forms.field(index).filter(|f| name.is_none_or(|n| n == f.name)).ok_or_else(gone)?;
        if f.read_only {
            return Ok(None);
        }
        let old = match (&value, f.kind) {
            (Value::Text(_), FieldKind::Text) => Some(Value::Text(f.value.clone())),
            (Value::Text(_), FieldKind::Drop) if f.free => Some(Value::Text(f.value.clone())),
            (Value::On(_), FieldKind::Tick) => Some(Value::On(f.on)),
            (Value::On(true), FieldKind::Radio) => None,
            (Value::Chosen(_), FieldKind::Drop) if f.free => Some(Value::Text(f.value.clone())),
            (Value::Chosen(c), FieldKind::Drop) if c.len() == 1 => (f.chosen.len() == 1).then(|| Value::Chosen(f.chosen.clone())),
            (Value::Chosen(_), FieldKind::List) => (f.several || f.chosen.len() == 1).then(|| Value::Chosen(f.chosen.clone())),
            _ => return Ok(None),
        };
        let same = match &value {
            Value::Text(t) => *t == f.value,
            Value::On(on) => *on == f.on,
            Value::Chosen(c) => *c == f.chosen,
        };
        if same {
            return Ok(None);
        }
        // Of radio buttons, the one that was on before.
        let was = (f.kind == FieldKind::Radio).then(|| forms.all().into_iter().find(|o| o.kind == f.kind && o.name == f.name && o.on)).flatten();
        let back = match (&was, old) {
            (Some(o), _) => Step::Fill { page, index: o.index, value: Value::On(true) },
            (None, Some(value)) => Step::Fill { page, index, value },
            (None, None) => Step::Restore(Snapshot::of(&self.snapshot(id)?), Shift::In(Vec::new())),
        };
        let done = forms.put(&f, &value);
        let now = forms.field(index).ok_or_else(gone)?;
        let took = match &value {
            Value::Text(_) => now.value != f.value,
            Value::On(on) => now.on == *on,
            Value::Chosen(c) => now.chosen == *c,
        };
        if !done || !took {
            return Err(PdfiumError::IoError(std::io::Error::other(tr(key("The field doesn't take that.")))));
        }
        // It may be shown on other pages too.
        let here = forms.all().iter().filter(|o| o.name == f.name).count();
        let pages = if forms.places(index) as usize > here { (0..d.doc.pages().len() as u32).collect() } else { vec![page] };
        Ok(Some((back, Changed::Pages(pages))))
    }
}

pub const OTHER: &str = key("This form is of a kind (XFA) that Shorui can only show, not fill in.");

/// How wide the letters of a font every reader has are, by their codes.
pub(super) fn known_widths(pdfium: &'static Pdfium, name: &str) -> Option<Vec<f64>> {
    let doc = pdfium.create_new_pdf().ok()?;
    let b = doc.bindings();
    unsafe {
        let font = b.FPDFText_LoadStandardFont(b.get_handle_from_document(&doc), name);
        if font.is_null() {
            return None;
        }
        let all = (0..256).map(|c| {
            let mut w = 0.0;
            if b.is_true(b.FPDFFont_GetGlyphWidth(font, c as c_uint, 1000.0, &mut w)) { f64::from(w) } else { 0.0 }
        });
        let all: Vec<f64> = all.collect();
        b.FPDFFont_Close(font);
        all[32..127].iter().any(|w| *w > 0.0).then_some(all)
    }
}

#[cfg(all(test, windows))]
#[path = "forms_tests.rs"]
mod tests;
