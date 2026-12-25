//! Tests of the searchable copy, with the worker of the other tests.

use super::*;
use crate::ocr::{Engine, Recognised, Windows};

/// What the OCR thread would say of these lines: each letter `wide` points wide from `x`, on a line `high` high.
fn read(lines: &[(&str, f32, f32, f32, f32)]) -> Recognised {
    let (mut chars, mut boxes) = (Vec::new(), Vec::new());
    for (text, x, y, wide, high) in lines {
        for (k, c) in text.chars().enumerate() {
            let x = x + k as f32 * wide;
            chars.push(c);
            boxes.push(if c == ' ' { [0.0; 4] } else { [x, *y, x + wide * 0.9, y + high] });
        }
        chars.extend(['\r', '\n']);
        boxes.extend([[0.0; 4]; 2]);
    }
    (chars, boxes)
}

fn said(d: &Desk, page: u32, r: &Recognised) {
    d.ask(Req::Ocr { id: d.id, page, epoch: 0, kind: Kind::Windows, stand_in: false, result: Some(r.clone()) });
}

/// Makes the copy and gives back what was said, and its name.
fn make(d: &Desk, name: &str) -> (Vec<Resp>, PathBuf) {
    let to = testing::folder().join(name);
    d.ask(Req::Searchable { id: d.id, path: to.clone() });
    (d.until(|r| matches!(r, Resp::JobDone)), to)
}

fn notice(all: &[Resp]) -> (&str, bool) {
    all.iter().find_map(|r| if let Resp::Notice { text, error } = r { Some((text.as_str(), *error)) } else { None }).unwrap()
}

/// The text of each page of a file, with its boxes.
fn texts(path: &Path, password: Option<&str>) -> Vec<Arc<PageText>> {
    let (id, sheets) = pages::open(path, password.map(Into::into)).unwrap();
    let all = (0..sheets.sizes.len() as u32).map(|p| pages::text(id, p).unwrap()).collect();
    pages::close(id);
    all
}

fn words_of(t: &PageText) -> String {
    t.chars.iter().collect::<String>().replace("\r\n", "\n").trim().to_string()
}

