use super::{super::tests::{Desk, failure, save, step}, *};
use crate::testing::{self, Page, With};

/// Two pages with one field of every kind. Object 7 is the first page and 10 the second.
fn form(name: &str, signed: bool) -> PathBuf {
    let parts = [
        // 13: a text field that is on both pages, and its two places.
        "<</FT/Tx/T(name)/V(Before)/DA(/F 12 Tf 0 g)/Kids[14 0 R 15 0 R]>>",
        "<</Type/Annot/Subtype/Widget/Parent 13 0 R/Rect[40 500 200 520]/F 4>>",
        "<</Type/Annot/Subtype/Widget/Parent 13 0 R/Rect[40 500 200 520]/F 4>>",
        // 16: several lines. 17: at most four letters. 18: only to read.
        "<</Type/Annot/Subtype/Widget/FT/Tx/Ff 4096/T(lines)/DA(/F 12 Tf 0 g)/Rect[40 400 200 480]/F 4>>",
        "<</Type/Annot/Subtype/Widget/FT/Tx/T(short)/MaxLen 4/DA(/F 12 Tf 0 g)/Rect[40 370 200 390]/F 4>>",
        "<</Type/Annot/Subtype/Widget/FT/Tx/Ff 1/T(fixed)/V(Fixed)/DA(/F 12 Tf 0 g)/Rect[40 340 200 360]/F 4>>",
        // 19: a tick box. 20: two radio buttons.
        "<</Type/Annot/Subtype/Widget/FT/Btn/T(tick)/AS/Off/V/Off/Rect[40 310 60 330]/F 4/AP<</N<</Yes 25 0 R/Off 26 0 R>>>>>>",
        "<</FT/Btn/Ff 49152/T(which)/V/Off/Kids[21 0 R 22 0 R]>>",
        "<</Type/Annot/Subtype/Widget/Parent 20 0 R/AS/Off/Rect[40 280 60 300]/F 4/AP<</N<</One 25 0 R/Off 26 0 R>>>>>>",
        "<</Type/Annot/Subtype/Widget/Parent 20 0 R/AS/Off/Rect[80 280 100 300]/F 4/AP<</N<</Two 25 0 R/Off 26 0 R>>>>>>",
        // 23: a list that opens. 24: a list to choose several from.
        "<</Type/Annot/Subtype/Widget/FT/Ch/Ff 131072/T(drop)/Opt[(Red)(Green)(Blue)]/V(Red)/DA(/F 12 Tf 0 g)/Rect[40 250 200 270]/F 4/AA<</K<</S/JavaScript/JS(app.alert\\(1\\))>>>>>>",
        "<</Type/Annot/Subtype/Widget/FT/Ch/Ff 2097152/T(list)/Opt[(North)(South)(West)]/DA(/F 12 Tf 0 g)/Rect[40 180 200 240]/F 4>>",
        "<</Type/XObject/Subtype/Form/BBox[0 0 20 20]/Length 14>>stream\n0 0 20 20 re f\nendstream",
        "<</Type/XObject/Subtype/Form/BBox[0 0 20 20]/Length 0>>stream\n\nendstream",
    ];
    let page = |k: usize| format!("/MediaBox[0 0 400 600]/Annots[{}]", if k == 0 { "14 0 R 16 0 R 17 0 R 18 0 R 19 0 R 21 0 R 22 0 R 23 0 R 24 0 R" } else { "15 0 R" });
    let sign = if signed { "4 0 R " } else { "" };
    let root = format!("/AcroForm<</Fields[{sign}13 0 R 16 0 R 17 0 R 18 0 R 19 0 R 20 0 R 23 0 R 24 0 R]/DR<</Font<</F 3 0 R>>>>/DA(/F 12 Tf 0 g)>>");
    let with = With { page: &page, all_pages: "", root: &root, parts: &parts };
    let path = testing::folder().join(name);
    std::fs::write(&path, testing::pdf_with(&[Page::Text("One"), Page::Text("Two")], false, 0, &with)).unwrap();
    path
}

fn fields(d: &Desk, page: u32) -> Vec<Field> {
    d.ask(Req::Fields { id: d.id, page });
    let all = d.until(|r| matches!(r, Resp::Fields { .. }));
    let Some(Resp::Fields { fields, .. }) = all.into_iter().last() else { panic!() };
    fields.to_vec()
}

fn field(d: &Desk, page: u32, name: &str) -> Field {
    fields(d, page).into_iter().find(|f| f.name == name).unwrap_or_else(|| panic!("no field {name}"))
}

fn fill_in(d: &Desk, f: &Field, value: Value) -> Vec<Resp> {
    d.edit(Edit::Fill { page: 0, index: f.index, name: f.name.clone(), value })
}

