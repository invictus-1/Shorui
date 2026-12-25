//! The promise of redaction: what was marked is in no byte of the saved file, packed or not.

use super::*;
use crate::{
    render::{
        Edit, Req, Resp, pages,
        tests::{Desk, failure, save, step, words},
    },
    testing,
};

/// A file of these objects. The first is the root.
fn file(parts: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let (mut out, mut at) = (b"%PDF-1.7\n".to_vec(), Vec::new());
    for (k, p) in parts.iter().enumerate() {
        at.push(out.len());
        out.extend(format!("{} 0 obj\n", k + 1).bytes());
        out.extend(p);
        out.extend(b"\nendobj\n");
    }
    let start = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).bytes());
    at.iter().for_each(|a| out.extend(format!("{a:010} 00000 n \n").bytes()));
    out.extend(format!("trailer<</Size {}/Root 1 0 R{trailer}>>\nstartxref\n{start}\n%%EOF", at.len() + 1).bytes());
    out
}

fn thing(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn stream(head: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<<{head}/Length {}>>stream\n", data.len()).into_bytes();
    out.extend(data);
    out.extend(b"\nendstream");
    out
}

fn squeezed(head: &str, data: &[u8]) -> Vec<u8> {
    stream(&format!("{head}/Filter/FlateDecode"), &miniz_oxide::deflate::compress_to_vec_zlib(data, 6))
}

/// A file with pages of 400 by 600 that draw this. `names`: what they can show, and `page`: what else a page has.
/// Object 3 is the font, page `k` is 4 + 2 * k, and `more` come behind the pages.
fn drawn(draws: &[&str], names: &str, page: &str, root: &str, more: &[Vec<u8>]) -> Vec<u8> {
    let kids: String = (0..draws.len()).map(|k| format!("{} 0 R ", 4 + 2 * k)).collect();
    let mut parts = vec![
        thing(&format!("<</Type/Catalog/Pages 2 0 R{root}>>")),
        thing(&format!("<</Type/Pages/Kids[{kids}]/Count {}/MediaBox[0 0 400 600]/Resources<</Font<</F 3 0 R>>{names}>>>>", draws.len())),
        thing("<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>"),
    ];
    for (k, d) in draws.iter().enumerate() {
        parts.push(thing(&format!("<</Type/Page/Parent 2 0 R/Contents {} 0 R{}>>", 5 + 2 * k, if k == 0 { page } else { "" })));
        parts.push(squeezed("", d.as_bytes()));
    }
    parts.extend_from_slice(more);
    file(&parts, "")
}

fn open(name: &str, bytes: &[u8]) -> Desk {
    let path = testing::folder().join(name);
    std::fs::write(&path, bytes).unwrap();
    Desk::open(&path)
}

/// Marks this on the first page, in points from the top-left corner.
fn cut(d: &Desk, areas: &[[f32; 4]]) -> Vec<Resp> {
    d.edit(Edit::Redact { marks: areas.iter().map(|a| (0, *a)).collect(), keep_maker: false })
}

/// All of a file: as it is, and every stream unpacked.
fn everything(bytes: &[u8]) -> Vec<Vec<u8>> {
    let f = File::read(bytes.to_vec()).expect("the saved file isn't plain");
    let mut all = vec![bytes.to_vec()];
    for o in f.all.values() {
        if let Obj::Stream(d, data) = o {
            all.push(f.unpack(d, f.raw(data)).expect("a stream").0);
        }
        // Texts written in other ways.
        let mut plain = Vec::new();
        strings(o, &mut plain);
        all.push(plain);
    }
    all
}

fn strings(o: &Obj, out: &mut Vec<u8>) {
    match o {
        Obj::Str(s) => {
            out.extend(s);
            out.push(b' ');
            out.extend(text(s).bytes());
            out.push(b' ');
        }
        Obj::Arr(a) => a.iter().for_each(|o| strings(o, out)),
        Obj::Dict(d) | Obj::Stream(d, _) => d.0.iter().for_each(|(_, o)| strings(o, out)),
        _ => {}
    }
}

fn holds(bytes: &[u8], word: &str) -> bool {
    everything(bytes).iter().any(|b| b.windows(word.len()).any(|w| w == word.as_bytes()))
}

/// Saves it and looks for each word: `gone` in no part of the file, `kept` in some.
fn proof(d: &Desk, name: &str, gone: &[&str], kept: &[&str]) -> Vec<u8> {
    let bytes = std::fs::read(save(d, name)).unwrap();
    for w in gone {
        assert!(!holds(&bytes, w), "{w} is still in {name}");
    }
    for w in kept {
        assert!(holds(&bytes, w), "{w} is missing in {name}");
    }
    bytes
}

/// How many pages became pictures, by what was said.
fn pictures(all: &[Resp]) -> bool {
    assert_eq!(failure(all), None);
    assert!(all.iter().any(|r| matches!(r, Resp::Edited { note: "Redacted.", .. })));
    all.iter().any(|r| matches!(r, Resp::Notice { text, .. } if text.contains("became")))
}

#[test]
fn text_is_gone_from_every_place_that_told_it() {
    // The letters under the mark are written in one piece, in pieces, and by two other commands.
    let draws = "/P <</MCID 0/ActualText(Zebra1)>> BDC BT /F 20 Tf 40 500 Td (Left Zebra1 right) Tj ET EMC \
        BT /F 20 Tf 40 460 Td [(Lead Zeb) -30 (ra2) 20 ( tail)] TJ 0 -24 TD (Zebra3) ' ET \
        /Span <</ActualText(Quagga told)>> BDC BT /F 20 Tf 40 100 Td (Quagga) Tj ET EMC";
    let root = "/Outlines 8 0 R/StructTreeRoot 10 0 R/Metadata 13 0 R/PieceInfo<</X(Zebra1 piece)>>";
    let more = [
        thing("<</First 9 0 R/Last 9 0 R/Count 1>>"),
        thing("<</Parent 8 0 R/Title(About Zebra1)/Dest[4 0 R/Fit]>>"),
        thing("<</Type/StructTreeRoot/K 11 0 R>>"),
        thing("<</S/P/P 10 0 R/Pg 4 0 R/K[0 12 0 R]/Alt(Zebra1 alt)/ActualText<FEFF005A00650062007200610031>>>"),
        thing("<</S/Span/P 11 0 R/Pg 6 0 R/K 0/Alt(Okapi alt)>>"),
        stream("/Type/Metadata/Subtype/XML", b"<x>about zebra1</x>"),
        stream("/Width 1/Height 1/BitsPerComponent 8/ColorSpace/DeviceGray", b"Zebra1 thumb"),
    ];
    let bytes = drawn(&[draws, "BT /F 20 Tf 40 500 Td (Okapi) Tj ET"], "", "/Thumb 14 0 R/PieceInfo<</Y(Zebra1 page)>>", root, &more);
    let d = open("cut-text.pdf", &bytes);
    // "Left " is 47 wide, "Zebra1" 62. The second line begins further right.
    let all = cut(&d, &[[80.0, 82.0, 146.0, 104.0], [91.0, 122.0, 157.0, 144.0], [38.0, 170.0, 110.0, 194.0]]);
    assert!(!pictures(&all));
    let now = words(&d, 0);
    assert!(now.contains("Left") && now.contains("right") && now.contains("Lead") && now.contains("tail") && now.contains("Quagga") && !now.contains("Zeb"), "{now:?}");
    let out = proof(&d, "cut-text-saved.pdf", &["Zebra", "zebra", "Zeb", "ra2"], &["Quagga told", "Okapi", "Okapi alt", "Left "]);
    // Written once, whole and without anything older.
    assert_eq!(out.windows(5).filter(|w| *w == b"%%EOF").count(), 1);
    // What stays doesn't move.
    let place = |d: &Desk, w: &str| {
        let (id, w) = (d.id, w.to_string());
        pages::call(move |x| {
            let t = x.text(id, 0).unwrap();
            let all: String = t.chars.iter().collect();
            t.boxes[all[..all.find(&w).unwrap()].chars().count()][0]
        })
        .unwrap()
    };
    let after = place(&d, "tail");
    drop(d);
    let d = open("cut-text-before.pdf", &bytes);
    assert!((place(&d, "tail") - after).abs() < 0.1, "{after}");
}

#[test]
fn pictures_lose_what_is_covered() {
    // Dots that count up, so that each row can be found again. One raw, one as a JPEG, with a mask that has a shape.
    let raw: Vec<u8> = (0..100 * 100 * 3u32).map(|k| (k % 251) as u8).collect();
    let mask = vec![255u8; 50 * 50];
    let photo: Vec<u8> = (0..64 * 64).flat_map(|k| if k % 64 < 32 { [200, 40, 40] } else { [40, 40, 200] }).collect();
    let more = [
        squeezed("/Type/XObject/Subtype/Image/Width 100/Height 100/ColorSpace/DeviceRGB/BitsPerComponent 8/SMask 11 0 R", &raw),
        stream("/Type/XObject/Subtype/Image/Width 64/Height 64/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/DCTDecode", &jpeg(&photo, 64, 64, false).unwrap()),
        thing("null"),
        squeezed("/Type/XObject/Subtype/Image/Width 50/Height 50/ColorSpace/DeviceGray/BitsPerComponent 8", &mask),
    ];
    // Every page lists both pictures. The second page shows neither, the third the raw one.
    let draws = ["q 200 0 0 200 100 300 cm /A Do Q q 200 0 0 200 100 50 cm /B Do Q", "0 0 10 10 re f"];
    let bytes = drawn(&draws, "/XObject<</A 8 0 R/B 9 0 R>>", "", "", &more);
    let d = open("cut-pictures.pdf", &bytes);
    // The lower left quarter of the first, all of the second.
    assert!(!pictures(&cut(&d, &[[100.0, 200.0, 200.0, 300.0], [90.0, 340.0, 310.0, 560.0]])));
    let out = std::fs::read(save(&d, "cut-pictures-saved.pdf")).unwrap();
    let f = File::read(out.clone()).unwrap();
    let pics: Vec<(usize, Vec<u8>)> = f.all.values().filter_map(|o| {
        let Obj::Stream(d, data) = o else { return None };
        d.is("Subtype", "Image").then(|| (d.get("Width").unwrap().num().unwrap() as usize, f.unpack(d, f.raw(data)).unwrap().0))
    }).collect();
    assert_eq!(pics.len(), 3, "an old picture is still there");
    let of = |w: usize| &pics.iter().find(|p| p.0 == w).unwrap().1;
    for y in 0..100usize {
        for x in 0..100usize {
            let dot = &of(100)[(y * 100 + x) * 3..][..3];
            let old = &raw[(y * 100 + x) * 3..][..3];
            if x < 50 && y >= 50 { assert_eq!(dot, [0, 0, 0], "{x} {y}") } else if x > 51 || y < 48 { assert_eq!(dot, old, "{x} {y}") }
        }
    }
    assert!((25..50).all(|y| of(50)[y * 50..y * 50 + 25].iter().all(|v| *v == 0)));
    let seen = image::load_from_memory(of(64)).unwrap().into_rgb8();
    assert!(seen.pixels().all(|p| p.0.iter().all(|v| *v < 12)), "the JPEG still shows something");
}

#[test]
fn drawings_are_cut_at_the_edge_of_a_mark() {
    // A line across, a filled corner, a curve and a shape that is wholly under the mark.
    let draws = "2 w 20 300 m 380 300 l S 1 0 0 rg 100 200 77.125 91.5 re f 0 0 1 RG 50 350 m 150 450 250 250 350 350 c S \
        0 1 0 rg 151.375 281.625 m 161.375 288.875 l 171.125 281.625 l h B 0 0 0 rg 300 500 20.5 20.5 re f";
    let d = open("cut-drawing.pdf", &drawn(&[draws], "", "", "", &[]));
    assert!(!pictures(&cut(&d, &[[150.0, 240.0, 250.0, 320.0]])));
    let bytes = std::fs::read(save(&d, "cut-drawing-saved.pdf")).unwrap();
    let f = File::read(bytes).unwrap();
    let page = f.pages().unwrap()[0];
    let draws = f.plain(f.get(f.all[&page].dict().unwrap(), "Contents").unwrap()).unwrap();
    let words = String::from_utf8_lossy(&draws).into_owned();
    for gone in ["151.375", "161.375", "171.125", "281.625", "77.125 291.5"] {
        assert!(!words.contains(gone), "{gone} in {words}");
    }
    assert!(words.contains("300 500 20.5 20.5 re"));
    // No corner of anything that is left lies inside the mark (x 150 to 250, y 280 to 360).
    let mut r = Reader::new(&draws, 0, true);
    let mut args = Vec::new();
    while let Some(o) = r.next() {
        match o {
            Obj::Op(w) => {
                if matches!(w.as_slice(), b"m" | b"l") {
                    let [x, y] = nums::<2>(&args).unwrap();
                    assert!(!(x > 150.01 && x < 249.99 && y > 280.01 && y < 359.99), "{x} {y}");
                }
                args.clear();
            }
            o => args.push(o),
        }
    }
}

#[test]
fn drawings_in_drawings_are_cut_for_this_page_only() {
    let more = [
        squeezed("/Type/XObject/Subtype/Form/BBox[0 0 400 600]/Matrix[1 0 0 1 10 0]/Resources<</Font<</G 3 0 R>>/XObject<</Y 9 0 R>>>>", b"BT /G 20 Tf 40 500 Td (Outer) Tj ET /Y Do"),
        squeezed("/Type/XObject/Subtype/Form/BBox[0 0 400 600]/Resources<</Font<</F 3 0 R>>>>", b"BT /F 20 Tf 40 400 Td (Zebra Inner) Tj ET"),
    ];
    let names = "/XObject<</X 8 0 R>>";
    let d = open("cut-forms.pdf", &drawn(&["/X Do", "BT /F 20 Tf 40 500 Td (Second) Tj ET"], names, "", "", &more));
    assert!(words(&d, 0).contains("Zebra"));
    assert!(!pictures(&cut(&d, &[[45.0, 180.0, 107.0, 206.0]])));
    let now = words(&d, 0);
    assert!(now.contains("Outer") && now.contains("Inner") && !now.contains("Zebra"), "{now:?}");
    // The second page listed it too, without showing it.
    proof(&d, "cut-forms-saved.pdf", &["Zebra"], &["Outer", "Second"]);

    // Shown on another page as well, it stays there: only this page was marked.
    drop(d);
    let d = open("cut-forms-both.pdf", &drawn(&["/X Do", "/X Do"], names, "", "", &more));
    assert!(!pictures(&cut(&d, &[[45.0, 180.0, 107.0, 206.0]])));
    assert!(!words(&d, 0).contains("Zebra") && words(&d, 1).contains("Zebra"));
}

#[test]
fn notes_links_and_fields_under_a_mark_go() {
    let more = [
        thing("<</Type/Annot/Subtype/Highlight/Rect[40 490 200 520]/QuadPoints[40 520 200 520 40 490 200 490]/Contents(Zebra marked)/Popup 9 0 R>>"),
        thing("<</Type/Annot/Subtype/Popup/Rect[300 10 390 60]/Parent 8 0 R/Contents(Zebra window)>>"),
        thing("<</Type/Annot/Subtype/Text/Rect[300 300 320 320]/IRT 8 0 R/Contents(Zebra answer)>>"),
        thing("<</Type/Annot/Subtype/Link/Rect[40 440 200 470]/A<</S/URI/URI(https://zebra.example)>>>>"),
        thing("<</Type/Annot/Subtype/Text/Rect[300 200 320 220]/Contents(Okapi note)>>"),
        // A field shown twice, once under the mark, in a group that has the value too.
        thing("<</T(group)/V(Zebra group)/Kids[14 0 R]>>"),
        thing("<</FT/Tx/T(name)/V(Zebra typed)/DV(Zebra first)/Parent 13 0 R/Kids[15 0 R 16 0 R]/DA(/F 12 Tf)>>"),
        thing("<</Type/Annot/Subtype/Widget/Parent 14 0 R/Rect[40 390 200 420]/F 4/AP<</N 17 0 R>>>>"),
        thing("<</Type/Annot/Subtype/Widget/Parent 14 0 R/Rect[40 90 200 120]/F 4/AP<</N 17 0 R>>>>"),
        squeezed("/Type/XObject/Subtype/Form/BBox[0 0 160 30]/Resources<</Font<</F 3 0 R>>>>", b"BT /F 12 Tf 2 5 Td (Zebra shown) Tj ET"),
        thing("<</Type/Annot/Subtype/Widget/FT/Tx/T(other)/V(Okapi typed)/Rect[40 40 200 70]/F 4/DA(/F 12 Tf)>>"),
    ];
    let page = "/Annots[8 0 R 9 0 R 10 0 R 11 0 R 12 0 R 15 0 R 16 0 R 18 0 R]";
    let root = "/AcroForm<</Fields[13 0 R 18 0 R]/CO[14 0 R]/DR<</Font<</F 3 0 R>>>>/XFA[(datasets)(<name>Zebra xfa</name>)]>>";
    let d = open("cut-notes.pdf", &drawn(&["0 0 1 1 re f", "0 0 1 1 re f"], "", page, root, &more));
    assert!(!pictures(&cut(&d, &[[30.0, 70.0, 210.0, 220.0]])));
    let bytes = proof(&d, "cut-notes-saved.pdf", &["Zebra", "zebra"], &["Okapi note", "Okapi typed"]);
    let f = File::read(bytes).unwrap();
    let page = f.pages().unwrap()[0];
    assert_eq!(f.get(f.all[&page].dict().unwrap(), "Annots").unwrap().arr().unwrap().len(), 2);
}

#[test]
fn what_can_t_be_cut_becomes_a_picture() {
    let line = "BT /F 20 Tf 40 500 Td (Zebra secret) Tj ET BT /F 20 Tf 40 300 Td (Okapi) Tj ET";
    let kinds: [(&str, String, &str, Vec<Vec<u8>>); 5] = [
        // Letters the file draws itself.
        ("drawn", "BT /T 20 Tf 40 500 Td (a) Tj ET".into(), "/Font<</F 3 0 R/T 8 0 R>>", vec![
            thing("<</Type/Font/Subtype/Type3/FontBBox[0 0 10 10]/FontMatrix[0.1 0 0 0.1 0 0]/CharProcs<</a 9 0 R>>/Encoding<</Differences[97/a]>>/FirstChar 97/LastChar 97/Widths[10]>>"),
            stream("", b"10 0 0 0 10 10 d1 0 0 7.5 7.25 re f % Zebra"),
        ]),
        // A pattern of small drawings.
        ("pattern", "/Pattern cs /Z scn 30 480 200 50 re f".into(), "/Font<</F 3 0 R>>/Pattern<</Z 8 0 R>>", vec![
            stream("/Type/Pattern/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 50 50]/XStep 50/YStep 50/Resources<</Font<</F 3 0 R>>>>", b"BT /F 10 Tf 0 10 Td (Zebra) Tj ET"),
        ]),
        // A soft mask.
        ("mask", format!("/G gs {line}"), "/Font<</F 3 0 R>>/ExtGState<</G<</SMask<</S/Luminosity/G 8 0 R>>>>>>", vec![
            stream("/Type/XObject/Subtype/Form/Group<</S/Transparency/CS/DeviceGray>>/BBox[0 0 400 600]", b"1 g 0 0 400 600 re f % Zebra"),
        ]),
        // A font that doesn't say how wide its letters are.
        ("font", line.replace("/F 20", "/N 20"), "/Font<</F 3 0 R/N 8 0 R>>", vec![thing("<</Type/Font/Subtype/TrueType/BaseFont/Nobody>>")]),
        // Commands that can't be read.
        ("broken", format!("{line} (open"), "", vec![]),
    ];
    for (name, draws, names, more) in kinds {
        // The list of names has a font already, so these come first.
        let mut bytes = drawn(&[&draws, "0 0 1 1 re f"], "", "", "", &more);
        if !names.is_empty() {
            let list = "/Font<</F 3 0 R>>";
            let text = bytes.windows(list.len()).position(|w| w == list.as_bytes()).unwrap();
            // Built again with the longer list: the places in the table move.
            bytes.splice(text..text + list.len(), names.bytes());
            bytes = moved(bytes);
        }
        let d = open(&format!("cut-{name}.pdf"), &bytes);
        let all = cut(&d, &[[30.0, 70.0, 240.0, 125.0]]);
        assert!(pictures(&all), "{name}");
        assert_eq!(words(&d, 0).trim(), "", "{name}");
        let out = proof(&d, &format!("cut-{name}-saved.pdf"), &["Zebra", "secret"], &[]);
        // It is one picture, with black where the mark was and the rest as before.
        let f = File::read(out).unwrap();
        let pics: Vec<_> = f.all.values().filter(|o| o.dict().is_some_and(|d| d.is("Subtype", "Image"))).collect();
        assert_eq!(pics.len(), 1, "{name}");
        let Obj::Stream(dict, data) = pics[0] else { panic!() };
        let (w, h) = (dict.get("Width").unwrap().num().unwrap(), dict.get("Height").unwrap().num().unwrap());
        let dots = f.unpack(dict, f.raw(data)).unwrap().0;
        let step = dots.len() / (w * h) as usize;
        let at = |x: f64, y: f64| dots[((y / 600.0 * h) as usize * w as usize + (x / 400.0 * w) as usize) * step];
        assert!((35..235).step_by(5).all(|x| (75..120).step_by(3).all(|y| at(f64::from(x), f64::from(y)) == 0)), "{name}");
        assert_eq!(at(390.0, 590.0), 255, "{name}");
        // Its text is kept as dots.
        if matches!(name, "mask" | "font") {
            assert!((40..100).any(|x| (285..300).any(|y| at(f64::from(x), f64::from(y)) < 100)), "{name}: the rest is gone");
        }
    }
}

/// The same objects with a new table.
fn moved(bytes: Vec<u8>) -> Vec<u8> {
    let (mut parts, mut at) = (Vec::new(), 0);
    let find = |from: usize, what: &[u8]| bytes[from..].windows(what.len()).position(|w| w == what).map(|p| p + from);
    while let Some(from) = find(at, b" 0 obj\n") {
        let to = find(from, b"\nendobj\n").unwrap();
        parts.push(bytes[from + 7..to].to_vec());
        at = to;
    }
    file(&parts, "")
}

#[test]
fn undo_brings_it_back_until_it_is_saved() {
    let d = open("cut-undo.pdf", &drawn(&["BT /F 20 Tf 40 500 Td (Zebra stays) Tj ET"], "", "", "", &[]));
    let area = [38.0, 80.0, 98.0, 106.0];
    cut(&d, &[area]);
    assert!(!words(&d, 0).contains("Zebra"));
    step(&d, true);
    assert!(words(&d, 0).contains("Zebra stays"));
    step(&d, false);
    assert!(!words(&d, 0).contains("Zebra") && words(&d, 0).contains("stays"));
    let path = testing::folder().join("cut-undo-saved.pdf");
    d.ask(Req::Save { id: d.id, path: path.clone(), over: false });
    let all = d.until(|r| matches!(r, Resp::JobDone));
    assert!(all.iter().any(|r| matches!(r, Resp::Final { .. })) && failure(&all).is_none());
    // There is nothing to undo any more, also not in memory.
    let id = d.id;
    assert_eq!(pages::call(move |w| (w.docs[&id].undo.len(), w.docs[&id].redo.len())), Ok((0, 0)));
    step(&d, true);
    assert!(!words(&d, 0).contains("Zebra"));
    // Undone before it is saved, there was no redaction.
    drop(d);
    let d = open("cut-undo-2.pdf", &drawn(&["BT /F 20 Tf 40 500 Td (Zebra stays) Tj ET"], "", "", "", &[]));
    cut(&d, &[area]);
    step(&d, true);
    d.ask(Req::Save { id: d.id, path, over: false });
    assert!(!d.until(|r| matches!(r, Resp::JobDone)).iter().any(|r| matches!(r, Resp::Final { .. })));
}

/// It can't be cut without its password, and what is cut opens without one: the question before says so.
#[test]
fn a_file_with_a_password_is_cut_and_opens_without_it() {
    let file = testing::folder().join("cut-locked.pdf");
    std::fs::write(&file, include_bytes!("test-files/locked.pdf")).unwrap();
    let d = Desk::open(&testing::file("beside-cut-locked.pdf", &[testing::Page::Text("open")], false, 0));
    let (id, _) = pages::open(&file, Some("paper boat".into())).unwrap();
    let said = |id| pages::text(id, 0).unwrap().chars.iter().collect::<String>();
    assert_eq!(said(id).trim(), "page 1");
    pages::edit(id, Edit::Redact { marks: vec![(0, [38.0, 78.0, 86.0, 106.0])], keep_maker: false }, None).unwrap();
    assert_eq!(said(id).trim(), "1");
    // Undone, it is locked as before, and cut again it isn't.
    pages::history(id, true).unwrap();
    assert!(said(id).contains("page") && !pages::bytes(id).unwrap().1);
    pages::history(id, false).unwrap();
    assert!(!said(id).contains("page") && pages::bytes(id).unwrap().1);
    // Saved over the locked one.
    d.ask(Req::Save { id, path: file.clone(), over: false });
    let all = d.until(|r| matches!(r, Resp::JobDone));
    assert!(failure(&all).is_none() && all.iter().any(|r| matches!(r, Resp::Final { .. })));
    pages::close(id);
    let bytes = std::fs::read(&file).unwrap();
    assert!(!bytes.windows(8).any(|w| w == b"/Encrypt"));
    let (id, sheets) = pages::open(&file, None).unwrap();
    assert_eq!((said(id).trim(), sheets.sizes.len()), ("1", 3));
    // The other pages say it too, and weren't marked.
    assert!(pages::text(id, 1).unwrap().chars.iter().collect::<String>().contains("page 2"));
    pages::close(id);
}

/// What is on the first page: its words, how many marks, and what its fields say.
fn page_now(d: &Desk) -> (String, usize, Vec<String>) {
    d.ask(Req::Marks { id: d.id, page: 0 });
    let Some(Resp::Marks { items, .. }) = d.until(|r| matches!(r, Resp::Marks { .. })).pop() else { panic!() };
    d.ask(Req::Fields { id: d.id, page: 0 });
    let Some(Resp::Fields { fields, .. }) = d.until(|r| matches!(r, Resp::Fields { .. })).pop() else { panic!() };
    (words(d, 0), items.len(), fields.iter().map(|f| f.value.clone()).collect())
}

/// Written, drawn, marked, filled in and cut to a frame first: what lies on a marked place goes with it, the rest
/// stays, and all of it can be taken back and done again one by one.
#[test]
fn what_was_put_on_a_marked_place_goes_with_it() {
    use crate::render::{Markup, forms::Value, marks::{Change, Mark, Shape}};
    let field = |name: &str, y: u32| thing(&format!("<</Type/Annot/Subtype/Widget/FT/Tx/T({name})/DA(/F 12 Tf 0 g)/Rect[40 {y} 200 {}]/F 4>>", y + 20));
    let root = "/AcroForm<</Fields[6 0 R 7 0 R]/DR<</Font<</F 3 0 R>>>>/DA(/F 12 Tf 0 g)>>";
    let bytes = drawn(&["BT /F 20 Tf 40 500 Td (Zebra stays) Tj ET"], "", "/Annots[6 0 R 7 0 R]", root, &[field("one", 440), field("two", 200)]);
    let d = open("cut-together.pdf", &bytes);
    let color = [37, 99, 235];
    let text = |at, text: &str| Edit::Mark(Change::Add { page: 0, mark: Mark::Text { at, wide: 200.0, text: text.into(), size: 14.0, color, quarters: 0 } });
    let fill = |index, name: &str, value: &str| Edit::Fill { page: 0, index, name: name.into(), value: Value::Text(value.into()) };
    let edits = vec![
        fill(0, "one", "Zebra filled"),
        fill(1, "two", "Okapi filled"),
        text([44.0, 84.0], "Zebra typed Зебра 斑马 シマウマ 얼룩말"),
        text([60.0, 300.0], "Okapi typed Окапи"),
        Edit::Ink { page: 0, points: vec![[40.0, 95.0], [90.0, 95.0]], color, width: 3.0 },
        Edit::Note { page: 0, at: [60.0, 95.0], text: "Zebra note".into() },
        Edit::Markup { kind: Markup::Highlight, from: (0, 0), to: (0, 4), color },
        Edit::Mark(Change::Add { page: 0, mark: Mark::Shape { shape: Shape::Rectangle, from: [300.0, 300.0], to: [360.0, 340.0], color, width: 2.0 } }),
        Edit::Crop { page: 0, frame: [20.0, 40.0, 390.0, 560.0], pages: vec![0] },
        // The word, and the edge of the first field, as they are seen now.
        Edit::Redact { marks: vec![(0, [18.0, 40.0, 78.0, 66.0]), (0, [100.0, 105.0, 110.0, 115.0])], keep_maker: false },
    ];
    let mut all = vec![page_now(&d)];
    for e in edits {
        assert_eq!(failure(&d.edit(e)), None, "edit {}", all.len());
        all.push(page_now(&d));
    }
    let last = all.last().unwrap();
    assert!(!last.0.contains("Zebra") && last.0.contains("stays"), "{last:?}");
    assert_eq!((last.1, &last.2[..]), (2, &["Okapi filled".to_string()][..]));
    for k in (0..all.len() - 1).rev() {
        step(&d, true);
        assert_eq!(page_now(&d), all[k], "back to {k}");
    }
    for (k, then) in all.iter().enumerate().skip(1) {
        step(&d, false);
        assert_eq!(page_now(&d), *then, "on to {k}");
    }
    proof(&d, "cut-together-saved.pdf", &["Zebra", "zebra", "Зебра", "斑马", "シマウマ", "얼룩말"], &["Okapi filled", "Okapi typed", "Окапи", "stays"]);
}

/// Not a test: works on the files that another program made in the folder `SHORUI_PROOF`, for that program to look
/// at. Beside each `<name>.in.pdf` is `<name>.txt` with the words that have to go, one in each line.
#[test]
#[ignore = "makes files for another program"]
fn files_for_another_program() {
    use crate::render::{Markup, line_rects, forms::Value, marks::{Change, Mark, Shape}};
    let folder = std::path::PathBuf::from(std::env::var_os("SHORUI_PROOF").expect("SHORUI_PROOF says where"));
    let color = [225, 29, 72];
    for e in std::fs::read_dir(&folder).unwrap() {
        let path = e.unwrap().path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".in.pdf")).map(str::to_string) else { continue };
        let d = Desk::open(&path);
        let secret = std::fs::read_to_string(folder.join(format!("{name}.txt"))).unwrap();
        let id = d.id;
        let t = pages::call(move |w| w.text(id, 0).unwrap().clone()).unwrap();
        // Where each of the words is, and its first and last letter.
        let mut found = Vec::new();
        for word in secret.lines().filter(|l| !l.is_empty()) {
            // Small capitals are written large, and a word can be parted at the end of a line or have wide gaps.
            let low = |c: char| c.to_lowercase().next().unwrap_or(c);
            let word: Vec<char> = word.chars().map(low).collect();
            let all: Vec<(usize, char)> = t.chars.iter().enumerate().filter(|(_, c)| !matches!(c, ' ' | '\r' | '\n' | '\u{2}' | '\u{ad}' | '\u{fffe}')).map(|(k, c)| (k, low(*c))).collect();
            found.extend(all.windows(word.len()).filter(|w| w.iter().map(|l| l.1).eq(word.iter().copied())).map(|w| (w[0].0, w[word.len() - 1].0 + 1)));
        }
        // Somebody would look for them with the search of the window.
        let seen: usize = secret.lines().filter(|l| !l.is_empty()).map(|word| {
            d.ask(Req::Search { id, query: word.into(), stamp: u64::MAX, case: false, whole: false });
            let all = d.until(|r| matches!(r, Resp::SearchDone { .. }));
            all.iter().map(|r| if let Resp::Hits { page: 0, hits, .. } = r { hits.len() } else { 0 }).sum::<usize>()
        }).sum();
        println!("{name}: {} places, the search finds {seen}", found.len());
        assert!(!found.is_empty(), "{name}: {:?}", t.chars.iter().collect::<String>());
        let go = |e: Edit| assert_eq!(failure(&d.edit(e)), None, "{name}");
        for (from, to) in &found {
            let r = line_rects(&t.boxes[*from..*to])[0];
            let said: String = t.chars[*from..*to].iter().collect();
            go(Edit::Mark(Change::Add { page: 0, mark: Mark::Text { at: [r[0], r[1]], wide: 200.0, text: said.clone(), size: 10.0, color, quarters: 0 } }));
            go(Edit::Note { page: 0, at: [r[0] + 2.0, r[1] + 2.0], text: said.clone() });
            go(Edit::Markup { kind: Markup::Highlight, from: (0, *from as u32), to: (0, *to as u32 - 1), color: [250, 204, 21] });
        }
        for (shape, y) in [(Shape::Rectangle, 640.0), (Shape::Ellipse, 680.0), (Shape::Arrow, 720.0)] {
            go(Edit::Mark(Change::Add { page: 0, mark: Mark::Shape { shape, from: [400.0, y], to: [500.0, y + 25.0], color, width: 3.0 } }));
        }
        go(Edit::Ink { page: 0, points: vec![[400.0, 770.0], [450.0, 760.0], [500.0, 770.0]], color, width: 3.0 });
        go(Edit::Mark(Change::Add { page: 0, mark: Mark::Text { at: [60.0, 640.0], wide: 300.0, text: "Stays: Größe Привет 你好 日本語 한국어".into(), size: 14.0, color, quarters: 0 } }));
        d.ask(Req::Fields { id, page: 0 });
        let Some(Resp::Fields { fields, .. }) = d.until(|r| matches!(r, Resp::Fields { .. })).pop() else { panic!() };
        for f in fields.iter() {
            let said = if f.name == "secret" { secret.lines().next().unwrap() } else { "Filled Größe" };
            go(Edit::Fill { page: 0, index: f.index, name: f.name.clone(), value: Value::Text(said.into()) });
        }
        save_as(&d, &folder.join(format!("{name}.drawn.pdf")));
        let mut marks: Vec<_> = found.iter().flat_map(|(a, b)| line_rects(&t.boxes[*a..*b])).map(|r| (0, r)).collect();
        marks.extend(fields.iter().filter(|f| f.name == "secret").map(|f| (0, f.area)));
        go(Edit::Redact { marks, keep_maker: false });
        // There and back once, as somebody would who isn't sure.
        step(&d, true);
        step(&d, false);
        save_as(&d, &folder.join(format!("{name}.cut.pdf")));
    }
}

