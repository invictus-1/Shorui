//! The card of the dictionary, with a small made-up one.

use super::*;
use crate::{app::lookup, dictionary::made};

const TEXT: &str = "食べた。read 高くない";

fn bench(files: &[&str], name: &str) -> Bench {
    let mut b = Bench::new(files);
    let pack = made::pack(made::WORDS);
    b.app.lookup.shelf = made::shelf(name, &pack, &pack);
    b
}

fn page(text: &str) -> Arc<PageText> {
    let chars: Vec<char> = text.chars().collect();
    let boxes = (0..chars.len()).map(|x| [20.0 + x as f32 * 12.0, 20.0, 31.0 + x as f32 * 12.0, 32.0]).collect();
    Arc::new(PageText::made(chars, boxes))
}

/// Selects these letters of the first page and looks them up as the menu does.
fn look(b: &mut Bench, from: u32, to: u32) {
    b.app.docs[0].sel = Some(((0, from), (0, to)));
    let word = lookup::word(&b.app.docs[0]).unwrap();
    b.act(Action::Lookup(lookup::Ask::Word(word)));
    answered(b);
}

fn answered(b: &mut Bench) {
    for _ in 0..500 {
        b.step(Vec::new());
        if !b.app.lookup.waiting() {
            b.step(Vec::new());
            b.step(Vec::new());
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no answer");
}

/// The texts on the screen, each with the place it is seen in.
fn texts(b: &mut Bench, size: Vec2) -> Vec<(String, Rect)> {
    fn all(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|s| all(s, clip, out)),
            egui::Shape::Text(t) => out.push((t.galley.text().into(), t.visual_bounding_rect().intersect(clip))),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for _ in 0..4 {
        b.time += 0.1;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), time: Some(b.time), ..Default::default() };
        let Bench { app, frame, .. } = b;
        let mut o = b.ctx.run_ui(input, |ui| {
            eframe::App::logic(app, &ui.ctx().clone(), frame);
            eframe::App::ui(app, ui, frame);
        });
        out.clear();
        o.shapes.iter().for_each(|s| all(&s.shape, s.clip_rect, &mut out));
        o.textures_delta.clear();
    }
    out
}

fn shows(b: &mut Bench, what: &str) -> bool {
    texts(b, vec2(1200.0, 800.0)).iter().any(|t| t.0.contains(what))
}

#[test]
fn a_selected_word_is_looked_up() {
    let mut b = bench(&["a.pdf"], "card");
    b.say(Resp::Text { id: 1, epoch: 0, page: 0, text: page(TEXT) });
    b.step(Vec::new());
    // The menu has it for Japanese, and not for other text.
    let place = pos2(600.0, 400.0);
    b.app.docs[0].sel = Some(((0, 4), (0, 7)));
    b.right_click(place);
    assert!(b.has("Read aloud from here") && !b.has("Look up"));
    b.key(Key::Escape);
    b.app.docs[0].sel = Some(((0, 0), (0, 2)));
    b.right_click(place);
    b.click("Look up");
    answered(&mut b);
    for what in ["食べる、喰べる", "たべる", "る-verb", "to eat", "食べた is a form of it.", "EDRDG"] {
        assert!(shows(&mut b, what), "{what}");
    }
    // The keyboard is in it, and a screen reader hears the answer from there.
    assert!(b.ctx.memory(|m| m.focused().is_some()));
    b.ctx.enable_accesskit();
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))), time: Some(b.time + 0.1), ..Default::default() };
    let Bench { app, frame, ctx, .. } = &mut b;
    let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, frame));
    let nodes = out.platform_output.accesskit_update.take().unwrap();
    out.drop_without_applying_deltas();
    let named = |s: &str| nodes.nodes.iter().any(|n| n.1.label().is_some_and(|l| l.contains(s)) || n.1.value().is_some_and(|l| l.contains(s)));
    let focused = nodes.nodes.iter().find(|n| n.0 == nodes.focus).unwrap();
    assert!(named("Dictionary"));
    let said = focused.1.label().or(focused.1.value()).unwrap_or_default().to_string();
    assert!(said.contains("食べた") && said.contains("to eat"), "{said}");
    // Esc closes it, and nothing else.
    b.key(Key::Escape);
    assert!(!shows(&mut b, "to eat") && b.app.docs[0].sel.is_some());
}