/// Every letter lies where it was read, up to a tenth of the line's height.
fn in_place(t: &PageText, r: &Recognised, what: &str) {
    let shaped = |c: &(&char, &[f32; 4])| !c.0.is_whitespace() && c.1[2] > c.1[0];
    let want: Vec<_> = r.0.iter().zip(&r.1).filter(shaped).collect();
    let got: Vec<_> = t.chars.iter().zip(&t.boxes).filter(shaped).collect();
    assert_eq!(got.iter().map(|c| c.0).collect::<String>(), want.iter().map(|c| c.0).collect::<String>(), "{what}");
    for ((c, g), (_, w)) in got.iter().zip(&want) {
        let high = (w[3] - w[1]).min((w[2] - w[0]) * 3.0);
        let middle = |b: &[f32; 4]| [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
        let (a, b) = (middle(g), middle(w));
        assert!((a[0] - b[0]).abs() < 0.12 * high && (a[1] - b[1]).abs() < 0.12 * high, "{what}: {c} is at {g:?}, not {w:?}");
    }
}

/// The dots of a page.
fn picture(d: &Desk, page: u32) -> Vec<egui::Color32> {
    let id = d.id;
    pages::call(move |w| render(w.page(id, page).unwrap(), 400, 600, 0, 0, 400, 600, None).unwrap().pixels).unwrap()
}

#[test]
fn a_copy_can_be_searched_in_every_script() {
    let file = testing::file("searchable.pdf", &[Page::Text("typed"), Page::Scan(64), Page::Raw(""), Page::Scan(64)], false, 0);
    let before = std::fs::read(&file).unwrap();
    let first = read(&[
        ("A lantern by the river, 1908", 40.0, 40.0, 5.5, 12.0),
        ("Привет, Мир и ещё ёж", 40.0, 70.0, 6.0, 11.0),
        ("川のそばの提灯、三つ。", 40.0, 100.0, 12.0, 14.0),
        ("江边有一盏灯笼", 40.0, 130.0, 12.0, 12.0),
        ("강가에 등불이 하나 있다", 40.0, 160.0, 11.0, 12.0),
        ("𠮷野 fi & (x) \\ <y>", 40.0, 190.0, 9.0, 12.0),
    ]);
    let last = read(&[("the last page", 100.0, 500.0, 8.0, 20.0)]);
    let d = Desk::open(&file);
    said(&d, 1, &first);
    said(&d, 3, &last);
    let (all, copy) = make(&d, "searchable copy.pdf");
    assert_eq!(notice(&all), ("Saved. 2 scanned pages can be searched in the copy.", false));
    assert!(all.iter().any(|r| matches!(r, Resp::Searchable { step: Some((_, scans::Step::Writing)) })));
    assert!(matches!(all[all.len() - 3], Resp::Searchable { step: None }));

    let pages = texts(&copy, None);
    assert_eq!(pages.len(), 4);
    assert_eq!(words_of(&pages[0]), "typed");
    assert_eq!(words_of(&pages[1]), words_of(&page_from(&first)));
    assert_eq!(words_of(&pages[2]), "");
    assert_eq!(words_of(&pages[3]), "the last page");
    in_place(&pages[1], &first, "first scan");
    in_place(&pages[3], &last, "last scan");
    // The file it is from is the same, and so is what is seen.
    assert_eq!(std::fs::read(&file).unwrap(), before);
    let seen: Vec<_> = (0..4).map(|p| picture(&d, p)).collect();
    drop(d);
    let d = Desk::open(&copy);
    assert!((0..4).all(|p| picture(&d, p) == seen[p as usize]));
    // Made again from the copy: every page has text now.
    let (all, again) = make(&d, "searchable twice.pdf");
    assert!(notice(&all).1 && !again.exists(), "{:?}", notice(&all));
}

fn page_from(r: &Recognised) -> PageText {
    PageText { chars: r.0.clone(), boxes: r.1.clone(), ..page_of("") }
}

/// Turned pages, pages with hidden edges, and one whose drawing leaves the page enlarged.
#[test]
fn letters_lie_right_on_turned_and_cropped_pages() {
    let mut kinds = vec![Page::Scan(64); 6];
    kinds.push(Page::Raw("400 0 0 600 0 0 cm 2 0 0 2 0 0 cm 0.5 g 0 0 1 1 re f"));
    let lie = |k: usize| match k {
        0..=3 => format!("/MediaBox[0 0 400 600]/Rotate {}", k * 90),
        4 => "/MediaBox[0 0 400 600]/CropBox[50 100 350 550]".into(),
        5 => "/MediaBox[-20 30 380 630]/CropBox[50 100 350 550]/Rotate 270".into(),
        _ => "/MediaBox[0 0 400 600]".into(),
    };
    let file = testing::folder().join("lying.pdf");
    std::fs::write(&file, testing::pdf_with(&kinds, false, 0, &testing::With { page: &lie, ..Default::default() })).unwrap();
    // A line that leans, as on a page that was put in askew, and one that runs down.
    let mut r = read(&[("first line of it", 60.0, 50.0, 6.0, 12.0), ("leaning just a little bit here", 60.0, 90.0, 6.0, 12.0)]);
    for (_, b) in r.0.iter().zip(&mut r.1).skip(18).filter(|(_, b)| b[2] > 0.0) {
        let up = (b[0] - 60.0) * 0.05;
        (b[1], b[3]) = (b[1] + up, b[3] + up);
    }
    for (k, c) in "縦書きの行".chars().enumerate() {
        let y = 130.0 + k as f32 * 13.0;
        r.0.push(c);
        r.1.push([200.0, y, 212.0, y + 12.0]);
    }
    r.0.extend(['\r', '\n']);
    r.1.extend([[0.0; 4]; 2]);
    let d = Desk::open(&file);
    (0..7).for_each(|p| said(&d, p, &r));
    let (all, copy) = make(&d, "lying copy.pdf");
    assert!(!notice(&all).1, "{}", notice(&all).0);
    for (n, t) in texts(&copy, None).iter().enumerate() {
        in_place(t, &r, &format!("page {n}"));
    }
}

#[test]
fn nothing_is_written_where_it_cannot_or_may_not() {
    let file = testing::file("refused.pdf", &[Page::Scan(64)], false, 0);
    let before = std::fs::read(&file).unwrap();
    let d = Desk::open(&file);
    said(&d, 0, &read(&[("some words", 40.0, 40.0, 6.0, 12.0)]));
    // Over the original, also when it's called differently.
    for name in ["refused.pdf", "REFUSED.pdf", ".\\refused.pdf"] {
        let (all, _) = make(&d, name);
        assert!(notice(&all).1 && notice(&all).0.contains("original"), "{name}");
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
    // A folder that isn't there, and a file someone holds: the one that was there stays whole.
    assert!(notice(&make(&d, "no such folder\\copy.pdf").0).1);
    let held = testing::folder().join("held copy.pdf");
    std::fs::write(&held, b"mine").unwrap();
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _held = File::options().read(true).share_mode(1).open(&held).unwrap();
        assert!(notice(&make(&d, "held copy.pdf").0).1);
    }
    assert_eq!(std::fs::read(&held).unwrap(), b"mine");
    assert!(!std::fs::read_dir(testing::folder()).unwrap().flatten().any(|f| f.file_name().to_string_lossy().contains("copy.pdf.")));
    // One that isn't open any more.
    d.ask(Req::Searchable { id: d.id + 1000, path: held });
    assert!(notice(&d.until(|r| matches!(r, Resp::JobDone))).1);
}

#[test]
fn a_copy_is_stopped_or_ends_with_its_file() {
    // More pages than one turn takes, and none read yet: the OCR thread is held up by nothing but itself.
    let file = testing::file("stopped.pdf", &[Page::Scan(64); 40], false, 0);
    for close in [false, true] {
        let d = Desk::open(&file);
        let to = testing::folder().join("stopped copy.pdf");
        d.ask(Req::Searchable { id: d.id, path: to.clone() });
        d.ask(if close { Req::Close { id: d.id } } else { Req::StopSearchable { id: d.id } });
        // Asked for twice, it is answered once.
        d.ask(Req::StopSearchable { id: d.id });
        d.ask(Req::Undo { id: d.id });
        let all = d.until(|r| matches!(r, Resp::EditDone { .. }));
        assert_eq!(all.iter().filter(|r| matches!(r, Resp::JobDone)).count(), 1);
        assert!(notice(&all).0.starts_with("Stopped") && !to.exists());
    }
}

/// Pages moved while they are being read: the letters go with their pages.
#[test]
fn a_copy_follows_pages_that_move() {
    let file = testing::file("moving.pdf", &[Page::Scan(64), Page::Text("typed"), Page::Scan(80)], false, 0);
    let d = Desk::open(&file);
    let (id, to) = (d.id, testing::folder().join("moving copy.pdf"));
    let one = read(&[("one", 40.0, 40.0, 6.0, 12.0)]);
    let path = to.clone();
    // Read up to the last page, then the order changes under it.
    pages::call(move |w| {
        w.docs.get_mut(&id).unwrap().ocr.insert(0, Arc::new(one));
        w.searchable(id, path);
        (0..2).for_each(|_| w.make_on());
        w.edit(id, Edit::Delete { pages: vec![0] }, NOW);
        let two = read(&[("two", 40.0, 40.0, 6.0, 12.0)]);
        w.docs.get_mut(&id).unwrap().ocr.insert(1, Arc::new(two));
    })
    .unwrap();
    let all = d.until(|r| matches!(r, Resp::JobDone));
    assert!(!notice(&all).1, "{}", notice(&all).0);
    assert_eq!(texts(&to, None).iter().map(|t| words_of(t)).collect::<Vec<_>>(), ["typed", "two"]);
}

#[test]
fn a_copy_of_a_locked_file_stays_locked() {
    let file = testing::folder().join("locked for a copy.pdf");
    std::fs::write(&file, include_bytes!("test-files/locked.pdf")).unwrap();
    let d = Desk::open(&testing::file("beside a locked copy.pdf", &[Page::Text("open")], false, 0));
    let (id, _) = pages::open(&file, Some("paper boat".into())).unwrap();
    // A page without letters: a blank one with something drawn on it.
    let to = testing::folder().join("locked copy.pdf");
    let path = to.clone();
    let pages = pages::call(move |w| {
        w.edit(id, Edit::Blank { page: 0, after: false }, NOW);
        w.edit(id, Edit::Ink { page: 0, points: vec![[10.0, 10.0], [50.0, 50.0]], color: [0; 3], width: 2.0 }, NOW);
        let doc = w.docs.get_mut(&id).unwrap();
        doc.ocr.insert(0, Arc::new(read(&[("secret", 40.0, 40.0, 6.0, 12.0)])));
        let mut page = doc.doc.pages().get(0).unwrap();
        page.objects_mut().create_path_object_line(PdfPoints::new(1.0), PdfPoints::new(1.0), PdfPoints::new(9.0), PdfPoints::new(9.0), PdfColor::BLACK, PdfPoints::new(1.0)).unwrap();
        drop(page);
        w.pages.clear();
        w.searchable(id, path);
        doc_pages(w, id)
    })
    .unwrap();
    let all = d.until(|r| matches!(r, Resp::JobDone));
    assert_eq!(notice(&all), ("Saved. One scanned page can be searched in the copy.", false));
    pages::close(id);
    assert_eq!(pages::open(&to, None).err().as_deref(), Some("password"));
    let texts = texts(&to, Some("paper boat"));
    assert_eq!((texts.len() as u32, words_of(&texts[0]).as_str()), (pages, "secret"));
}

fn doc_pages(w: &Worker, id: DocId) -> u32 {
    w.docs[&id].doc.pages().len() as u32
}

/// Words with wide gaps, letters that overlap, and boxes that make no sense.
#[test]
fn odd_lines_are_written_too() {
    let odd: Vec<(char, [f32; 4])> = vec![
        ('a', [10.0, 10.0, 15.0, 20.0]),
        (' ', [0.0; 4]),
        ('b', [500.0, 10.0, 505.0, 20.0]),
        ('c', [500.0, 10.0, 505.0, 20.0]),
        ('d', [20.0, 10.0, 25.0, 20.0]),
        ('e', [f32::NAN; 4]),
        ('f', [30.0, 30.0, 20.0, 20.0]),
    ];
    let mut got = String::new();
    let runs = scans::runs(&odd, |c, w| {
        assert!((1..=80).contains(&w));
        got.push(c);
        got.len() as u32
    });
    assert_eq!((got.as_str(), runs.len()), ("abcd", 3));
    assert!(scans::runs(&[(' ', [0.0; 4])], |_, _| 1).is_empty());
}

/// Not a test: the whole way with the real engine, from a page set in two columns. Says what was read, and leaves the
/// copy in the tests' folder.
#[test]
#[ignore = "needs an OCR language in Windows"]
fn a_real_scan_becomes_searchable() {
    // (Starts the engine.)
    let before = Desk::open(&testing::file("before-real.pdf", &[Page::Text("open")], false, 0));
    let file = testing::scan("real.pdf", &testing::two_columns(), 200.0, 0.0);
    drop(before);
    let d = Desk::open(&file);
    let (all, copy) = make(&d, "real copy.pdf");
    println!("{:?}", notice(&all));
    let text = words_of(&texts(&copy, None)[0]);
    println!("{text}\n{}", copy.display());
    assert!(!notice(&all).1);
    let at = |w: &str| text.find(w).unwrap_or_else(|| panic!("no {w}"));
    assert!(at("lantern") < at("harbour") && at("harbour") < at("orchard") && at("orchard") < at("winter"));
}

/// How many letters of `want` are in `got`, in their order.
fn right(want: &str, got: &str) -> f32 {
    let (a, b): (Vec<char>, Vec<char>) = (want.chars().filter(|c| !c.is_whitespace()).collect(), got.chars().filter(|c| !c.is_whitespace()).collect());
    let mut row = vec![0usize; b.len() + 1];
    for x in &a {
        let mut corner = 0;
        for (k, y) in b.iter().enumerate() {
            let up = row[k + 1];
            row[k + 1] = if x == y { corner + 1 } else { up.max(row[k]) };
            corner = up;
        }
    }
    2.0 * row[b.len()] as f32 / (a.len() + b.len()).max(1) as f32
}

/// Small print from a poor scan is read better for the second look, and lies where it was.
#[test]
fn small_print_is_looked_at_twice() {
    let Some(mut engine) = Windows::new() else { return println!("no OCR language in Windows") };
    let text = ["Mrs. Quill keeps the key, her brother mends the ladders,", "and between them they have looked after the orchard for", "thirty-six years. Visitors may write their names in the", "book beside the door, and leave the pencil where it is."];
    let lines: Vec<_> = text.iter().enumerate().map(|(n, t)| (40.0, 100.0 + n as f32 * 10.0, 6.0, *t)).collect();
    let _desk = Desk::open(&testing::file("before-small.pdf", &[Page::Text("open")], false, 0));
    let (id, _) = pages::open(&testing::scan("small.pdf", &testing::drawn(&lines), 150.0, 0.5), None).unwrap();
    let (w, h, dots) = pages::grey(id, 0, 2.5).unwrap();
    pages::close(id);
    let bgra: Vec<u8> = dots.iter().flat_map(|d| [*d, *d, *d, 255]).collect();
    let mut read = |enlarge| {
        engine.enlarge = enlarge;
        let lines = engine.recognise(&bgra, w as u32, h as u32).unwrap();
        let got: String = lines.iter().flatten().map(|c| c.0).collect();
        (right(&text.concat(), &got), lines)
    };
    let ((once, _), (now, lines)) = (read(false), read(true));
    println!("{once} {now}");
    assert!(now > once + 0.05, "{once} {now}");
    let all: Vec<_> = lines.iter().flatten().filter(|c| c.0 != ' ').map(|c| c.1.map(|v| v / 2.5)).collect();
    assert!(all.iter().all(|b| b[0] > 35.0 && b[2] < 240.0 && b[1] > 88.0 && b[3] < 136.0), "{all:?}");
}

/// Not a test: how well made-up bad scans are read, as they are and enlarged first. With Windows' engine, or with
/// the neural one named in SHORUI_OCR_ENGINE from the folder SHORUI_OCR_DIR.
#[test]
#[ignore = "measures, and needs an OCR engine"]
fn bad_scans_enlarged() {
    const TEXT: [&str; 12] = [
        "The lantern hung beside the river until the morning came, and the boats", "went out again, one after the other, quietly, past the wall of the harbour.",
        "In 1908 there were 46 of them; by 1931 only 7 were left, and nobody knew", "who had tied them there or why. Fees: 12.50 for a day, 63.80 for a week.",
        "Whoever crosses the bridge at night should carry a light and keep to the", "left side, because the boards on the right are old and give way easily.",
        "Mrs. Quill keeps the key (ask at No. 19); her brother mends the ladders,", "and between them they have looked after the orchard for thirty-six years.",
        "Jars, ropes, zinc buckets, a box of wax candles and five quilts were found", "in the loft. Most of it was dry, though the maps had been eaten by mice.",
        "Visitors may write their names in the book beside the door. Please do not", "take the pencil away with you: it is the fourth one we have bought today.",
    ];
    let named = std::env::var("SHORUI_OCR_ENGINE").ok().and_then(|k| Kind::from_key(&k)).unwrap_or(Kind::Windows);
    let mut engine: Box<dyn Engine> = match std::env::var_os("SHORUI_OCR_DIR") {
        Some(dir) if named.neural() => Box::new(crate::neural::Neural::load(Path::new(&dir), named).unwrap()),
        _ => Box::new(Windows { enlarge: false, ..Windows::new().unwrap() }),
    };
    let mut shipped = Windows::new();
    // (Starts PDFium.)
    let _desk = Desk::open(&testing::file("before-small.pdf", &[Page::Text("open")], false, 0));
    let want = TEXT.concat();
    let ways = [2.0f32, 2.5, 3.5, 5.0, 6.5];
    println!("size dpi noise | read at {ways:?} dots per point, then the page at 2.5 enlarged twice, then Windows' engine as it is used, and how much longer that takes");
    let mut sums = [0.0f32; 7];
    let mut count = 0.0;
    for size in [5.0f32, 6.0, 8.0, 10.0] {
        for (dpi, noise) in [(72.0f32, 0.1f32), (100.0, 0.1), (105.0, 0.4), (150.0, 0.1), (150.0, 0.5), (300.0, 0.3)] {
            let lines: Vec<_> = TEXT.iter().enumerate().map(|(n, t)| (20.0, 40.0 + n as f32 * size * 1.4, size, *t)).collect();
            let path = testing::scan("measured.pdf", &testing::drawn(&lines), dpi, noise);
            let (id, _) = pages::open(&path, None).unwrap();
            let mut line = format!("{size:4} {dpi:4} {noise} |");
            let read = |engine: &mut dyn Engine, w: u32, h: u32, bgra: &[u8]| {
                let lines = engine.recognise(bgra, w, h).unwrap_or_default();
                let high = lines.iter().flatten().filter(|c| c.1[3] > 0.0).map(|c| c.1[3] - c.1[1]).fold((0.0, 0.0), |m, h| (m.0 + h, m.1 + 1.0));
                let got: String = lines.iter().map(|l| l.iter().map(|c| c.0).collect::<String>()).collect();
                (right(&want, &got), high.0 / high.1)
            };
            let (mut all, mut used, mut times) = (Vec::new(), (0.0, 0.0), String::new());
            for scale in ways {
                let (w, h, dots) = pages::grey(id, 0, scale).unwrap();
                let bgra = |dots: &[u8]| dots.iter().flat_map(|d| [*d, *d, *d, 255]).collect::<Vec<u8>>();
                let began = std::time::Instant::now();
                all.push(read(&mut *engine, w as u32, h as u32, &bgra(&dots)));
                if scale == 2.5 {
                    let one = began.elapsed();
                    if let Some(shipped) = &mut shipped {
                        let began = std::time::Instant::now();
                        used = read(shipped, w as u32, h as u32, &bgra(&dots));
                        times = format!("{one:.0?} {:.0?}", began.elapsed());
                    }
                    let img = image::GrayImage::from_raw(w as u32, h as u32, dots).unwrap();
                    let big = image::imageops::resize(&img, w as u32 * 2, h as u32 * 2, image::imageops::FilterType::CatmullRom);
                    all.push(read(&mut *engine, big.width(), big.height(), &bgra(big.as_raw())));
                }
            }
            let twice = all.remove(2);
            all.extend([twice, used]);
            for (k, (share, high)) in all.iter().enumerate() {
                line += &format!(" {:3.0}% ({high:.0})", share * 100.0);
                sums[k] += share;
            }
            count += 1.0;
            println!("{line} {times}");
            pages::close(id);
        }
    }
    println!("all: {:?}", sums.map(|s| (s / count * 1000.0).round() / 10.0));
}

/// The most memory this process ever took, in MB: what lay in memory, and what it had asked for.
fn memory() -> (usize, usize) {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        faults: u32,
        peak_working: usize,
        working: usize,
        pools: [usize; 4],
        pagefile: usize,
        peak_pagefile: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, size: u32) -> i32;
    }
    let mut c = Counters { size: size_of::<Counters>() as u32, ..Default::default() };
    // SAFETY: the struct is PROCESS_MEMORY_COUNTERS and as large as it says.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size_of::<Counters>() as u32) };
    (c.peak_working >> 20, c.peak_pagefile >> 20)
}