fn save_as(d: &Desk, path: &std::path::Path) {
    d.ask(Req::Save { id: d.id, path: path.to_path_buf(), over: false });
    let all = d.until(|r| matches!(r, Resp::JobDone));
    assert_eq!(failure(&all), None);
}

/// Light on dark, a redacted place is one plain field too, also on a page that became a picture.
#[test]
fn a_redacted_place_is_plain_in_night_reading() {
    // The second one is cut as a picture, because its letters don't say how wide they are.
    for (font, picture) in [("/F", false), ("/N", true)] {
        let draw = format!("BT {font} 20 Tf 40 500 Td (Zebra secret) Tj ET BT /F 20 Tf 40 300 Td (Okapi) Tj ET");
        let mut bytes = drawn(&[&draw], "", "", "", &[thing("<</Type/Font/Subtype/TrueType/BaseFont/Nobody>>")]);
        let list = "/Font<</F 3 0 R>>";
        let at = bytes.windows(list.len()).position(|w| w == list.as_bytes()).unwrap();
        bytes.splice(at..at + list.len(), "/Font<</F 3 0 R/N 6 0 R>>".bytes());
        let d = open("cut-night.pdf", &moved(bytes));
        assert_eq!(pictures(&cut(&d, &[[30.0, 70.0, 240.0, 125.0]])), picture);
        let seen = crate::render::tests::at_night(&d, 0);
        let dot = |x: usize, y: usize| seen.pixels[y * seen.size[0] + x].r();
        let first = dot(40, 80);
        assert!((34..236).all(|x| (74..121).all(|y| dot(x, y).abs_diff(first) < 3)), "{font}");
        // The paper is dark, the box and the letters aren't.
        assert!(dot(390, 590) < 40 && first > 180, "{font}: {first} on {}", dot(390, 590));
        assert!((40..100).any(|x| (285..300).any(|y| dot(x, y) > 120)), "{font}");
    }
}