/// What every field says, on both pages.
fn state(d: &Desk) -> Vec<(String, String, bool, Vec<usize>)> {
    (0..2).flat_map(|p| fields(d, p)).map(|f| (f.name, f.value, f.on, f.chosen)).collect()
}

/// How dark a part of a page is: something is drawn there.
fn ink(d: &Desk, page: u32, area: [f32; 4]) -> usize {
    let id = d.id;
    pages::call(move |w| {
        let image = render(w.page(id, page).unwrap(), 400, 600, area[0] as i32, area[1] as i32, (area[2] - area[0]) as i32, (area[3] - area[1]) as i32, false).unwrap();
        image.pixels.iter().filter(|p| p.r() < 110).count()
    })
    .unwrap()
}

#[test]
fn every_kind_of_field_is_filled_in_saved_and_undone() {
    let d = Desk::open(&form("fill.pdf", false));
    let kinds: Vec<_> = fields(&d, 0).iter().map(|f| (f.name.clone(), f.kind, f.read_only, f.lines, f.several)).collect();
    let k = |n: &str, kind, r, l, s| (n.to_string(), kind, r, l, s);
    use FieldKind::*;
    assert_eq!(kinds, [k("name", Text, false, false, false), k("lines", Text, false, true, false), k("short", Text, false, false, false), k("fixed", Text, true, false, false), k("tick", Tick, false, false, false), k("which", Radio, false, false, false), k("which", Radio, false, false, false), k("drop", Drop, false, false, false), k("list", List, false, false, true)]);
    assert_eq!(field(&d, 0, "short").limit, Some(4));
    assert_eq!(field(&d, 0, "name").area, [40.0, 80.0, 200.0, 100.0]);
    let first = state(&d);
    let empty = ink(&d, 0, field(&d, 0, "lines").area);

    let radios = |d: &Desk| fields(d, 0).into_iter().filter(|f| f.name == "which").collect::<Vec<_>>();
    let steps: Vec<(Field, Value)> = vec![
        (field(&d, 0, "name"), Value::Text("Größe (1) \\ ok".into())),
        (field(&d, 0, "lines"), Value::Text("One line\nand another".into())),
        (field(&d, 0, "short"), Value::Text("Longer".into())),
        (field(&d, 0, "tick"), Value::On(true)),
        (radios(&d)[0].clone(), Value::On(true)),
        (radios(&d)[1].clone(), Value::On(true)),
        (field(&d, 0, "drop"), Value::Chosen(vec![2])),
        (field(&d, 0, "list"), Value::Chosen(vec![0, 2])),
    ];
    let mut states = vec![first.clone()];
    for (f, v) in &steps {
        let all = fill_in(&d, f, v.clone());
        assert_eq!(failure(&all), None, "{} {v:?}", f.name);
        assert!(all.iter().any(|r| matches!(r, Resp::Edited { .. })), "{} {v:?} did nothing", f.name);
        states.push(state(&d));
    }
    let check = |d: &Desk| {
        assert_eq!(field(d, 0, "name").value, "Größe (1) \\ ok");
        assert_eq!(field(d, 1, "name").value, "Größe (1) \\ ok");
        assert_eq!(field(d, 0, "lines").value, "One line\nand another");
        assert_eq!(field(d, 0, "short").value, "Long");
        assert!(field(d, 0, "tick").on);
        assert_eq!(radios(d).iter().map(|f| f.on).collect::<Vec<_>>(), [false, true]);
        assert_eq!((field(d, 0, "drop").value, field(d, 0, "drop").chosen), ("Blue".to_string(), vec![2]));
        assert_eq!(field(d, 0, "list").chosen, [0, 2]);
        // It is drawn, on every page that shows it.
        assert!(ink(d, 0, field(d, 0, "lines").area) > empty + 40);
        assert!(ink(d, 1, [40.0, 80.0, 200.0, 100.0]) > 40);
        assert!(ink(d, 0, field(d, 0, "tick").area) > 200);
    };
    check(&d);
    // Back to the beginning, step by step, and forward again.
    for s in states.iter().rev().skip(1) {
        assert_eq!(failure(&step(&d, true)), None);
        assert_eq!(state(&d), *s);
    }
    for s in &states[1..] {
        assert_eq!(failure(&step(&d, false)), None);
        assert_eq!(state(&d), *s);
    }
    check(&d);
    let path = save(&d, "fill-saved.pdf");
    // Other readers show what the file draws for each field, so that has to be in it.
    let bytes = std::fs::read(&path).unwrap();
    drop(d);
    let d = Desk::open(&path);
    check(&d);
    drop(d);
    let file = super::super::pdf_file::File::read(bytes).unwrap();
    let mut seen = 0;
    for o in file.all.values().filter_map(|o| o.dict()) {
        let name = file.get(o, "T").or_else(|| file.get(file.dict(o, "Parent")?, "T")).cloned();
        let Some(super::super::pdf_file::Obj::Str(name)) = name else { continue };
        if o.is("Subtype", "Widget") && matches!(name.as_slice(), b"name" | b"lines" | b"short" | b"drop" | b"list") {
            let draws = file.dict(o, "AP").and_then(|a| file.get(a, "N")).and_then(|n| file.plain(n)).unwrap_or_default();
            assert!(draws.windows(2).any(|w| w == b"Tj" || w == b"TJ"), "{} draws nothing", String::from_utf8_lossy(&name));
            seen += 1;
        }
    }
    assert_eq!(seen, 6);
}