#[test]
fn it_closes_with_a_click_beside_it_and_with_its_button() {
    let mut b = bench(&["a.pdf"], "closing");
    b.say(Resp::Text { id: 1, epoch: 0, page: 0, text: page(TEXT) });
    b.step(Vec::new());
    look(&mut b, 9, 12);
    assert!(shows(&mut b, "high; tall"));
    b.press(pos2(1190.0, 790.0));
    assert!(!shows(&mut b, "high; tall"));
    look(&mut b, 9, 12);
    b.click("Close");
    assert!(!shows(&mut b, "high; tall"));
}

/// What was cut out of a document is neither shown any more nor can it be looked up.
#[test]
fn a_cut_word_is_gone() {
    let mut b = bench(&["a.pdf"], "cut");
    b.say(Resp::Text { id: 1, epoch: 0, page: 0, text: page(TEXT) });
    b.step(Vec::new());
    look(&mut b, 0, 2);
    assert!(shows(&mut b, "to eat"));
    b.say(Resp::Edited { id: 1, epoch: 1, sizes: Vec::new(), outline: Vec::new(), pages: Some(vec![0]), moved: false, note: "", can_undo: false, can_redo: false });
    assert!(!shows(&mut b, "to eat") && b.app.docs[0].sel.is_none() && !b.app.lookup.waiting());
    // The text from before is nowhere, also with the old places selected.
    b.app.docs[0].sel = Some(((0, 0), (0, 2)));
    assert_eq!(lookup::word(&b.app.docs[0]), None);
    // An answer that was on its way when it was cut comes too late.
    b.say(Resp::Text { id: 1, epoch: 1, page: 0, text: page(TEXT) });
    b.step(Vec::new());
    b.app.docs[0].sel = Some(((0, 0), (0, 2)));
    let word = lookup::word(&b.app.docs[0]).unwrap();
    b.act(Action::Lookup(lookup::Ask::Word(word)));
    b.say(Resp::Edited { id: 1, epoch: 2, sizes: Vec::new(), outline: Vec::new(), pages: Some(vec![0]), moved: false, note: "", can_undo: false, can_redo: false });
    std::thread::sleep(Duration::from_millis(50));
    assert!(!shows(&mut b, "to eat"));
}

/// In the smallest window, also with text of 150 %, where fewer points are left, everything is inside.
#[test]
fn it_stays_inside_the_window() {
    for l in [words::Lang::En, words::Lang::De, words::Lang::Ja, words::Lang::Long] {
        words::set(l);
        for size in [vec2(560.0, 360.0), vec2(373.0, 240.0), vec2(1200.0, 800.0)] {
            for at in [pos2(5.0, 5.0), pos2(size.x - 5.0, size.y - 5.0)] {
                let mut b = bench(&["a.pdf"], "inside");
                b.say(Resp::Text { id: 1, epoch: 0, page: 0, text: page(TEXT) });
                b.step(vec![Event::PointerMoved(at)]);
                look(&mut b, 0, 2);
                let all = texts(&mut b, size);
                let source = all.iter().find(|t| t.0.contains("EDRDG")).unwrap_or_else(|| panic!("{l:?} {size} {at}: {all:?}")).1;
                let head = all.iter().find(|t| t.0 == "食べた").unwrap().1;
                let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
                assert!(screen.contains_rect(source) && screen.contains_rect(head) && head.is_positive() && source.is_positive(), "{l:?} {size} {at}: {head:?} {source:?}");
                assert!(all.iter().any(|t| t.0.contains("食べる") && t.1.is_positive()));
            }
        }
    }
}