#[test]
fn a_turned_and_cropped_page_is_cut_where_it_was_marked() {
    for turn in [0, 90, 180, 270] {
        let page = format!("/Rotate {turn}/CropBox[20 30 390 580]");
        let d = open("cut-turned.pdf", &drawn(&["BT /F 20 Tf 40 500 Td (Zebra stays) Tj ET"], "", &page, "", &[]));
        let id = d.id;
        // Where the first five letters are, as the window has it.
        let areas = pages::call(move |w| crate::render::line_rects(&w.text(id, 0).unwrap().boxes[..5])).unwrap();
        assert!(!pictures(&cut(&d, &areas)), "{turn}");
        let now = words(&d, 0);
        assert!(now.contains("stays") && !now.contains("Zebra"), "{turn}: {now:?}");
        proof(&d, "cut-turned-saved.pdf", &["Zebra", "Zebr", "ebra"], &["stays"]);
    }
}

/// A font made for the words that are gone would tell their letters.
#[test]
fn a_font_that_shows_nothing_any_more_goes_too() {
    let cut_it = |name: &str, first: &str, second: &str| {
        let more = [
            thing("<</Type/Font/Subtype/Type1/BaseFont/ABCDEF+Hidden/FirstChar 97/LastChar 101/Widths[600 600 600 600 600]/ToUnicode 9 0 R>>"),
            stream("", b"1 begincodespacerange <00> <FF> endcodespacerange 5 beginbfchar <61> <005A> <62> <0065> <63> <0062> <64> <0072> <65> <0061> endbfchar"),
        ];
        let mut bytes = drawn(&[first, second], "", "", "", &more);
        let list = "/Font<</F 3 0 R>>";
        let at = bytes.windows(list.len()).position(|w| w == list.as_bytes()).unwrap();
        bytes.splice(at..at + list.len(), "/Font<</F 3 0 R/S 8 0 R>>".bytes());
        let d = open(name, &moved(bytes));
        assert!(words(&d, 0).contains("Zebra"));
        assert!(!pictures(&cut(&d, &[[38.0, 80.0, 104.0, 106.0]])));
        assert!(words(&d, 0).contains("Okapi") && !words(&d, 0).contains("Zebra"));
        let bytes = std::fs::read(save(&d, name)).unwrap();
        (holds(&bytes, "<005A>") || holds(&bytes, "Hidden"), words(&d, 0), words(&d, 1))
    };
    let secret = "BT /S 20 Tf 40 500 Td (abcde) Tj /F 20 Tf 0 -100 Td (Okapi) Tj ET";
    // Also from the page that only lists it.
    assert!(!cut_it("cut-font.pdf", secret, "BT /F 20 Tf 40 500 Td (Okapi) Tj ET").0);
    // It stays where it is needed: on another page, and for other words of the same one.
    let (there, _, second) = cut_it("cut-font-other.pdf", secret, "BT /S 20 Tf 40 500 Td (abcde) Tj ET");
    assert!(there && second.contains("Zebra"));
    let (there, first, _) = cut_it("cut-font-same.pdf", &format!("{secret} BT /S 20 Tf 40 200 Td (cde) Tj ET"), "");
    assert!(there && first.contains("bra"));
}

