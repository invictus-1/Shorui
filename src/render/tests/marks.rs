//! Marks on pages, looked at in the saved file as any reader would see them.

use super::*;
use crate::render::marks::{Change, Item, Mark, Shape, What, around};

const RED: [u8; 3] = [225, 29, 72];
const BLUE: [u8; 3] = [37, 99, 235];
/// Dots to a point in the pictures.
const S: i32 = 2;

fn items(d: &Desk, page: u32) -> Vec<Item> {
    d.ask(Req::Marks { id: d.id, page });
    match d.until(|r| matches!(r, Resp::Marks { .. })).pop() {
        Some(Resp::Marks { items, .. }) => items.to_vec(),
        _ => unreachable!(),
    }
}

/// Changes something that has to work.
fn change(d: &Desk, change: Change) {
    let said = d.edit(Edit::Mark(change));
    assert!(failure(&said).is_none(), "{:?}", failure(&said));
    assert!(matches!(&said[..], [Resp::Edited { pages: Some(_), .. }, Resp::EditDone { .. }]));
}

fn shape(shape: Shape, from: [f32; 2], to: [f32; 2]) -> Mark {
    Mark::Shape { shape, from, to, color: RED, width: 4.0 }
}

fn text(at: [f32; 2], wide: f32, text: &str) -> Mark {
    Mark::Text { at, wide, text: text.into(), size: 20.0, color: BLUE, quarters: 0 }
}

fn seen(bytes: Vec<u8>, page: i32) -> ColorImage {
    pages::call(move |w| {
        let doc = w.pdfium.load_pdf_from_byte_vec(bytes, None).unwrap();
        let p = doc.pages().get(page).unwrap();
        let (wide, high) = (p.width().value as i32 * S, p.height().value as i32 * S);
        render(&p, wide, high, 0, 0, wide, high, false).unwrap()
    })
    .unwrap()
}

/// The page as it is now, in a file of its own.
fn picture(d: &Desk, page: u32) -> ColorImage {
    seen(pages::bytes(d.id).unwrap().0, page as i32)
}

fn is(i: &ColorImage, at: [f32; 2], rgb: [u8; 3]) -> bool {
    let [r, g, b, _] = i.pixels[(at[0] * S as f32) as usize + (at[1] * S as f32) as usize * i.size[0]].to_array();
    [r, g, b].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) < 12)
}

/// The part of the picture that isn't white, in points.
fn inked(i: &ColorImage) -> Option<[f32; 4]> {
    let dots = i.pixels.iter().enumerate().filter(|(_, p)| p.r() < 200 || p.g() < 200);
    around(dots.map(|(k, _)| [(k % i.size[0]) as f32 / S as f32, (k / i.size[0]) as f32 / S as f32]))
}

fn blank(name: &str, page: &dyn Fn(usize) -> String, count: usize, parts: &[&str]) -> PathBuf {
    let file = testing::folder().join(name);
    let sheets = vec![Page::Raw(""); count];
    std::fs::write(&file, testing::pdf_with(&sheets, false, 0, &testing::With { page, parts, ..Default::default() })).unwrap();
    file
}

/// Pages that lie in every way, and begin somewhere else than at zero. All but the first are cropped too.
fn turned(name: &str) -> PathBuf {
    blank(name, &|k| format!("/MediaBox[-50 20 350 620]{}/Rotate {}", if k > 0 { "/CropBox[-30 60 330 600]" } else { "" }, 90 * k), 4, &[])
}