/// Not a test: how well each language is read. The pages come from `tools/ocr-scans.py` in SHORUI_OCR_SCANS, the engine
/// is the one of `bad_scans_enlarged`, and SHORUI_OCR_ONLY names the languages, `ru uk` say.
#[test]
#[ignore = "measures, and needs an OCR engine"]
fn languages_read() {
    let named = std::env::var("SHORUI_OCR_ENGINE").ok().and_then(|k| Kind::from_key(&k)).unwrap_or(Kind::Windows);
    let mut engine: Box<dyn Engine> = match std::env::var_os("SHORUI_OCR_DIR") {
        Some(dir) if named.neural() => {
            let began = std::time::Instant::now();
            let n = crate::neural::Neural::load(Path::new(&dir), named).unwrap();
            println!("{} Loaded in {:.0?}.", n.describe(), began.elapsed());
            Box::new(n)
        }
        _ => Box::new(Windows::new().unwrap()),
    };
    let only = std::env::var("SHORUI_OCR_ONLY").unwrap_or_default();
    let _desk = Desk::open(&testing::file("before-languages.pdf", &[Page::Text("open")], false, 0));
    let mut files: Vec<_> = std::fs::read_dir(std::env::var_os("SHORUI_OCR_SCANS").unwrap()).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "pdf")).collect();
    files.sort();
    println!("page | letters right | words found | seconds");
    for path in files {
        let name = path.file_stem().unwrap().to_str().unwrap();
        if !only.is_empty() && !only.split(' ').any(|o| name.split(' ').next() == Some(o)) {
            continue;
        }
        let want = std::fs::read_to_string(path.with_extension("txt")).unwrap();
        let (id, _) = pages::open(&path, None).unwrap();
        let (bgra, w, h, scale) = pages::call(move |w| render_for_ocr(w.page(id, 0).unwrap())).unwrap().unwrap();
        pages::close(id);
        let began = std::time::Instant::now();
        let lines = engine.recognise(&bgra, w, h).unwrap_or_default();
        let time = began.elapsed();
        let got: String = crate::columns::arrange(crate::ocr::to_points(lines, scale)).0.iter().collect();
        let mut words: Vec<&str> = got.split_whitespace().collect();
        let all: Vec<&str> = want.split_whitespace().collect();
        let found = all.iter().filter(|w| words.iter().position(|g| g == *w).map(|at| words.swap_remove(at)).is_some()).count();
        println!("{name:18} | {:5.1} | {:5.1} | {:.2}", right(&want, &got) * 100.0, found as f32 * 100.0 / all.len() as f32, time.as_secs_f32());
        if std::env::var_os("SHORUI_OCR_SHOW").is_some() {
            println!("{got}");
        }
    }
    println!("memory at most: {:?} MB", memory());
}