/// A font can also be named by the state of the drawing, and in the list for all fields of a form.
#[test]
fn a_font_named_elsewhere_goes_too() {
    let hidden = "<</Type/Font/Subtype/Type1/BaseFont/ABCDEF+Hidden/FirstChar 97/LastChar 101/Widths[600 600 600 600 600]/ToUnicode 9 0 R>>";
    let map = b"1 begincodespacerange <00> <FF> endcodespacerange 5 beginbfchar <61> <005A> <62> <0065> <63> <0062> <64> <0072> <65> <0061> endbfchar";
    let more = |style: &str| [
        thing(hidden),
        stream("", map),
        thing("<</Type/ExtGState/Font[8 0 R 20]>>"),
        thing(&format!("<</Type/Annot/Subtype/Widget/FT/Tx/T(name)/V(Okapi typed)/Rect[40 40 200 70]/F 4/DA(/{style} 12 Tf)>>")),
    ];
    let root = "/AcroForm<</Fields[11 0 R]/DR<</Font<</F 3 0 R/S 8 0 R>>>>>>";
    let state = "BT /G gs 40 500 Td (abcde) Tj ET BT /F 20 Tf 40 400 Td (Okapi) Tj ET";
    let run = |name: &str, draw: &str, second: &str, style: &str| {
        let d = open(name, &drawn(&[draw, second], "/ExtGState<</G 10 0 R>>", "/Annots[11 0 R]", root, &more(style)));
        // PDFium doesn't show a font named like that at all. Whether as text or as a picture: nothing of it may stay.
        assert_eq!(failure(&cut(&d, &[[38.0, 80.0, 104.0, 106.0]])), None, "{name}");
        let bytes = std::fs::read(save(&d, name)).unwrap();
        assert!(holds(&bytes, "Okapi typed"), "{name}");
        assert!(!holds(&bytes, "abcde") || second.contains("abcde"), "{name}");
        holds(&bytes, "<005A>") || holds(&bytes, "Hidden")
    };
    assert!(!run("cut-state.pdf", state, "BT /F 20 Tf 40 500 Td (Okapi) Tj ET", "F"));
    // Another page, or the field itself, still needs it.
    assert!(run("cut-state-other.pdf", state, "BT /G gs 40 500 Td (abcde) Tj ET", "F"));
    assert!(run("cut-state-field.pdf", state, "BT /F 20 Tf 40 500 Td (Okapi) Tj ET", "S"));
}