#[test]
fn marks_land_where_they_are_drawn_however_the_page_lies() {
    let d = Desk::open(&turned("marks-turned.pdf"));
    for page in 0..4 {
        change(&d, Change::Add { page, mark: shape(Shape::Rectangle, [40.0, 50.0], [140.0, 90.0]) });
        change(&d, Change::Add { page, mark: shape(Shape::Ellipse, [200.0, 50.0], [300.0, 110.0]) });
        change(&d, Change::Add { page, mark: shape(Shape::Line, [40.0, 150.0], [140.0, 150.0]) });
        change(&d, Change::Add { page, mark: shape(Shape::Arrow, [200.0, 150.0], [300.0, 150.0]) });
        d.edit(Edit::Ink { page, points: vec![[40.0, 200.0], [90.0, 200.0], [140.0, 200.0]], color: BLUE, width: 2.0 });
        let i = picture(&d, page);
        for at in [[40.0, 70.0], [140.0, 70.0], [90.0, 50.0], [90.0, 90.0], [200.0, 80.0], [300.0, 80.0], [250.0, 50.0], [250.0, 110.0], [90.0, 150.0], [250.0, 150.0]] {
            assert!(is(&i, at, RED), "page {page}, {at:?}");
        }
        // The head of the arrow is at its end, on both sides.
        assert!(is(&i, [290.0, 145.0], RED) && is(&i, [290.0, 155.0], RED) && is(&i, [210.0, 145.0], [255; 3]), "page {page}");
        assert!(is(&i, [90.0, 200.0], BLUE));
        // Nothing is filled, and nothing is anywhere else.
        assert!(is(&i, [90.0, 70.0], [255; 3]) && is(&i, [250.0, 80.0], [255; 3]));
        let all = inked(&i).unwrap();
        assert!(all.iter().zip([38.0, 48.0, 302.0, 201.0]).all(|(a, b)| (a - b).abs() < 1.6), "page {page}: {all:?}");
        // They are found again where they were drawn.
        let found = items(&d, page);
        assert_eq!(found.iter().map(|i| (i.what, i.own, i.moves)).collect::<Vec<_>>(), [(What::Drawn, true, true); 5]);
        let Some(Mark::Shape { shape: Shape::Arrow, from, to, .. }) = found[3].mark else { panic!("{:?}", found[3]) };
        assert!(close_to(&from, &[200.0, 150.0]) && close_to(&to, &[300.0, 150.0]), "page {page}: {from:?} {to:?}");
    }
}

#[test]
fn text_is_upright_in_every_script() {
    let d = Desk::open(&turned("text-turned.pdf"));
    for (page, words) in ["Größe & <b>", "Привет, мир", "日本語の書類", "한국어 简体中文"].into_iter().enumerate() {
        let page = page as u32;
        change(&d, Change::Add { page, mark: text([60.0, 80.0], 260.0, words) });
        let i = picture(&d, page);
        let [l, t, r, b] = inked(&i).unwrap();
        // One line of it, from the left, where it was put.
        assert!((60.0..68.0).contains(&l) && (80.0..92.0).contains(&t) && r - l > 60.0 && b - t < 28.0, "{words}: {:?}", [l, t, r, b]);
        let made = &items(&d, page)[0];
        assert_eq!(made.mark, Some(text(match &made.mark { Some(Mark::Text { at, .. }) => *at, _ => panic!() }, 260.0, words)));
        assert!(made.rect[0] <= l && made.rect[1] <= t && made.rect[2] >= r && made.rect[3] >= b, "{:?}", made.rect);
        // In narrower lines it is higher, and still begins in the same corner.
        change(&d, Change::Set { page, target: made.target(), mark: text([60.0, 80.0], (r - l) * 0.6, words) });
        let [l2, t2, r2, b2] = inked(&picture(&d, page)).unwrap();
        assert!((l2 - l).abs() < 5.0 && (t2 - t).abs() < 3.0 && r2 < r && b2 > b + 15.0, "{words}: {:?} was {:?}", [l2, t2, r2, b2], [l, t, r, b]);
        step(&d, true);
        assert_eq!(inked(&picture(&d, page)), Some([l, t, r, b]));
    }
    // Turned with its page, it lies on its side, and stays so when it is moved or gets other words.
    d.edit(Edit::Rotate { pages: vec![0], clockwise: true });
    let one = items(&d, 0).remove(0);
    let Some(mut mark @ Mark::Text { quarters: 1, .. }) = one.mark.clone() else { panic!("{:?}", one.mark) };
    let [l, t, r, b] = inked(&picture(&d, 0)).unwrap();
    assert!(b - t > 60.0 && r - l < 28.0);
    if let Mark::Text { at, .. } = &mut mark {
        *at = [at[0] - 30.0, at[1] + 40.0];
    }
    change(&d, Change::Set { page: 0, target: one.target(), mark });
    assert!(close_to(&inked(&picture(&d, 0)).unwrap(), &[l - 30.0, t + 40.0, r - 30.0, b + 40.0]));
}