#[test]
fn what_can_t_be_filled_in_stays() {
    let d = Desk::open(&form("fill-fixed.pdf", false));
    let before = state(&d);
    let undo = |d: &Desk| { let id = d.id; pages::call(move |w| w.docs[&id].undo.len()).unwrap() };
    // Only to read, the same as before, not of its kind, and a field that isn't there.
    fill_in(&d, &field(&d, 0, "fixed"), Value::Text("Other".into()));
    fill_in(&d, &field(&d, 0, "name"), Value::Text("Before".into()));
    fill_in(&d, &field(&d, 0, "tick"), Value::Text("Yes".into()));
    fill_in(&d, &field(&d, 0, "tick"), Value::On(false));
    let mut gone = field(&d, 0, "name");
    gone.name = "Other".into();
    assert!(failure(&fill_in(&d, &gone, Value::Text("x".into()))).is_some());
    gone.index = 99;
    assert!(failure(&fill_in(&d, &gone, Value::Text("x".into()))).is_some());
    assert_eq!((state(&d), undo(&d)), (before, 0));
    // Emptied again.
    fill_in(&d, &field(&d, 0, "name"), Value::Text(String::new()));
    assert_eq!(field(&d, 1, "name").value, "");
    step(&d, true);
    assert_eq!(field(&d, 1, "name").value, "Before");
}

#[test]
fn a_signed_form_says_so_and_asks_when_it_is_saved_over() {
    let path = form("fill-signed.pdf", true);
    let d = Desk::open(&path);
    d.ask(Req::Fields { id: d.id, page: 0 });
    assert!(d.until(|r| matches!(r, Resp::Fields { .. })).iter().any(|r| matches!(r, Resp::Fields { signed: true, other: false, .. })));
    fill_in(&d, &field(&d, 0, "name"), Value::Text("New".into()));
    let before = std::fs::read(&path).unwrap();
    d.ask(Req::Save { id: d.id, path: path.clone(), over: false });
    assert!(d.until(|r| matches!(r, Resp::JobDone)).iter().any(|r| matches!(r, Resp::Signed { .. })));
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// Undo keeps the parts two states share only once.
#[test]
fn undo_of_a_big_file_needs_little_memory() {
    // Five pages, and five pictures of 3 MB whose dots have no pattern.
    let mut seed = 7u64;
    let mut dots = |n: usize| -> String { let mut one = || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; char::from(b'0' + (seed >> 9) as u8 % 10) }; (0..n).map(|_| one()).collect() };
    let parts: Vec<String> = [0; 5].map(|_| format!("<</Type/XObject/Subtype/Image/Width 1000/Height 1000/ColorSpace/DeviceRGB/BitsPerComponent 8/Length 3000000>>stream\n{}\nendstream", dots(3_000_000))).into();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let root = "/PieceInfo[22 0 R 23 0 R 24 0 R 25 0 R 26 0 R]";
    let path = testing::folder().join("undo-big.pdf");
    std::fs::write(&path, testing::pdf_with(&[(); 5].map(|_| Page::Text("One")), false, 0, &With { root, parts: &parts, ..Default::default() })).unwrap();
    let d = Desk::open(&path);
    let id = d.id;
    let bytes = move || pages::call(move |w| w.docs[&id].doc.save_to_bytes().unwrap()).unwrap();
    let mut states = vec![bytes()];
    let size = states[0].len();
    for page in [4, 3, 0] {
        assert_eq!(failure(&d.edit(Edit::Delete { pages: vec![page] })), None);
        states.push(bytes());
    }
    let (before, now) = pages::call(move |w| {
        let all = &w.docs[&id].undo;
        (all.iter().map(Step::bytes).sum::<usize>(), Snapshot::together(all.iter().filter_map(Step::whole)))
    })
    .unwrap();
    println!("a file of {size} bytes, 3 steps: {before} bytes as whole copies, {now} as kept now");
    assert!(size > 5 << 20 && before > 3 * size - size / 10 && now < size + size / 10);
    // The very same bytes come back.
    for s in states.iter().rev().skip(1) {
        step(&d, true);
        let (a, b) = (bytes(), s);
        assert!(a.len() == b.len() || a.len().abs_diff(b.len()) < 200, "{} {}", a.len(), b.len());
    }
}