/// Nobody sees what is in files inside of the file and in scripts, so they go from all of it, wherever they hang.
#[test]
fn attached_files_and_scripts_are_left_out() {
    let more = [
        // 8: a file. 9: its name. 10: a list with it, and one with a script.
        squeezed("/Type/EmbeddedFile", b"Zebra in a file"),
        thing("<</Type/Filespec/F(list.txt)/UF(list.txt)/Desc(Zebra list)/EF<</F 8 0 R>>>>"),
        thing("<</EmbeddedFiles<</Names[(Zebra list)9 0 R]>>/JavaScript<</Names[(one)11 0 R]>>/Dests<</Names[(Okapi place)[6 0 R/Fit]]>>>>"),
        thing("<</S/JavaScript/JS 12 0 R>>"),
        squeezed("", b"app.alert('Zebra script')"),
        // 13: a file on the page, with its window. 15: a button with a script. 16: a link that goes on with one.
        thing("<</Type/Annot/Subtype/FileAttachment/Rect[300 300 320 320]/FS 9 0 R/Popup 14 0 R/Contents(Zebra pin)>>"),
        thing("<</Type/Annot/Subtype/Popup/Rect[300 10 390 60]/Parent 13 0 R/Contents(Zebra window)>>"),
        thing("<</Type/Annot/Subtype/Widget/FT/Tx/T(name)/V(Okapi typed)/Rect[40 40 200 70]/F 4/DA(/F 12 Tf)/A 11 0 R/AA<</K<</S/JavaScript/JS(Zebra key)>>>>>>"),
        thing("<</Type/Annot/Subtype/Link/Rect[40 240 200 270]/A<</S/URI/URI(https://okapi.example)/Next[11 0 R]>>>>"),
        squeezed("/Type/Sound/R 8000", b"Zebra heard"),
        thing("<</Type/Annot/Subtype/Sound/Rect[300 400 320 420]/Sound 17 0 R>>"),
        // 19: a name entry that doesn't say what it is, on a note that stays.
        thing("<</Type/Annot/Subtype/Square/Rect[300 440 320 460]/Contents(Okapi square)/Mine<</EF<</F 8 0 R>>>>>>"),
    ];
    // Some letters of a font are called like the keys that go: they stay.
    let names = "/ExtGState<</AF 3 0 R/EF 3 0 R/AA 3 0 R/JS 3 0 R>>";
    let root = "/Names 10 0 R/OpenAction 11 0 R/AF[9 0 R]/Collection<</View/D/D(Zebra list)>>/AA<</WC 11 0 R>>/AcroForm<</Fields[15 0 R]/DA(/F 12 Tf)>>";
    // Only the first page is marked; the file hangs on the second one too.
    let bytes = drawn(&["BT /F 20 Tf 40 500 Td (Zebra stays) Tj ET", "BT /F 20 Tf 40 500 Td (Okapi) Tj ET"], names, "/Annots[13 0 R 14 0 R 15 0 R 16 0 R 18 0 R 19 0 R]/AA<</O 11 0 R>>", root, &more);
    let d = open("cut-attached.pdf", &bytes);
    assert!(!pictures(&cut(&d, &[[38.0, 80.0, 98.0, 106.0]])));
    let out = proof(&d, "cut-attached-saved.pdf", &["Zebra", "zebra", "JavaScript", "EmbeddedFile", "FileAttachment"], &["Okapi place", "Okapi typed", "Okapi square", "okapi.example", "stays"]);
    for key in ["/AF ", "/EF ", "/AA ", "/JS "] {
        assert!(holds(&out, key), "{key}");
    }
    // Undone, all of it is there again.
    drop(d);
    let d2 = open("cut-attached-2.pdf", &bytes);
    cut(&d2, &[[38.0, 80.0, 98.0, 106.0]]);
    step(&d2, true);
    assert!(std::fs::read(save(&d2, "cut-attached-2-saved.pdf")).unwrap().windows(12).any(|w| w == b"EmbeddedFile"));
}