/// Without a dictionary, or with a damaged one, it says where to get it.
#[test]
fn it_leads_to_the_settings() {
    let mut b = bench(&["a.pdf"], "none");
    let pack = made::pack(made::WORDS);
    let mut bad = pack.clone();
    bad[pack.len() - 9] ^= 8;
    b.say(Resp::Text { id: 1, epoch: 0, page: 0, text: page(TEXT) });
    b.step(Vec::new());
    for (n, file, why) in [("gone", &pack[..9], "isn't downloaded yet"), ("bad", &bad[..], "is damaged. Download it again in Settings")] {
        b.app.lookup.shelf = made::shelf(n, file, &pack);
        look(&mut b, 0, 2);
        assert!(shows(&mut b, why), "{why}");
        // The one on the card, not the one in the bar above.
        let place = texts(&mut b, vec2(1200.0, 800.0)).into_iter().find(|t| t.0 == "Settings").unwrap().1.center();
        b.press(place);
        assert!(b.app.settings_open);
        assert!(b.has("Japanese dictionary, 1 MB download"));
        b.app.settings_open = false;
        b.step(Vec::new());
    }
    b.app.lookup.shelf = made::shelf("there", &pack, &pack);
    b.act(Action::Lookup(lookup::Ask::Settings));
    assert!(shows(&mut b, "Remove the dictionary") && !b.has("Japanese dictionary, 1 MB download"));
}

/// They open at the dictionary, also where most of them has to be scrolled to.
#[test]
fn the_settings_open_at_the_dictionary() {
    let mut b = bench(&["a.pdf"], "point");
    let small = vec2(560.0, 360.0);
    texts(&mut b, small);
    b.app.apply(&b.ctx.clone(), vec![Action::Lookup(lookup::Ask::Settings)]);
    (0..6).for_each(|_| drop(texts(&mut b, small)));
    let all = texts(&mut b, small);
    let y = |what: &str| all.iter().find(|t| t.0 == what && t.1.is_positive()).map(|t| t.1.min.y);
    assert!(y("Japanese dictionary").unwrap() < y("Settings").unwrap() + 60.0 && y("Language").is_none(), "{all:?}");
}

/// A newer Shorui offers its newer dictionary, and says how old the one is that is there.
#[test]
fn a_newer_dictionary_is_offered() {
    let mut b = bench(&["a.pdf"], "offered");
    let (first, second) = (made::pack(&made::WORDS[..3]), made::pack(made::WORDS));
    let all: &'static [neural::Edition] = vec![made::edition("offer-two", "2027-02-02", &second), made::edition("offer-one", "2027-01-01", &first)].leak();
    let shelf = Arc::new(crate::dictionary::Shelf::new(crate::testing::folder().join("dictionary-offer"), all));
    made::lay(shelf.dir(), &all[1], &first);
    b.app.lookup.shelf = shelf.clone();
    b.act(Action::Lookup(lookup::Ask::Settings));
    assert!(shows(&mut b, "Word list of 2027-01-01") && shows(&mut b, "There is a newer word list, of 2027-02-02."));
    assert!(b.has("Update the dictionary, 1 MB download"));
    // Once it is there, nothing is offered any more.
    made::lay(shelf.dir(), &all[0], &second);
    assert!(shows(&mut b, "Word list of 2027-02-02") && !b.has("Update the dictionary, 1 MB download"));
}

/// Settings that are open while the window gets smaller stay inside, their title and the button at their end.
#[test]
fn the_settings_shrink_with_the_window() {
    let mut b = bench(&["a.pdf"], "shrink");
    b.app.settings_open = true;
    for (from, to) in [(800.0, 360.0), (500.0, 360.0), (1000.0, 600.0)] {
        texts(&mut b, vec2(1200.0, from));
        texts(&mut b, vec2(560.0, to));
        let all = texts(&mut b, vec2(560.0, to));
        let place = |what: &str| all.iter().find(|t| t.0 == what).unwrap_or_else(|| panic!("{what}: {all:?}")).1;
        assert!(place("Settings").min.y > 20.0 && place("Done").max.y < to - 20.0, "{from} {to}: {} {}", place("Settings"), place("Done"));
    }
}