#[test]
fn marks_are_changed_after_saving_and_opening() {
    let d = Desk::open(&blank("marks-kept.pdf", &|_| "/MediaBox[0 0 400 600]".into(), 1, &[]));
    change(&d, Change::Add { page: 0, mark: shape(Shape::Rectangle, [40.0, 50.0], [140.0, 90.0]) });
    change(&d, Change::Add { page: 0, mark: text([40.0, 200.0], 300.0, "one 一") });
    d.edit(Edit::Note { page: 0, at: [300.0, 300.0], text: "first".into() });
    d.edit(Edit::Ink { page: 0, points: vec![[40.0, 400.0], [60.0, 420.0], [80.0, 400.0]], color: BLUE, width: 2.0 });
    let kept = save(&d, "marks-kept-saved.pdf");
    let before = items(&d, 0);
    drop(d);

    let d = Desk::open(&kept);
    let now = items(&d, 0);
    assert_eq!(now.iter().map(|i| (i.what, i.own, i.moves)).collect::<Vec<_>>(), [(What::Drawn, true, true), (What::Text, true, true), (What::Note, false, true), (What::Drawn, true, true)]);
    assert!(now.iter().zip(&before).all(|(a, b)| a.mark == b.mark && close_to(&a.rect, &b.rect)));
    let first = picture(&d, 0);

    // Each is made larger, moved or written anew, and that is undone and done again one by one.
    change(&d, Change::Set { page: 0, target: now[0].target(), mark: shape(Shape::Rectangle, [200.0, 60.0], [380.0, 180.0]) });
    let mut words = text([60.0, 230.0], 300.0, "два 二 둘");
    *words.color() = RED;
    change(&d, Change::Set { page: 0, target: now[1].target(), mark: words.clone() });
    change(&d, Change::Rewrite { page: 0, target: now[2].target(), text: "second 二".into() });
    change(&d, Change::Move { page: 0, target: now[2].target(), by: [-100.0, 40.0] });
    let Some(Mark::Pen { lines, .. }) = &now[3].mark else { panic!() };
    let larger = Mark::Pen { lines: lines.iter().map(|l| l.iter().map(|p| [p[0] * 2.0, p[1]]).collect()).collect(), color: RED, width: 8.0 };
    change(&d, Change::Set { page: 0, target: now[3].target(), mark: larger.clone() });
    let last = picture(&d, 0);
    assert!(is(&last, [290.0, 60.0], RED) && !is(&last, [90.0, 50.0], RED) && is(&last, [160.0, 401.0], RED));
    let after = items(&d, 0);
    assert_eq!((&after[1].mark, &after[3].mark, after[2].text.as_str()), (&Some(words), &Some(larger), "second 二"));
    assert!(close_to(&after[2].rect[..2], &[200.0, 340.0]), "{:?}", after[2].rect);
    let saved = save(&d, "marks-changed.pdf");
    assert_eq!(seen(std::fs::read(&saved).unwrap(), 0).pixels, last.pixels);
    for _ in 0..5 {
        assert!(matches!(step(&d, true)[..], [Resp::Edited { pages: Some(_), .. }, Resp::EditDone { .. }]));
    }
    assert_eq!(picture(&d, 0).pixels, first.pixels);
    assert_eq!(items(&d, 0)[2].text, "first");
    (0..5).for_each(|_| drop(step(&d, false)));
    assert_eq!(picture(&d, 0).pixels, last.pixels);
}

