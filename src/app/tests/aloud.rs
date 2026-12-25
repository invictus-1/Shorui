//! Reading aloud, with a stand-in for the speaker: nothing is ever heard.

use super::*;
use crate::aloud::{Voice, nobody::Nobody};

/// A page whose lines are 20 apart, in letters 6 wide and 10 high.
fn page(text: &str) -> Arc<PageText> {
    let (mut chars, mut boxes) = (Vec::new(), Vec::new());
    for (y, line) in text.split('\n').enumerate() {
        for (x, c) in line.chars().enumerate() {
            let (x, y) = (20.0 + x as f32 * 6.0, 20.0 + y as f32 * 20.0);
            chars.push(c);
            boxes.push([x, y, x + 5.0, y + 10.0]);
        }
        chars.push('\n');
        boxes.push([0.0; 4]);
    }
    Arc::new(PageText::made(chars, boxes))
}

fn bench(files: &[&str]) -> (Bench, Nobody) {
    let mut b = Bench::new(files);
    let who = Nobody::default();
    who.0.lock().unwrap().voices = [("Microsoft Hedda", "de-DE", false), ("Microsoft Zira", "en-US", true), ("Microsoft George", "en-GB", false)]
        .map(|(name, lang, usual)| Voice { name: name.into(), lang: lang.into(), usual })
        .into();
    b.app.aloud = Aloud::with(who.clone());
    // What another test chose.
    (b.app.settings.speed, b.app.settings.voices) = (1.0, Default::default());
    (b, who)
}

const FIRST: &str = "The lamp was green and it was on the table. It was not the\nonly one.";
const LAST: &str = "It is the end of the story.";

fn texts(b: &mut Bench, all: &[(u32, &str)]) {
    for (n, text) in all {
        b.say(Resp::Text { id: 1, epoch: 0, page: *n, text: page(text) });
    }
    b.step(Vec::new());
}

fn said(who: &Nobody) -> Vec<String> {
    who.0.lock().unwrap().said.iter().map(|s| s.1.clone()).collect()
}

/// The sentence is over, and Shorui hears of it.
fn over(b: &mut Bench, who: &Nobody) {
    {
        let mut s = who.0.lock().unwrap();
        let n = s.said.last().unwrap().0;
        s.over.push((n, true));
    }
    b.step(Vec::new());
}

#[test]
fn a_pdf_is_read_from_page_to_page() {
    let (mut b, who) = bench(&["a.pdf"]);
    b.act(Action::Aloud(Ask::Start));
    // The text isn't there yet, and is asked for.
    assert!(said(&who).is_empty() && b.app.docs[0].text_pending.contains(&0));
    // The second page is empty.
    texts(&mut b, &[(0, FIRST), (1, " "), (2, LAST)]);
    assert_eq!(said(&who), ["The lamp was green and it was on the table."]);
    let (n, lines) = b.app.aloud.mark(1).unwrap();
    assert_eq!((n, lines.len(), lines[0][1]), (0, 1, 20.0));
    over(&mut b, &who);
    let lines = b.app.aloud.mark(1).unwrap().1;
    assert_eq!((said(&who).len(), lines.len(), lines[1][1]), (2, 2, 40.0));
    // On to the third page, and the view goes along.
    over(&mut b, &who);
    b.step(Vec::new());
    assert_eq!(said(&who)[2], LAST);
    assert_eq!((b.app.aloud.mark(1).unwrap().0, b.app.docs[0].current), (2, 2));
    // Back to the sentence before, which is on the first page.
    b.act(Action::Aloud(Ask::Step(-1)));
    assert_eq!((said(&who)[3].as_str(), b.app.docs[0].current), ("It was not the only one.", 0));
    b.act(Action::Aloud(Ask::Step(1)));
    over(&mut b, &who);
    // The end: the bar is gone.
    assert!(b.app.aloud.mark(1).is_none() && !b.has("Stop reading aloud"));
    assert_eq!(said(&who).len(), 5);
}

#[test]
fn it_goes_on_while_minimized_and_leaves_who_scrolls_alone() {
    let (mut b, who) = bench(&["a.pdf"]);
    texts(&mut b, &[(0, FIRST), (1, FIRST), (2, LAST)]);
    b.act(Action::Aloud(Ask::Start));
    // Someone looks at the last page meanwhile.
    b.act(Action::GoTo(2));
    b.step(Vec::new());
    let there = b.app.docs[0].scroll;
    over(&mut b, &who);
    assert_eq!((said(&who).len(), b.app.docs[0].scroll), (2, there));
    b.act(Action::Aloud(Ask::Show));
    assert_eq!(b.app.docs[0].current, 0);
    b.minimized = true;
    over(&mut b, &who);
    over(&mut b, &who);
    assert_eq!((said(&who).len(), b.app.aloud.mark(1).unwrap().0), (4, 1));
}

#[test]
fn it_begins_at_the_selection() {
    let (mut b, who) = bench(&["a.pdf"]);
    texts(&mut b, &[(0, FIRST), (1, FIRST), (2, LAST)]);
    let word = FIRST.find("only").unwrap() as u32;
    b.app.docs[0].sel = Some(((0, word), (0, word + 3)));
    b.act(Action::Aloud(Ask::Start));
    assert_eq!(said(&who), ["It was not the only one."]);
    // Again: a pause, and on.
    b.act(Action::Aloud(Ask::Start));
    b.act(Action::Aloud(Ask::Start));
    let s = who.0.lock().unwrap();
    assert!(s.told.ends_with(&["pause", "resume"]) && s.said.len() == 1, "{:?}", s.told);
}