/// The bookshelf keeps a small picture of the first page. After blacking something out there it is of the new one,
/// and the place in the book stays.
#[cfg(windows)]
#[test]
fn the_shelf_forgets_the_picture_from_before() {
    use crate::books::library::Library;
    let path = testing::folder().join("cut-shelf.pdf");
    std::fs::write(&path, drawn(&["BT /F 60 Tf 40 500 Td (Zebra) Tj ET"], "", "", "", &[])).unwrap();
    let d = Desk::open(&path);
    let lib = Library::new(testing::folder().join("cut-shelf"));
    let first = lib.add_all(std::slice::from_ref(&path), true, 1).remove(0).unwrap();
    let before = lib.cover(&first.id).unwrap();
    lib.change(|s| s.books[0].progress = 0.5).unwrap();
    assert!(!pictures(&cut(&d, &[[30.0, 40.0, 240.0, 120.0]])));
    d.ask(Req::Save { id: d.id, path: path.clone(), over: false });
    assert!(d.until(|r| matches!(r, Resp::JobDone)).iter().any(|r| matches!(r, Resp::Final { .. })));
    // Another file is none of its business.
    assert!(!lib.forget_cover(&testing::folder().join("cut-other.pdf")) && lib.cover(&first.id).is_some());
    assert!(lib.forget_cover(&path) && lib.cover(&first.id).is_none());
    lib.renew(&path, 2);
    let now = lib.shelf().books;
    assert_eq!((now.len(), now[0].progress, now[0].cover), (1, 0.5, true));
    assert_ne!(now[0].id, first.id);
    assert_eq!(lib.cover(&now[0].id), lib.cover(&first.id));
    assert_ne!(lib.cover(&now[0].id).unwrap(), before);
    // One that can't be opened any more has none.
    std::fs::write(&path, "nothing").unwrap();
    assert!(lib.forget_cover(&path));
    lib.renew(&path, 3);
    assert!(!lib.shelf().books[0].cover);
}