/// What other readers go by is in the file, not only what Shorui kept for itself.
#[test]
fn they_are_ordinary_annotations() {
    let d = Desk::open(&blank("marks-plain.pdf", &|_| "/MediaBox[0 0 400 600]".into(), 1, &[]));
    change(&d, Change::Add { page: 0, mark: shape(Shape::Rectangle, [40.0, 50.0], [140.0, 90.0]) });
    change(&d, Change::Add { page: 0, mark: shape(Shape::Ellipse, [40.0, 50.0], [140.0, 90.0]) });
    change(&d, Change::Add { page: 0, mark: shape(Shape::Arrow, [40.0, 150.0], [140.0, 90.0]) });
    change(&d, Change::Add { page: 0, mark: text([40.0, 200.0], 300.0, "read me") });
    d.edit(Edit::Ink { page: 0, points: vec![[40.0, 400.0], [60.0, 420.0]], color: BLUE, width: 2.0 });
    let file = String::from_utf8_lossy(&std::fs::read(save(&d, "marks-plain-saved.pdf")).unwrap()).replace(['\r', '\n'], " ");
    for (kind, count) in [("/Subtype/Square", 1), ("/Subtype/Circle", 1), ("/Subtype/Ink", 2), ("/Subtype/FreeText", 1), ("/InkList", 2), ("/AP", 5), ("/BBox", 5), ("/DA", 1)] {
        assert_eq!(file.matches(kind).count(), count, "{kind}");
    }
    assert!(file.contains("(read me)"));
}

#[test]
fn a_sweep_erases_whole_marks_in_one_step() {
    let d = Desk::open(&testing::file("sweep.pdf", &[Page::Text("words"), Page::Text("words")], false, 0));
    let last = pages::text(d.id, 0).unwrap().chars.len() as u32 - 1;
    d.edit(Edit::Markup { kind: Markup::Highlight, from: (0, 0), to: (0, last), color: [255, 216, 77] });
    let line = |page, y: f32| d.edit(Edit::Ink { page, points: vec![[40.0, y], [300.0, y]], color: RED, width: 2.0 });
    line(0, 200.0);
    line(0, 300.0);
    line(0, 400.0);
    line(1, 100.0);
    change(&d, Change::Add { page: 0, mark: shape(Shape::Rectangle, [20.0, 150.0], [380.0, 500.0]) });
    change(&d, Change::Add { page: 1, mark: text([40.0, 200.0], 300.0, "words") });
    let was = [picture(&d, 0), picture(&d, 1)];

    // Inside of the rectangle, across two lines, and on to the next page.
    change(&d, Change::Erase { sweep: vec![(0, vec![[100.0, 180.0], [100.0, 350.0]]), (1, vec![[50.0, 90.0], [60.0, 215.0]])], reach: 2.0 });
    assert_eq!((items(&d, 0).len(), items(&d, 1).len()), (3, 0));
    let i = picture(&d, 0);
    assert!(is(&i, [100.0, 200.0], [255; 3]) && is(&i, [100.0, 300.0], [255; 3]) && is(&i, [100.0, 400.0], RED) && is(&i, [100.0, 150.0], RED));
    // One step brings all of them back.
    step(&d, true);
    assert_eq!([picture(&d, 0).pixels, picture(&d, 1).pixels], was.map(|p| p.pixels));
    step(&d, false);
    assert_eq!((items(&d, 0).len(), items(&d, 1).len()), (3, 0));

    // A touch on the highlight takes it. One beside everything changes nothing, and leaves no step behind.
    let mark = items(&d, 0)[0].rect;
    change(&d, Change::Erase { sweep: vec![(0, vec![[mark[0] + 5.0, (mark[1] + mark[3]) / 2.0]])], reach: 2.0 });
    assert_eq!(items(&d, 0).iter().filter(|i| i.what == What::Words).count(), 0);
    assert!(matches!(d.edit(Edit::Mark(Change::Erase { sweep: vec![(0, vec![[200.0, 550.0]])], reach: 2.0 }))[..], [Resp::EditDone { .. }]));
}

