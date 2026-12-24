//! The bar for drawing and writing, with a mouse and keys.

use super::*;
use crate::render::marks::{Change, Item, Mark, Shape, What};

const ALL: [Tool; 10] = [
    Tool::Select, Tool::Pen, Tool::Highlighter, Tool::Eraser, Tool::Shape(Shape::Line), Tool::Shape(Shape::Arrow),
    Tool::Shape(Shape::Rectangle), Tool::Shape(Shape::Ellipse), Tool::Text, Tool::Note,
];

/// A window with a PDF and this tool, and where its first page is: its corner and its size to a point.
fn with(tool: Tool) -> (Bench, egui::Pos2, f32) {
    let mut b = Bench::new(&["a.pdf"]);
    // Not what another test chose.
    b.app.settings.drawing = Default::default();
    b.act(Action::Draw(Do::Tool(tool)));
    b.step(Vec::new());
    b.step(Vec::new());
    b.asks();
    let d = &b.app.docs[0];
    let (k, at) = (d.zoom * PT, vec2(d.page_x(0, d.zoom), d.top(0, d.zoom)) - d.scroll);
    // The viewer is what is left beside the sidebar and under the bars.
    let min = pos2(1200.0, 800.0) - d.view + at;
    (b, min, k)
}

fn change(b: &Bench) -> Change {
    let mut asks = b.asks();
    let count = asks.len();
    match (asks.pop(), asks.pop()) {
        (Some(Req::Edit { edit: Edit::Mark(c), .. }), None) => c,
        (Some(Req::Edit { edit: Edit::Mark(a), .. }), Some(Req::Edit { edit: Edit::Mark(b), .. })) => panic!("{count}: {b:?} and {a:?}"),
        _ => panic!("{count}, not one change to a mark"),
    }
}

/// The engine's answer: these marks are on the first page now.
fn marks(b: &mut Bench, epoch: u64, items: Vec<Item>) {
    b.say(Resp::Marks { id: 1, epoch, page: 0, items: Arc::new(items) });
    b.step(Vec::new());
}

fn item(index: i32, mark: Mark, rect: [f32; 4]) -> Item {
    Item::made(index, mark, rect)
}

fn close(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() < 1.0 && (a[1] - b[1]).abs() < 1.0
}

#[test]
fn shapes_are_drawn_with_the_mouse() {
    let (mut b, o, k) = with(Tool::Shape(Shape::Rectangle));
    let at = |x: f32, y: f32| o + vec2(x, y) * k;
    b.pull(at(50.0, 60.0), at(150.0, 90.0));
    let Change::Add { page: 0, mark: Mark::Shape { shape: Shape::Rectangle, from, to, color, width } } = change(&b) else { panic!() };
    assert!(close(from, [50.0, 60.0]) && close(to, [150.0, 90.0]), "{from:?} {to:?}");
    assert_eq!((color, width), ([225, 29, 72], 2.0));
    // It counts as a change at once.
    assert!(b.app.docs[0].unsaved());

    // Another colour and thickness, and with Shift the line is straight.
    b.act(Action::Draw(Do::Color(2)));
    b.act(Action::Draw(Do::Width(8.0)));
    b.key(Key::L);
    assert!(b.app.tool == Tool::Shape(Shape::Line));
    let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT };
    b.step(vec![Event::ModifiersChanged(Modifiers::SHIFT), Event::PointerMoved(at(50.0, 60.0))]);
    b.step(vec![button(at(50.0, 60.0), true)]);
    b.step(vec![Event::PointerMoved(at(100.0, 66.0))]);
    b.step(vec![Event::PointerMoved(at(150.0, 70.0))]);
    b.step(vec![button(at(150.0, 70.0), false)]);
    let Change::Add { mark: Mark::Shape { shape: Shape::Line, from, to, color, width }, .. } = change(&b) else { panic!() };
    assert!(close(to, [150.0, 60.0]) && from[1] == to[1], "{from:?} {to:?}");
    assert_eq!((color, width), ([37, 99, 235], 8.0));
    b.step(vec![Event::ModifiersChanged(Modifiers::NONE)]);

    // A twitch is no shape, and what is pulled off the page ends at its edge.
    b.pull(at(50.0, 60.0), at(51.0, 60.5));
    assert!(b.asks().is_empty());
    b.key(Key::O);
    b.pull(at(50.0, 60.0), at(-30.0, 90.0));
    let Change::Add { mark: Mark::Shape { shape: Shape::Ellipse, to, .. }, .. } = change(&b) else { panic!() };
    assert!(close(to, [0.0, 90.0]), "{to:?}");
}