#[test]
fn it_stops_with_its_document() {
    let (mut b, who) = bench(&["a.pdf", "b.pdf"]);
    b.act(Action::Activate(0));
    texts(&mut b, &[(0, FIRST), (1, FIRST), (2, LAST)]);
    let stopped = |who: &Nobody| who.0.lock().unwrap().told.last() == Some(&"stop");
    b.act(Action::Aloud(Ask::Start));
    who.0.lock().unwrap().told.clear();
    // Another tab may close, and a mark be made.
    b.act(Action::Close(1));
    b.edited(1);
    b.step(Vec::new());
    assert!(!stopped(&who) && b.app.aloud.mark(1).is_some());
    // Pages were moved.
    b.say(Resp::Edited { id: 1, epoch: 2, sizes: vec![[400.0, 600.0]; 2], outline: Vec::new(), pages: None, moved: true, note: "", can_undo: true, can_redo: false });
    b.step(Vec::new());
    assert!(stopped(&who) && b.app.aloud.mark(1).is_none());
    b.say(Resp::Text { id: 1, epoch: 2, page: 0, text: page(FIRST) });
    b.step(Vec::new());
    who.0.lock().unwrap().told.clear();
    b.act(Action::Aloud(Ask::Start));
    assert!(b.app.aloud.mark(1).is_some());
    b.app.close(0);
    assert!(stopped(&who) && b.app.aloud.mark(1).is_none());
}

#[test]
fn the_bar_has_what_is_needed() {
    let (mut b, who) = bench(&["a.pdf"]);
    texts(&mut b, &[(0, FIRST), (1, FIRST), (2, LAST)]);
    assert!(!b.has("Hello") && b.app.aloud.mark(1).is_none());
    let keys = Modifiers { ctrl: true, command: true, shift: true, ..Default::default() };
    b.step(vec![Event::Key { key: Key::U, physical_key: None, pressed: true, repeat: false, modifiers: keys }]);
    b.step(Vec::new());
    assert_eq!(said(&who).len(), 1);
    assert!(b.has("Voice: Zira") && b.has("Speed 1×"));
    b.click("Speed 1×");
    b.click("1.5×");
    b.click("Voice: Zira");
    // Only those that speak English.
    assert!(!b.has("Hedda (de-DE)"));
    b.click("George (en-GB)");
    let last = who.0.lock().unwrap().said.last().cloned().unwrap();
    assert_eq!((last.2.as_str(), last.3), ("Microsoft George", 1.5));
    // Both are kept.
    let kept = Settings::load();
    assert_eq!((kept.speed, kept.voices.get("en").map(String::as_str)), (1.5, Some("Microsoft George")));
}

#[test]
fn it_says_why_it_cannot_read() {
    let (mut b, who) = bench(&["a.pdf"]);
    texts(&mut b, &[(0, "吾輩は猫である。名前はまだ無い。"), (1, " "), (2, " ")]);
    b.act(Action::Aloud(Ask::Start));
    assert!(said(&who).is_empty());
    assert!(b.has("Windows' settings"));
    let note = b.app.aloud.note().unwrap().to_string();
    assert!(note.contains("日本語"), "{note}");
    b.act(Action::Aloud(Ask::Stop));
    // From the empty second page on there is nothing.
    b.act(Action::GoTo(1));
    b.act(Action::Aloud(Ask::Start));
    assert_eq!(b.app.aloud.note(), Some("There is no text to read aloud."));
}

#[test]
fn it_says_that_nothing_is_heard() {
    let (mut b, who) = bench(&["a.pdf"]);
    texts(&mut b, &[(0, FIRST)]);
    b.act(Action::Aloud(Ask::Start));
    who.0.lock().unwrap().over = vec![(1, false), (2, false), (3, false), (4, false)];
    b.step(Vec::new());
    assert!(b.app.aloud.note().unwrap().starts_with("Windows couldn't read this aloud."));
}

#[test]
fn a_book_is_read_for_its_page() {
    let (mut b, who) = bench(&["a.pdf"]);
    let ctx = b.ctx.clone();
    b.app.books_open = true;
    // The letter in front counts twice in JavaScript.
    let ask = serde_json::json!({"text": "😀 The lamp was green. It was on the table.A heading", "breaks": [0, 43], "at": 0, "first": true, "lang": "en-GB"});
    b.app.aloud_chapter(&ctx, &ask);
    let now = b.app.aloud_now();
    assert_eq!((&now["state"], &now["from"], &now["to"], &now["voice"]), (&"playing".into(), &0.into(), &22.into(), &"Microsoft Zira".into()));
    assert_eq!(now["voices"].as_array().unwrap().len(), 2);
    b.act(Action::Aloud(Ask::Step(1)));
    b.act(Action::Aloud(Ask::Step(1)));
    let now = b.app.aloud_now();
    assert_eq!((said(&who)[2].as_str(), &now["from"], &now["to"]), ("A heading", &43.into(), &52.into()));
    // The next chapter, from its last sentence, and with reading paused.
    b.app.aloud_chapter(&ctx, &serde_json::json!({"text": "One. Two. Three.", "breaks": [0], "last": true, "quiet": true}));
    let now = b.app.aloud_now();
    assert_eq!((&now["state"], &now["from"]), (&"paused".into(), &10.into()));
    // A page of a PDF on the shelf.
    let p = page(FIRST);
    let text: String = p.chars.iter().collect();
    b.app.aloud_chapter(&ctx, &serde_json::json!({"text": text, "boxes": p.boxes, "at": 50, "first": true, "run": 7}));
    assert_eq!(b.app.aloud_now()["from"], 44);
    // The page knows which reading the news is about.
    assert_eq!(b.app.aloud_news(serde_json::json!({"more": 1})), serde_json::json!({"type": "aloud", "more": 1, "run": 7}));
}