/// Annotations as other programs make them, right and wrong ones.
const OTHERS: [&str; 12] = [
    // 10: a rectangle with its picture, whose place isn't the one it is drawn at.
    "<</Type/Annot/Subtype/Square/Rect[50 400 150 500]/C[0 0 1]/IC[1 0 0]/BS<</W 3>>/F 4/T(Someone)/AP<</N 16 0 R>>>>",
    // 11: a text box without a kept origin.
    "<</Type/Annot/Subtype/FreeText/Rect[200 400 350 440]/Contents(theirs)/DA(0 0.5 0 rg /Helv 18 Tf)/F 4/AP<</N 16 0 R>>>>",
    // 12 and 13: a note with its window.
    "<</Type/Annot/Subtype/Text/Rect[50 300 70 320]/Contents(note)/RC(<body><p>note</p></body>)/Popup 13 0 R/F 4>>",
    "<</Type/Annot/Subtype/Popup/Rect[80 300 200 350]/Parent 12 0 R>>",
    // 14: a locked one. 15: a hidden one.
    "<</Type/Annot/Subtype/Square/Rect[50 100 150 200]/C[0 0 1]/F 132/AP<</N 16 0 R>>>>",
    "<</Type/Annot/Subtype/Square/Rect[50 100 150 200]/C[0 0 1]/F 2>>",
    "<</Type/XObject/Subtype/Form/BBox[0 0 10 10]/Length 23>>stream\n1 0 0 rg 0 0 10 10 re f\nendstream",
    // 17: broken in several ways. 18: with something kept that isn't Shorui's.
    "<</Type/Annot/Subtype/Ink/Rect[(x) 1]/InkList[[1 (a)][] 5 [1 2 3]]>>",
    "<</Type/Annot/Subtype/Ink/Rect[200 100 300 200]/InkList[[200 100 300 200]]/ShoruiMark({\"mark\":{\"Shape\":7}})/F 4>>",
    // 19: a kept mark with numbers no page has.
    "<</Type/Annot/Subtype/Square/Rect[300 100 390 200]/ShoruiMark({\"mark\":{\"Shape\":{\"shape\":\"Rectangle\",\"from\":[1e30,1],\"to\":[2,3],\"color\":[1,2,3],\"width\":1e20}},\"rect\":[300,100,390,200],\"words\":0})/F 4>>",
    // 20: a line, which PDFium can only take away.
    "<</Type/Annot/Subtype/Line/L[200 300 300 300]/Rect[195 295 305 305]/F 4/AP<</N 16 0 R>>>>",
    "null",
];

fn foreign(name: &str) -> PathBuf {
    blank(name, &|_| "/MediaBox[0 0 400 600]/Annots[10 0 R 11 0 R 12 0 R 13 0 R 14 0 R 15 0 R 17 0 R 18 0 R 19 0 R 20 0 R 21 0 R]".into(), 1, &OTHERS)
}