/// Everything in a file, with what is packed in it unpacked: PDFs, and the zips of Word and EPUB.
fn all_of(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap();
    let mut out = String::from_utf8_lossy(&bytes).into_owned();
    if let Some(z) = crate::books::zip::Zip::of(std::io::Cursor::new(bytes)) {
        z.names().filter_map(|n| z.read(n)).for_each(|b| out += &String::from_utf8_lossy(&b));
    }
    out
}

/// Turns a PDF into each of these and gives back all that is in them.
fn converted(from: &Path) -> Vec<(&'static str, String)> {
    let from = from.to_path_buf();
    // PDFium belongs to one thread at a time.
    pages::call(move |_| {
        ["docx", "md", "epub", "txt", "html"].map(|end| {
            let to = from.with_extension(format!("out.{end}"));
            let _ = std::fs::remove_file(&to);
            let made = crate::convert::work::convert(std::slice::from_ref(&from), &to, None, crate::convert::to_pdf::Paper::A4).unwrap();
            (end, all_of(&made))
        }).to_vec()
    }).unwrap()
}

/// Two lines of a scan as the large engine reads it, and where the first word of the first one is.
fn a_letter() -> (Recognised, [f32; 4]) {
    let r = read(&[("Zebrawald lives here", 40.0, 40.0, 7.0, 12.0), ("Okapi stays on this page", 40.0, 90.0, 7.0, 12.0)]);
    (r, [38.0, 38.0, 40.0 + 9.0 * 7.0, 54.0])
}