/// Films, sounds and models are a world of their own: they go from every page, with what plays them.
#[test]
fn films_and_models_are_left_out() {
    let more = [
        // 8: a model. 9: a film. 10: how it is played. 11 to 14: the notes that show them.
        squeezed("/Type/3D/Subtype/U3D", b"Zebra model"),
        squeezed("/Type/EmbeddedFile/Subtype/video#2Fmp4", b"Zebra film"),
        thing("<</S/MR/N(Zebra rendition)/C<</S/MCD/N(Zebra clip)/CT(video/mp4)/D 9 0 R>>>>"),
        thing("<</Type/Annot/Subtype/3D/Rect[300 300 380 380]/3DD 8 0 R/3DV<</Type/3DView/XN(Zebra view)>>/Contents(Zebra seen)>>"),
        thing("<</Type/Annot/Subtype/RichMedia/Rect[300 200 380 280]/RichMediaContent<</Assets<</Names[(Zebra.mp4)<</Type/Filespec/F(Zebra.mp4)/EF<</F 9 0 R>>>>]>>/Configurations[<</Name(Zebra set)>>]>>>>"),
        thing("<</Type/Annot/Subtype/Screen/Rect[300 100 380 180]/T(Zebra screen)/A 15 0 R>>"),
        thing("<</Type/Annot/Subtype/Movie/Rect[300 20 380 80]/T(Zebra movie)/Movie<</F(Zebra.avi)/Poster 8 0 R>>>>"),
        // 15: what plays the film. 16: a link that does it from elsewhere, and one that only looks at the model.
        thing("<</S/Rendition/OP 0/R 10 0 R/AN 13 0 R>>"),
        thing("<</Type/Annot/Subtype/Link/Rect[40 240 200 270]/Contents(Okapi link)/A 15 0 R>>"),
        thing("<</Type/Annot/Subtype/Link/Rect[40 200 200 230]/Contents(Okapi other)/A<</S/GoTo3DView/TA 11 0 R/V(Zebra view)>>>>"),
        // 18: a part of the text that somebody called a movie.
        thing("<</Type/StructTreeRoot/K 19 0 R>>"),
        thing("<</S/Movie/P 18 0 R/T(Okapi part)>>"),
    ];
    let root = "/Names<</Renditions<</Names[(Zebra)10 0 R]>>>>/StructTreeRoot 18 0 R";
    let bytes = drawn(&["BT /F 20 Tf 40 500 Td (Zebra stays) Tj ET", "BT /F 20 Tf 40 500 Td (Okapi) Tj ET"], "", "", root, &more);
    // On the page that isn't marked.
    let bytes = String::from_utf8_lossy(&bytes).contains("/Contents 7 0 R>>").then_some(bytes).unwrap();
    let list = b"/Contents 7 0 R";
    let at = bytes.windows(list.len()).position(|w| w == list).unwrap() + list.len();
    let mut bytes = bytes;
    bytes.splice(at..at, "/Annots[11 0 R 12 0 R 13 0 R 14 0 R 16 0 R 17 0 R]".bytes());
    let d = open("cut-media.pdf", &moved(bytes));
    assert!(!pictures(&cut(&d, &[[38.0, 80.0, 98.0, 106.0]])));
    proof(&d, "cut-media-saved.pdf", &["Zebra", "U3D", "RichMedia", "Rendition", "GoTo3DView", "/Screen"], &["Okapi link", "Okapi other", "Okapi part", "stays"]);
}

/// As browsers and office programs write them: links, jumps, pictures and fields that name a cut word although nobody
/// sees it, on pages without a mark.
#[test]
fn what_nobody_sees_is_looked_through_too() {
    let more = [
        // 8: names of places in the text, in two parts. 9 and 10: the parts.
        thing("<</Kids[9 0 R 10 0 R]>>"),
        thing("<</Limits[(okapi-place)(okapi-place)]/Names[(okapi-place)[4 0 R/Fit]]>>"),
        thing("<</Limits[(sec-anna-zebra)(sec-anna-zebra)]/Names[(sec-anna-zebra)<</D[6 0 R/XYZ 11 22 0]>>]>>"),
        // 11 to 16: links and a field on the second page.
        thing("<</Type/Annot/Subtype/Link/Rect[40 440 200 470]/Dest(sec-anna-zebra)/Contents(To Anna Zebra)>>"),
        thing("<</Type/Annot/Subtype/Link/Rect[40 400 200 430]/A<</S/GoTo/D/old-Anna-Zebra>>>>"),
        thing("<</Type/Annot/Subtype/Link/Rect[40 360 200 390]/A<</S/URI/URI(https://example.com/%41nna_Zebra?x)>>>>"),
        thing("<</Type/Annot/Subtype/Link/Rect[40 320 200 350]/A<</S/URI/URI(https://example.com/okapi)>>>>"),
        thing("<</Type/Annot/Subtype/Widget/FT/Tx/T(Anna Zebra)/TU(Anna Zebra signs)/Rect[40 280 200 300]/F 4>>"),
        thing("<</Type/Annot/Subtype/Link/Rect[40 240 200 270]/Dest(okapi-place)>>"),
        // 17 to 19: a picture's description, on a page of its own.
        thing("<</Type/StructTreeRoot/K[18 0 R 19 0 R]>>"),
        thing("<</S/Figure/P 17 0 R/Pg 6 0 R/K 7/Alt(Picture of Anna Zebra)>>"),
        thing("<</S/Figure/P 17 0 R/Pg 6 0 R/K 8/Alt(Picture of an okapi)>>"),
    ];
    let root = "/Names<</Dests 8 0 R>>/Dests<</old-Anna-Zebra[6 0 R/XYZ 33 44 0]>>/StructTreeRoot 17 0 R/AcroForm<</Fields[15 0 R]>>";
    let bytes = drawn(&["BT /F 20 Tf 40 500 Td (Anna Zebra stays) Tj ET", "BT /F 20 Tf 40 500 Td (Okapi) Tj ET"], "", "", root, &more);
    let list = b"/Contents 7 0 R";
    let at = bytes.windows(list.len()).position(|w| w == list).unwrap() + list.len();
    let mut bytes = bytes;
    bytes.splice(at..at, "/Annots[11 0 R 12 0 R 13 0 R 14 0 R 15 0 R 16 0 R]".bytes());
    let d = open("cut-unseen.pdf", &moved(bytes));
    let id = d.id;
    let areas = pages::call(move |w| crate::render::line_rects(&w.text(id, 0).unwrap().boxes[..10])).unwrap();
    assert!(!pictures(&cut(&d, &areas)));
    // The jumps still lead where they did.
    proof(&d, "cut-unseen-saved.pdf", &["Zebra", "zebra", "nna_"], &["XYZ 11 22", "XYZ 33 44", "okapi-place", "example.com/okapi", "Picture of an okapi", "stays"]);
}

/// Who made a file stands in its details, in the same in XML, and in those of its pictures.
#[test]
fn who_made_it_is_left_out_unless_it_is_to_stay() {
    const XML: &[u8] = b"<x:xmpmeta><rdf:RDF><rdf:Description xmp:CreatorTool='Quagga Writer'><dc:title><rdf:Alt><rdf:li xml:lang='x-default'>Okapi &amp; more</rdf:li></rdf:Alt></dc:title>\
        <dc:creator><rdf:Seq><rdf:li>Quagga User</rdf:li></rdf:Seq></dc:creator><pdf:Producer>Quagga Printer</pdf:Producer><xmpMM:History><rdf:li stEvt:softwareAgent='Quagga Tool'/></xmpMM:History></rdf:Description></rdf:RDF></x:xmpmeta>";
    let more = [
        stream("/Type/Metadata/Subtype/XML", XML),
        thing("<</Author(Quagga User)/Creator(Quagga Writer)/Producer(Quagga Printer)/Company(Quagga Works)/Subject(Gnu subject)/CreationDate(D:20260102)>>"),
        stream("/Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8/ColorSpace/DeviceGray/Metadata 9 0 R", b"x"),
        stream("/Type/Metadata/Subtype/XML", b"<x>Quagga camera</x>"),
    ];
    for keep_maker in [false, true] {
        // 6: about the file. 7: its details. 8 and 9: a picture and what is said about it.
        let bytes = drawn(&["BT /F 20 Tf 40 500 Td (Zebra stays) Tj ET /I Do"], "/XObject<</I 8 0 R>>", "", "/Metadata 6 0 R", &more);
        let bytes = moved(bytes);
        let at = bytes.windows(8).rposition(|w| w == b"/Root 1 ").unwrap();
        let mut bytes = bytes;
        bytes.splice(at..at, "/Info 7 0 R".bytes());
        let d = open("cut-maker.pdf", &bytes);
        assert!(!pictures(&d.edit(Edit::Redact { marks: vec![(0, [38.0, 80.0, 98.0, 106.0])], keep_maker })));
        let gone = ["Quagga User", "Quagga Writer", "Quagga Printer", "Quagga Works", "Quagga Tool", "Quagga camera"];
        let stays = ["Gnu subject", "20260102", "Okapi", "stays"];
        if keep_maker { proof(&d, "cut-maker-kept.pdf", &["Zebra"], &[&gone[..5], &stays].concat()) } else { proof(&d, "cut-maker-saved.pdf", &[&gone[..], &["Zebra"]].concat(), &stays) };
        drop(d);
    }
    assert_eq!(xml_title(std::str::from_utf8(XML).unwrap()).as_deref(), Some("Okapi & more"));
    assert_eq!(xml_title("<dc:title><rdf:Alt><rdf:li/></rdf:Alt></dc:title>"), None);
}