#[test]
fn marks_of_other_programs_are_moved_and_taken_away() {
    let d = Desk::open(&foreign("foreign.pdf"));
    let was = picture(&d, 0);
    assert!(is(&was, [100.0, 150.0], [255, 0, 0]));
    let all = items(&d, 0);
    let of = |i: &Item| (i.what, i.own, i.moves);
    let rect = |r: [f32; 4]| all.iter().find(|i| close_to(&i.rect, &r)).unwrap_or_else(|| panic!("{r:?} in {all:?}"));
    let (square, words, note, line) = (rect([50.0, 100.0, 150.0, 200.0]), rect([200.0, 160.0, 350.0, 200.0]), rect([50.0, 280.0, 70.0, 300.0]), rect([195.0, 295.0, 305.0, 305.0]));
    assert_eq!([of(square), of(words), of(note), of(line)], [(What::Drawn, false, true), (What::Text, false, true), (What::Note, false, true), (What::Drawn, false, false)]);
    // Neither the locked nor the hidden one.
    assert!(!all.iter().any(|i| close_to(&i.rect, &[50.0, 400.0, 150.0, 500.0])));

    // Moved, it looks the same somewhere else: its picture goes along, and its fill and its author stay.
    change(&d, Change::Move { page: 0, target: square.target(), by: [30.0, 60.0] });
    let i = picture(&d, 0);
    assert!(is(&i, [100.0, 150.0], [255; 3]) && is(&i, [60.0, 110.0], [255; 3]) && is(&i, [170.0, 250.0], [255, 0, 0]));
    assert!(String::from_utf8_lossy(&pages::bytes(d.id).unwrap().0).contains("(Someone)"));
    step(&d, true);
    assert_eq!(picture(&d, 0).pixels, was.pixels);

    // Its text box is written anew, in the size and colour it names.
    let Some(mut mark @ Mark::Text { .. }) = words.mark.clone() else { panic!() };
    if let Mark::Text { text, size, color, .. } = &mut mark {
        assert_eq!((text.as_str(), *size, *color), ("theirs", 18.0, [0, 128, 0]));
        *text = "mine".into();
    }
    change(&d, Change::Set { page: 0, target: words.target(), mark });
    let now = items(&d, 0);
    let mine: Vec<_> = now.iter().filter(|i| i.what == What::Text).collect();
    assert!(matches!(&mine[..], [Item { own: true, mark: Some(Mark::Text { text, .. }), .. }] if text == "mine"));
    step(&d, true);
    assert_eq!(picture(&d, 0).pixels, was.pixels);

    // The formatted words of a note follow the plain ones.
    change(&d, Change::Rewrite { page: 0, target: note.target(), text: "a < b".into() });
    let file = String::from_utf8_lossy(&pages::bytes(d.id).unwrap().0).into_owned();
    assert!(file.contains("a &lt; b") && !file.contains("<p>note</p>"));
    // It goes with its window.
    let count = |d: &Desk| { let id = d.id; pages::call(move |w| { let p = w.page(id, 0).unwrap(); unsafe { p.bindings().FPDFPage_GetAnnotCount(p.bindings().get_handle_from_page(p)) } }).unwrap() };
    let before = count(&d);
    change(&d, Change::Remove { page: 0, target: note.target() });
    assert_eq!(count(&d), before - 2);
    step(&d, true);
    assert_eq!(count(&d), before);

    // The line can't be moved, and says so instead of doing half of it.
    let still = picture(&d, 0);
    assert!(failure(&d.edit(Edit::Mark(Change::Move { page: 0, target: line.target(), by: [10.0, 10.0] }))).is_some());
    assert_eq!(picture(&d, 0).pixels, still.pixels);
}

/// Something came or went before it: the same mark is meant, or none.
#[test]
fn a_mark_is_found_by_its_place_when_its_number_changed() {
    let d = Desk::open(&blank("aim.pdf", &|_| "/MediaBox[0 0 400 600]".into(), 2, &[]));
    for y in [50.0, 150.0, 250.0] {
        change(&d, Change::Add { page: 0, mark: shape(Shape::Rectangle, [40.0, y], [140.0, y + 40.0]) });
    }
    let all = items(&d, 0);
    change(&d, Change::Remove { page: 0, target: all[0].target() });
    change(&d, Change::Remove { page: 0, target: all[1].target() });
    let left = items(&d, 0);
    assert!(left.len() == 1 && close_to(&left[0].rect, &all[2].rect));
    assert!(failure(&d.edit(Edit::Mark(Change::Remove { page: 0, target: all[1].target() }))).is_some());
    // Drawn before its page was turned and moved: it is on the same spot of the same page.
    let seen = 5;
    d.edit(Edit::Rotate { pages: vec![0], clockwise: true });
    d.edit(Edit::Move { pages: vec![0], before: 2 });
    d.ask(Req::Edit { id: d.id, edit: Edit::Mark(Change::Move { page: 0, target: left[0].target(), by: [100.0, 0.0] }), seen });
    assert!(failure(&d.until(|r| matches!(r, Resp::EditDone { .. }))).is_none());
    d.edit(Edit::Rotate { pages: vec![1], clockwise: false });
    assert!(close_to(&items(&d, 1)[0].rect[..2], &[left[0].rect[0] + 100.0, left[0].rect[1]]));
}