/// What an engine read of a scan before is not used any more once something on it was redacted, whoever says it again.
#[test]
fn a_searchable_copy_never_has_what_was_redacted() {
    let file = testing::file("strict copy.pdf", &[Page::Text("typed"), Page::Scan(64)], false, 0);
    let d = Desk::open(&file);
    let kind = Kind::from_key("large").unwrap();
    d.ask(Req::OcrEngine(kind));
    let (first, place) = a_letter();
    let tell = |epoch, r: &Recognised| d.ask(Req::Ocr { id: d.id, page: 1, epoch, kind, stand_in: false, result: Some(r.clone()) });
    tell(0, &first);
    let (all, before) = make(&d, "strict before.pdf");
    assert!(!notice(&all).1 && words_of(&texts(&before, None)[1]).contains("Zebrawald"));
    let all = d.edit(Edit::Redact { marks: vec![(1, place)], keep_maker: false });
    assert!(all.iter().any(|r| matches!(r, Resp::Edited { note: "Redacted.", .. })));
    // Late words about the page as it was, then what is read of it now.
    tell(0, &first);
    tell(1, &read(&[("lives here", 110.0, 40.0, 7.0, 12.0), ("Okapi stays on this page", 40.0, 90.0, 7.0, 12.0)]));
    let (all, copy) = make(&d, "strict after.pdf");
    assert!(!notice(&all).1, "{:?}", notice(&all));
    let now = words_of(&texts(&copy, None)[1]);
    assert!(now.contains("Okapi") && !now.contains("Zebra"), "{now}");
    // Found by nobody who searches either.
    d.ask(Req::Search { id: d.id, query: "Zebrawald".into(), stamp: u64::MAX, case: false, whole: false });
    assert!(!d.until(|r| matches!(r, Resp::SearchDone { .. })).iter().any(|r| matches!(r, Resp::Hits { .. })));
}