/// Notes say who wrote them, and answers to them say it again. The text people wrote stays, and so do the names of fields.
#[test]
fn who_wrote_a_note_is_left_out_with_who_made_the_file() {
    let more = [
        thing("<</Type/Annot/Subtype/Text/Rect[40 300 60 320]/T(Quagga User)/Contents(Okapi: ask Quagga User, not Quagga Users)/RC(<p>Okapi: ask Quagga User</p>)/Popup 7 0 R>>"),
        thing("<</Type/Annot/Subtype/Popup/Rect[100 300 200 400]/T(Quagga User)/Parent 6 0 R>>"),
        thing("<</Type/Annot/Subtype/Text/Rect[40 300 60 320]/IRT 6 0 R/T 11 0 R/State(Accepted)/StateModel(Review)/Contents(Accepted set by Quagga Boss)>>"),
        thing("<</Type/Annot/Subtype/Highlight/Rect[40 200 90 220]/QuadPoints[40 220 90 220 40 200 90 200]/T<FEFF041604380440043004440430>/Contents<FEFF041604380440043004440430002C0020006F006B>/AAPL:AKExtras<</X(Quagga Apple)>>>>"),
        thing("<</Type/Annot/Subtype/Widget/FT/Tx/T(Gnu field)/Rect[40 100 200 120]/F 4>>"),
        thing("(Quagga Boss)"),
    ];
    for keep_maker in [false, true] {
        let page = "/Annots[6 0 R 7 0 R 8 0 R 9 0 R 10 0 R<</Type/Annot/Subtype/Text/Rect[300 300 320 320]/T(Quagga Inline)/Contents(Gnu inline)>>]";
        let d = open("cut-writers.pdf", &drawn(&["BT /F 20 Tf 40 500 Td (Zebra stays) Tj ET"], "", page, "/AcroForm<</Fields[10 0 R]>>", &more));
        assert!(!pictures(&d.edit(Edit::Redact { marks: vec![(0, [38.0, 80.0, 98.0, 106.0])], keep_maker })));
        let gone = ["Quagga User,", "Quagga Boss", "Quagga Inline", "Quagga Apple", "Жирафа"];
        let stays = ["Okapi: ask", "Quagga Users", "Gnu field", "Gnu inline", "Accepted", ", ok", "stays"];
        if keep_maker { proof(&d, "cut-writers-kept.pdf", &["Zebra"], &[&gone[..], &stays].concat()) } else { proof(&d, "cut-writers-saved.pdf", &[&gone[..], &["Zebra"]].concat(), &stays) };
        drop(d);
    }
    assert_eq!([without("An answer, An", "An"), without("山田さん", "山田"), without("Ann An", "An")], [" answer, ", "さん", "Ann "]);
}

/// Cairo writes a word its font can't show as boxes, and the word itself after them, around nothing.
#[test]
fn words_around_nothing_go_with_the_drawing() {
    let draw = "BT /F 20 Tf 40 500 Td (79D8) Tj /Span <</ActualText(Zebra told)>> BDC EMC ET \
        /Span <</ActualText(Okapi told)>> BDC BT /F 20 Tf 40 300 Td (Okapi) Tj ET EMC";
    let d = open("cut-nothing.pdf", &drawn(&[draw], "", "", "", &[]));
    assert!(!pictures(&cut(&d, &[[30.0, 80.0, 120.0, 106.0]])));
    proof(&d, "cut-nothing-saved.pdf", &["Zebra", "79D8"], &["Okapi told"]);
}

#[test]
fn a_cut_word_is_known_again_however_it_is_written() {
    let said = Said::new(&["Anna Schmidt".into(), "田中".into(), "Зебра".into(), "of".into()]);
    let wide = |s: &str| [vec![0xFE, 0xFF], s.encode_utf16().flat_map(u16::to_be_bytes).collect()].concat();
    for s in [&b"about ANNA  schmidt"[..], b"https://example.com/anna-schmidt#1", b"sec-Anna%20Schmidt", "/田中".as_bytes(), b"%E7%94%B0%E4%B8%AD", &wide("田中の報告"), &wide("Моя зебра")] {
        assert!(said.same(s) && said.tells(s), "{}", String::from_utf8_lossy(s));
    }
    // A part of what was cut only counts for a text, not for an address.
    assert!(said.same(b"Schmidt") && !said.tells(b"https://example.com/schmidt"));
    for s in [&b"https://example.com/of"[..], b"100%", b"%", b"", &wide("田"), b"Hanna Smith"] {
        assert!(!said.same(s) && !said.tells(s), "{}", String::from_utf8_lossy(s));
    }
}

#[test]
fn wide_and_upright_fonts_are_counted_right() {
    // Two bytes a letter, letters of their own width, and one that says its codes itself.
    let own = b"begincmap 1 begincodespacerange <00> <7F> endcodespacerange 1 begincodespacerange <8000> <FFFF> endcodespacerange 1 begincidrange <20> <7E> 1 endcidrange endcmap";
    let head = |codes: &str| format!("<</Type/Font/Subtype/Type0/BaseFont/Some/Encoding {codes}/DescendantFonts[7 0 R]>>");
    let more = [
        thing(&head("/Identity-H")),
        thing("<</Type/Font/Subtype/CIDFontType2/BaseFont/Some/CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)/Supplement 0>>/DW 500/W[1[1000 250] 5 6 2000]>>"),
        thing(&head("9 0 R")),
        stream("/Type/CMap/CMapName/Own", own),
    ];
    let f = File::read(drawn(&["n"], "", "", "", &more)).unwrap();
    let mut w = Work { f, widths: &|_| None, doomed: HashSet::new(), gone: HashSet::new(), hit: HashMap::new(), fonts: HashMap::new(), marks: Vec::new(), numbers: HashSet::new(), kept: HashSet::new(), emptied: HashSet::new(), told: Vec::new() };
    let on = |f: &Font, s: &[u8]| f.letters(s).unwrap().iter().map(|l| (l.bytes, l.on)).collect::<Vec<_>>();
    let f = w.font_of(&Obj::Ref(6)).unwrap();
    assert_eq!(on(&f, &[0, 1, 0, 2, 0, 3, 0, 5, 0, 6]), [(2, 1.0), (2, 0.25), (2, 0.5), (2, 2.0), (2, 2.0)]);
    assert!(f.letters(&[0]).is_err());
    let f = w.font_of(&Obj::Ref(8)).unwrap();
    // A space is letter 1 and "!" letter 2 here.
    assert_eq!(on(&f, b" !\"\x80\x01"), [(1, 1.0), (1, 0.25), (1, 0.5), (2, 0.5)]);
    assert!(f.letters(&[0x7F, 0x80]).is_err());
}

#[test]
fn damaged_and_strange_files_change_nothing() {
    // A page tree in a circle can't come from PDFium, and older parts of a file can't either.
    assert_eq!(redact(b"no file".to_vec(), &BTreeMap::new(), &BTreeMap::new(), &[], &|_| None, false), Err(Fail::Refused("not read")));
    let good = drawn(&["n"], "", "", "", &[]);
    for cut in (0..good.len()).step_by(7) {
        // None of these may panic.
        let _ = redact(good[..cut].to_vec(), &BTreeMap::from([(0, vec![[0.0, 0.0, 10.0, 10.0]])]), &BTreeMap::new(), &[], &|_| None, false);
        let mut bad = good.clone();
        bad[cut] = bad[cut].wrapping_add(13);
        let _ = redact(bad, &BTreeMap::from([(0, vec![[0.0, 0.0, 10.0, 10.0]])]), &BTreeMap::new(), &[], &|_| None, false);
    }
}