#[test]
fn nonsense_changes_nothing() {
    let d = Desk::open(&blank("nonsense.pdf", &|_| "/MediaBox[0 0 400 600]".into(), 1, &[]));
    let bad = [
        shape(Shape::Line, [f32::NAN, 1.0], [2.0, 3.0]),
        shape(Shape::Line, [1.0, 1.0], [1.0, 1.0]),
        text([1.0, 1.0], 100.0, "  \n "),
        text([1.0, f32::INFINITY], 100.0, "a"),
        Mark::Pen { lines: vec![vec![[1.0, 1.0]]], color: RED, width: 2.0 },
        Mark::Shape { shape: Shape::Ellipse, from: [1.0, 1.0], to: [5.0, 5.0], color: RED, width: 0.0 },
    ];
    for mark in bad {
        let said = d.edit(Edit::Mark(Change::Add { page: 0, mark }));
        assert!(matches!(said[..], [Resp::EditFailed { .. }, Resp::EditDone { .. }]));
    }
    assert!(items(&d, 0).is_empty());
    assert!(matches!(step(&d, true)[..], [Resp::EditDone { .. }]));
}

/// The file is in use by another program: it stays as it was, and the marks stay in the window.
#[test]
fn a_save_that_fails_loses_nothing() {
    use std::os::windows::fs::OpenOptionsExt;
    let file = blank("held-marks.pdf", &|_| "/MediaBox[0 0 400 600]".into(), 1, &[]);
    let whole = std::fs::read(&file).unwrap();
    let d = Desk::open(&file);
    change(&d, Change::Add { page: 0, mark: text([40.0, 200.0], 300.0, "still here") });
    // Others may read it, but not write it or take it away.
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
    d.ask(Req::Save { id: d.id, path: file.clone(), over: false });
    assert!(failure(&d.until(|r| matches!(r, Resp::JobDone))).is_some());
    drop(held);
    assert_eq!(std::fs::read(&file).unwrap(), whole);
    assert_eq!(items(&d, 0).len(), 1);
    save(&d, "held-marks.pdf");
    assert!(inked(&seen(std::fs::read(&file).unwrap(), 0)).is_some());
}

/// Drawings from before Shorui gave them a picture can be changed too.
#[test]
fn an_older_drawing_is_changed() {
    let ink = "<</Type/Annot/Subtype/Ink/Rect[38 398 142 402]/InkList[[40 400 90 400 140 400]]/C[0.48627 0.22745 0.92942]/Border[0 0 2]/F 4>>";
    let d = Desk::open(&blank("older.pdf", &|_| "/MediaBox[0 0 400 600]/Annots[10 0 R]".into(), 1, &[ink]));
    let one = items(&d, 0).remove(0);
    let Some(mut mark @ Mark::Pen { .. }) = one.mark.clone().filter(|_| one.own) else { panic!("{one:?}") };
    // The engine rounds down.
    assert!(mark.color().iter().zip([124u8, 58, 237]).all(|(a, b)| a.abs_diff(b) < 2));
    *mark.color() = RED;
    change(&d, Change::Set { page: 0, target: one.target(), mark: mark.put(|p| [p[0], p[1] + 100.0]) });
    assert!(is(&picture(&d, 0), [90.0, 300.0], RED));
    step(&d, true);
    let i = picture(&d, 0);
    assert!(is(&i, [90.0, 200.0], [124, 58, 237]) && is(&i, [90.0, 300.0], [255; 3]));
}