/// A scan that was made searchable, redacted and saved: its text under the picture has lost the words too, so Word,
/// Markdown and EPUB don't get them.
#[test]
fn a_redacted_scan_is_converted_without_what_was_cut() {
    let file = testing::file("strict convert.pdf", &[Page::Text("Zebrawald typed"), Page::Scan(64)], false, 0);
    let (first, place) = a_letter();
    let copy = {
        let d = Desk::open(&file);
        said(&d, 1, &first);
        make(&d, "strict searchable.pdf").1
    };
    let d = Desk::open(&copy);
    // The words come out before, or this would prove nothing.
    for (end, text) in converted(&copy) {
        assert!(text.contains("Zebrawald") && text.contains("Okapi"), "{end}: {}", text.len());
    }
    let id = d.id;
    let typed = pages::call(move |w| line_rects(&w.text(id, 0).unwrap().boxes[..9])).unwrap();
    let marks = typed.into_iter().map(|r| (0, r)).chain([(1, place)]).collect();
    assert!(d.edit(Edit::Redact { marks, keep_maker: false }).iter().any(|r| matches!(r, Resp::Edited { note: "Redacted.", .. })));
    let to = testing::folder().join("strict redacted.pdf");
    d.ask(Req::Save { id, path: to.clone(), over: false });
    d.until(|r| matches!(r, Resp::JobDone));
    for (end, text) in converted(&to) {
        assert!(!text.contains("Zebra") && !text.contains("wald") && text.contains("typed"), "{end}");
    }
}