#[test]
fn a_text_is_typed_on_the_page() {
    let (mut b, o, k) = with(Tool::Text);
    let at = |x: f32, y: f32| o + vec2(x, y) * k;
    b.press(at(80.0, 100.0));
    b.step(Vec::new());
    // Letters are text now, not keys: P would put the bar away, and N is night reading.
    b.step(vec![Event::Text("Pen 日本".into()), Event::Key { key: Key::N, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
    assert!(b.app.pen && !b.app.settings.night && b.asks().is_empty());
    assert!(b.app.docs[0].unsaved() && b.app.unsaved() == 1);
    // The colour is changed while typing, without ending it.
    b.act(Action::Draw(Do::Color(3)));
    b.act(Action::Draw(Do::Size(24.0)));
    b.step(Vec::new());
    assert!(b.app.docs[0].drawing.typing());
    b.press(at(200.0, 200.0));
    let Change::Add { page: 0, mark: Mark::Text { at: put, wide, text, size, color, quarters: 0 } } = change(&b) else { panic!() };
    assert_eq!((text.as_str(), size, color), ("Pen 日本", 24.0, [22, 163, 74]));
    assert!((put[0] - 80.0).abs() < 1.0 && put[1] < 100.0 && put[1] > 80.0 && (wide - 316.0).abs() < 2.0, "{put:?} {wide}");
    // That click only finished it. Nothing typed: nothing is changed.
    assert!(!b.app.docs[0].drawing.typing());
    b.press(at(80.0, 220.0));
    assert!(b.app.docs[0].drawing.typing());
    b.key(Key::Escape);
    assert!(!b.app.docs[0].drawing.typing() && b.app.pen && b.asks().is_empty());
}

#[test]
fn a_typed_text_is_never_lost() {
    let typed = || {
        let (mut b, o, k) = with(Tool::Text);
        b.press(o + vec2(80.0, 100.0) * k);
        b.step(Vec::new());
        b.step(vec![Event::Text("words".into())]);
        b
    };
    let ours = |r: &Req| matches!(r, Req::Edit { edit: Edit::Mark(Change::Add { mark: Mark::Text { text, .. }, .. }), .. } if text == "words");
    // Saving takes it along, and it goes first.
    let mut b = typed();
    b.act(Action::Save);
    assert!(matches!(&b.asks()[..], [a, Req::Save { .. }] if ours(a)));
    drop(b);
    // Closing the window or the tab asks.
    let mut b = typed();
    assert!(!b.cross());
    assert_eq!(b.app.confirm, Some(Confirm::Quit));
    assert!(matches!(&b.asks()[..], [a] if ours(a)));
    drop(b);
    let mut b = typed();
    b.act(Action::Close(0));
    assert_eq!(b.app.confirm, Some(Confirm::CloseTab(1)));
    drop(b);
    // Windows shutting down asks too, and the question isn't lost on the way.
    let mut b = typed();
    shutdown::pretend();
    b.step(Vec::new());
    assert_eq!(b.app.confirm, Some(Confirm::Quit));
    assert!(matches!(&b.asks()[..], [a] if ours(a)));
    b.click("Cancel");
    drop(b);
    // A page is put in before it: it belongs to the page it was typed on, as that was then.
    let mut b = typed();
    b.say(pages_now(4, true));
    b.step(Vec::new());
    assert!(matches!(&b.asks()[..], [a @ Req::Edit { seen: 0, .. }] if ours(a)));
}

#[test]
fn a_mark_is_selected_moved_and_changed() {
    let (mut b, o, k) = with(Tool::Select);
    let at = |x: f32, y: f32| o + vec2(x, y) * k;
    let square = Mark::Shape { shape: Shape::Rectangle, from: [50.0, 60.0], to: [150.0, 120.0], color: [225, 29, 72], width: 2.0 };
    let words = Mark::Text { at: [200.0, 60.0], wide: 100.0, text: "old".into(), size: 14.0, color: [26, 24, 32], quarters: 0 };
    let all = vec![item(3, square.clone(), [49.0, 59.0, 151.0, 121.0]), item(4, words.clone(), [200.0, 60.0, 230.0, 82.0])];
    marks(&mut b, 0, all.clone());

    // Its middle is empty, so a click there means the page. Its edge is it.
    b.press(at(100.0, 90.0));
    b.key(Key::Delete);
    assert!(b.asks().is_empty());
    b.pull(at(50.0, 90.0), at(80.0, 100.0));
    let Change::Set { page: 0, target, mark: Mark::Shape { from, to, .. } } = change(&b) else { panic!() };
    assert_eq!((target.index, target.what), (3, What::Drawn));
    assert!(close(from, [80.0, 70.0]) && close(to, [180.0, 130.0]), "{from:?} {to:?}");
    // Until the answer is here, it can't be pulled again: it isn't known where it is.
    b.pull(at(80.0, 100.0), at(90.0, 100.0));
    assert!(b.asks().is_empty());
    let there = |x: f32| Mark::Shape { shape: Shape::Rectangle, from: [x, 70.0], to: [180.0, 130.0], color: [225, 29, 72], width: 2.0 };
    b.edited(1);
    marks(&mut b, 1, vec![item(3, there(80.0), [79.0, 69.0, 181.0, 131.0]), all[1].clone()]);

    // It is still selected: now its corner makes it larger, a colour is for it, and Del takes it away.
    b.pull(at(180.0, 130.0), at(250.0, 200.0));
    let Change::Set { mark: Mark::Shape { from, to, .. }, .. } = change(&b) else { panic!() };
    assert!(close(from, [80.0, 70.0]) && close(to, [250.0, 200.0]), "{from:?} {to:?}");
    b.say(Resp::Edited { id: 1, epoch: 2, sizes: Vec::new(), outline: Vec::new(), pages: Some(vec![0]), moved: false, note: "", can_undo: true, can_redo: false });
    b.say(Resp::EditDone { id: 1 });
    b.step(Vec::new());
    marks(&mut b, 2, vec![item(3, there(80.0), [79.0, 69.0, 181.0, 131.0]), all[1].clone()]);
    b.act(Action::Draw(Do::Color(3)));
    assert!(matches!(change(&b), Change::Set { mark: Mark::Shape { color: [22, 163, 74], .. }, .. }));
    // Chosen pages stay: the key means the mark.
    b.app.settings.editing = true;
    b.app.docs[0].selected.insert(0);
    b.key(Key::Delete);
    assert!(matches!(change(&b), Change::Remove { target, .. } if target.index == 3));
    b.app.docs[0].selected.clear();
    b.say(Resp::Edited { id: 1, epoch: 3, sizes: Vec::new(), outline: Vec::new(), pages: Some(vec![0]), moved: false, note: "", can_undo: true, can_redo: false });
    (0..2).for_each(|_| b.say(Resp::EditDone { id: 1 }));
    b.step(Vec::new());

    // A double click on a text changes its words. Without any left, it goes.
    marks(&mut b, 3, vec![all[1].clone()]);
    let twice = |b: &mut Bench| {
        b.time += 1.0;
        let button = |pressed| Event::PointerButton { pos: at(210.0, 70.0), button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        b.step(vec![Event::PointerMoved(at(210.0, 70.0))]);
        for _ in 0..2 {
            b.step(vec![button(true)]);
            b.step(vec![button(false)]);
        }
        b.step(Vec::new());
        assert!(b.app.docs[0].drawing.typing());
    };
    twice(&mut b);
    b.step(vec![Event::Text("new ".into())]);
    b.key(Key::Escape);
    let Change::Set { target, mark: Mark::Text { text, at: put, .. }, .. } = change(&b) else { panic!() };
    assert!(target.index == 4 && text.contains("new") && text.contains("old") && put == [200.0, 60.0], "{text}");
    b.say(Resp::EditDone { id: 1 });
    b.step(Vec::new());
    twice(&mut b);
    let all_of_it = Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
    b.step(vec![all_of_it]);
    b.key(Key::Backspace);
    b.key(Key::Escape);
    assert!(matches!(change(&b), Change::Remove { target, .. } if target.index == 4));
}

#[test]
fn the_eraser_is_one_sweep() {
    let (mut b, o, k) = with(Tool::Eraser);
    let at = |x: f32, y: f32| o + vec2(x, y) * k;
    let line = |i: i32, y: f32| item(i, Mark::Pen { lines: vec![vec![[50.0, y], [150.0, y]]], color: [0; 3], width: 2.0 }, [49.0, y - 1.0, 151.0, y + 1.0]);
    marks(&mut b, 0, vec![line(0, 100.0), line(1, 140.0)]);
    b.pull(at(100.0, 90.0), at(100.0, 150.0));
    let Change::Erase { sweep, reach } = change(&b) else { panic!() };
    assert!(sweep.len() == 1 && sweep[0].0 == 0 && close(sweep[0].1[0], [100.0, 90.0]) && close(*sweep[0].1.last().unwrap(), [100.0, 150.0]) && reach > 0.5);
    // Where nothing is, nothing is asked for.
    b.say(Resp::EditDone { id: 1 });
    b.pull(at(200.0, 90.0), at(200.0, 150.0));
    assert!(b.asks().is_empty());
}

#[test]
fn keys_and_the_menu_reach_every_tool() {
    let mut b = Bench::new(&["a.pdf"]);
    // Closed, only P means the bar. The other letters do what they always did.
    for key in [Key::V, Key::E, Key::L, Key::A, Key::R, Key::O, Key::T, Key::H] {
        b.key(key);
        assert!(!b.app.pen, "{key:?}");
    }
    b.key(Key::P);
    assert!(b.app.pen && b.app.tool == Tool::Pen);
    for (key, tool) in [(Key::V, 0), (Key::H, 2), (Key::E, 3), (Key::L, 4), (Key::A, 5), (Key::R, 6), (Key::O, 7), (Key::T, 8), (Key::P, 1)] {
        b.key(key);
        assert!(b.app.pen && b.app.tool == ALL[tool], "{key:?}");
    }
    // N and C stay what they are, with the bar open.
    b.key(Key::N);
    assert!(b.app.settings.night);
    b.key(Key::N);
    b.key(Key::P);
    assert!(!b.app.pen);
    b.key(Key::P);
    b.key(Key::Escape);
    assert!(!b.app.pen);
    drop(b);

    // From the menu of a mark: it is selected, whatever was in hand before.
    let (mut b, ..) = with(Tool::Pen);
    b.act(Action::TogglePen);
    let square = Mark::Shape { shape: Shape::Rectangle, from: [50.0, 60.0], to: [150.0, 120.0], color: [1; 3], width: 2.0 };
    marks(&mut b, 0, vec![item(0, square, [49.0, 59.0, 151.0, 121.0])]);
    b.act(Action::Draw(Do::Change(0, vec2(50.0, 90.0))));
    b.step(Vec::new());
    assert!(b.app.pen && b.app.tool == Tool::Select);
    b.key(Key::Delete);
    assert!(matches!(change(&b), Change::Remove { .. }));
}

/// With the highlighter the mouse chooses text, which is marked when it is let go.
#[test]
fn the_highlighter_marks_what_it_goes_over() {
    let (mut b, o, k) = with(Tool::Highlighter);
    b.act(Action::Draw(Do::Highlight(2)));
    b.app.docs[0].texts.insert(0, Arc::new(PageText::line("some words", [50.0, 100.0], 10.0)));
    b.pull(o + vec2(52.0, 105.0) * k, o + vec2(138.0, 105.0) * k);
    b.step(Vec::new());
    let color = settings::HIGHLIGHTS[2].1;
    assert!(matches!(b.asks()[..], [Req::Edit { edit: Edit::Markup { kind: Markup::Highlight, from: (0, 0), to: (0, 8), color: c }, .. }] if c == color));
}

/// The bar has room in every language, also in a small window.
#[test]
fn the_bar_fits() {
    for l in words::Lang::ALL.into_iter().chain([words::Lang::Long]) {
        words::set(l);
        let mut b = Bench::new(&["a.pdf"]);
        b.app.sidebar = true;
        for tool in ALL {
            b.act(Action::Draw(Do::Tool(tool)));
            for size in [vec2(1200.0, 800.0), vec2(820.0, 620.0)] {
                let bad = cut_off(&mut b, size);
                assert!(bad.is_empty(), "{l:?} {tool:?} {size}: {bad:#?}");
            }
        }
    }
    words::set(words::Lang::En);
}

#[test]
fn the_choices_are_kept() {
    use crate::draw::Style;
    let s = Style { color: 3, width: 8.0, size: 24.0 };
    assert_eq!(Style::from_setting(&s.to_setting()), s);
    for bad in ["", "9|2|14", "1|3|14", "x|NaN|-1", "1"] {
        assert_eq!(Style::from_setting(bad), Style::default(), "{bad}");
    }
}
