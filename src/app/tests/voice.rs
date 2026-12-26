//! What a screen reader is told of the window, that it can press nothing a mouse couldn't, and what the keyboard reaches.

use super::*;
use egui::accesskit::{Action as Press, ActionRequest, Live, Node, NodeId, Role, Toggled, TreeId, TreeUpdate};
use crate::{app::lookup, dictionary::made, render::forms::{Field, FieldKind}};

struct Told(TreeUpdate);

/// Name, or the words of a text.
fn name(n: &Node) -> &str {
    n.label().or(n.value()).unwrap_or_default()
}

impl Told {
    fn find(&self, role: Role, what: &str) -> Option<&(NodeId, Node)> {
        self.0.nodes.iter().find(|(_, n)| n.role() == role && name(n) == what)
    }
    fn get(&self, role: Role, what: &str) -> &(NodeId, Node) {
        let all = || self.0.nodes.iter().map(|(_, n)| (n.role(), name(n))).filter(|n| !n.1.is_empty()).collect::<Vec<_>>();
        self.find(role, what).unwrap_or_else(|| panic!("no {role:?} {what}: {:#?}", all()))
    }
    fn all(&self, role: Role) -> Vec<&Node> {
        self.0.nodes.iter().map(|n| &n.1).filter(|n| n.role() == role).collect()
    }
    fn live(&self) -> Vec<&str> {
        self.0.nodes.iter().filter(|(_, n)| n.live().is_some_and(|l| l != Live::Off)).map(|(_, n)| name(n)).collect()
    }
    fn focus(&self) -> &Node {
        &self.0.nodes.iter().find(|n| n.0 == self.0.focus).unwrap().1
    }
    /// Everything there is, however it's told: names, values, tips, the letters of a page.
    fn everything(&self) -> String {
        format!("{:?}", self.0)
    }
    /// The words of the page being read.
    fn page(&self) -> String {
        let Some(page) = self.0.nodes.iter().find(|n| n.1.role() == Role::Document) else { return String::new() };
        let line = |id: &NodeId| self.0.nodes.iter().find(|n| n.0 == *id).and_then(|n| n.1.value()).unwrap_or_default();
        page.1.children().iter().map(line).collect()
    }
}

impl Bench {
    fn hear(&mut self, events: Vec<Event>) -> Told {
        self.ctx.enable_accesskit();
        self.time += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let Self { app, frame, .. } = self;
        let mut out = self.ctx.run_ui(input, |ui| {
            eframe::App::logic(app, &ui.ctx().clone(), frame);
            eframe::App::ui(app, ui, frame);
        });
        let told = Told(out.platform_output.accesskit_update.take().unwrap());
        out.drop_without_applying_deltas();
        for (_, n) in &told.0.nodes {
            assert!(n.role() != Role::Label || !n.supports_action(Press::Click), "{n:?}");
            // Whatever Tab reaches has a name, and is of some kind.
            assert!(!n.supports_action(Press::Focus) || n.role() != Role::Unknown && !name(n).trim().is_empty(), "{n:?}");
        }
        told
    }
    /// A window takes a moment to find its size, and isn't seen meanwhile.
    fn told(&mut self) -> Told {
        self.hear(Vec::new());
        self.hear(Vec::new())
    }
    fn ask(&mut self, target_node: NodeId, action: Press) -> Told {
        self.hear(vec![Event::AccessKitActionRequest(ActionRequest { action, target_tree: TreeId::ROOT, target_node, data: None })]);
        self.told()
    }
    fn type_key(&mut self, key: Key, modifiers: Modifiers) -> Told {
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        self.hear(vec![event(true), event(false)]);
        self.told()
    }
    fn with_dictionary(&mut self, name: &str) {
        let pack = made::pack(made::WORDS);
        self.app.lookup.shelf = made::shelf(name, &pack, &pack);
    }
    /// Looks it up, and waits for the answer.
    fn looked_up(&mut self, word: &str) -> Told {
        self.act(Action::Lookup(lookup::Ask::Word(word.into())));
        for _ in 0..500 {
            self.told();
            if !self.app.lookup.waiting() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.told()
    }
    fn page_says(&mut self, page: u32, epoch: u64, text: &str) {
        let boxes = text.chars().scan((0.0, 100.0), |at, c| {
            if c == '\n' {
                *at = (0.0, at.1 + 20.0);
                return Some([0.0; 4]);
            }
            at.0 += 6.0;
            Some([at.0, at.1, at.0 + 5.0, at.1 + 12.0])
        });
        let text = PageText::made(text.chars().collect(), boxes.collect());
        self.say(Resp::Text { id: 1, epoch, page, text: Arc::new(text) });
    }
}

fn hit(before: &str, matched: &str) -> crate::render::Found {
    crate::render::Found { rects: vec![[10.0, 10.0, 40.0, 20.0]], before: before.into(), matched: matched.into(), after: " after".into() }
}

fn field(index: i32, kind: FieldKind, name: &str, value: &str) -> Field {
    let top = 200.0 + 30.0 * index as f32;
    Field {
        index, area: [50.0, top, 250.0, top + 20.0], kind, name: name.into(), value: value.into(), on: false, options: vec!["one".into(), "two".into()],
        chosen: Vec::new(), read_only: false, lines: false, password: false, free: false, several: false, limit: None, size: 0.0,
    }
}

#[test]
fn the_bars_and_the_side_say_what_they_are() {
    let mut b = Bench::new(&["a.pdf", "b.pdf"]);
    b.act(Action::Activate(0));
    b.app.sidebar = true;
    let t = b.told();
    assert_eq!(t.get(Role::Tab, "a.pdf").1.is_selected(), Some(true));
    let other = t.get(Role::Tab, "b.pdf");
    assert_eq!(other.1.is_selected(), Some(false));
    t.get(Role::Button, "Close: b.pdf");
    let (night, node) = t.get(Role::Button, "Night reading");
    assert_eq!((node.toggled(), node.keyboard_shortcut()), (Some(Toggled::False), Some("N")));
    // One that only does something is neither on nor off.
    assert_eq!(t.get(Role::Button, "Print").1.toggled(), None);
    assert!(t.get(Role::Button, "Undo").1.is_disabled());
    t.get(Role::TextInput, "Page 1 of 3");
    let rows = t.all(Role::ListBoxOption);
    assert!(name(rows[0]).starts_with("Page ") && t.get(Role::ListBox, "Pages").1.size_of_set() == Some(3));
    let (night, second) = (*night, t.get(Role::ListBoxOption, "Page 2").0);
    // What a reader presses does what a click does.
    assert_eq!(b.ask(night, Press::Click).get(Role::Button, "Night reading").1.toggled(), Some(Toggled::True));
    // Off again: the settings are kept, and the next test begins with them.
    b.ask(night, Press::Click);
    assert!(!b.app.settings.night);
    let t = b.ask(second, Press::Click);
    assert!(b.app.docs[0].current == 1 && t.get(Role::ListBoxOption, "Page 2").1.is_selected() == Some(true));
    let other = t.get(Role::Tab, "b.pdf").0;
    b.ask(other, Press::Click);
    assert_eq!(b.app.active, 1);
}

#[test]
fn the_page_is_told_and_only_that_one() {
    let mut b = Bench::new(&["a.pdf"]);
    b.page_says(0, 0, "First line\nof page one");
    b.page_says(1, 0, "Second page");
    let t = b.told();
    assert_eq!(t.page(), "First line\nof page one\n");
    // Nothing else has the keyboard, so it's on the page, by its name and number.
    assert!(t.focus().role() == Role::Document && name(t.focus()) == "a.pdf, Page 1 of 3");
    // Line by line, each letter with its place.
    let run = t.all(Role::TextRun).into_iter().find(|n| n.value() == Some("First line\n")).unwrap();
    let (at, wide) = (run.character_positions().unwrap(), run.character_widths().unwrap());
    assert!(at.len() == 11 && wide.len() == 11 && at.windows(2).all(|w| w[0] <= w[1]) && run.word_starts() == [0, 6]);
    assert!(run.bounds().is_some_and(|b| b.x1 > b.x0 && b.y1 > b.y0));
    // The next one is another thing, so that it's read out, and it takes the keyboard along.
    let before = t.0.focus;
    let t = b.type_key(Key::ArrowRight, Modifiers::NONE);
    assert!(t.page() == "Second page\n" && t.0.focus != before && name(t.focus()) == "a.pdf, Page 2 of 3");
    assert!(!t.everything().contains("First line"));
    // A page without a word says so. One that isn't read yet says that it's looked at, after a moment.
    b.page_says(2, 0, " ");
    let t = b.type_key(Key::ArrowRight, Modifiers::NONE);
    assert_eq!(name(t.focus()), "a.pdf, Page 3 of 3, No text on this page");
    b.app.docs[0].texts.clear();
    b.time += 2.0;
    assert!(b.told().live().contains(&"Looking for text on the page"));
}

/// Tab goes to the page, whose keys work then, and on to its links and fields.
#[test]
fn the_keyboard_reaches_the_page() {
    let mut b = Bench::new(&["a.pdf"]);
    b.page_says(0, 0, "words");
    let mut on = (false, false);
    for _ in 0..60 {
        let t = b.type_key(Key::Tab, Modifiers::NONE);
        on = (on.1, t.focus().role() == Role::Document);
        if on.1 && b.ctx.memory(|m| m.focused()).is_some() {
            break;
        }
    }
    let focused = b.ctx.memory(|m| m.focused());
    assert!(on.1 && focused.is_some() && focused == b.app.docs[0].read);
    let before = b.app.docs[0].scroll.y;
    b.type_key(Key::PageDown, Modifiers::NONE);
    assert!(b.app.docs[0].scroll.y > before);
    b.type_key(Key::Home, Modifiers::NONE);
    b.type_key(Key::ArrowRight, Modifiers::NONE);
    assert_eq!(b.app.docs[0].current, 1);
    assert!(b.ctx.memory(|m| m.focused()).is_some_and(|f| Some(f) == b.app.docs[0].read));
    // The key for menus opens the one of the page, and its first row has the keyboard.
    let t = b.type_key(Key::F10, Modifiers::SHIFT);
    assert!(!t.all(Role::MenuItem).is_empty() && matches!(t.focus().role(), Role::MenuItem | Role::MenuItemCheckBox), "{:?}", t.focus());
    b.type_key(Key::Escape, Modifiers::NONE);
    assert!(!egui::Popup::is_any_open(&b.ctx));
}

/// A key that moves the page says where it is, but not at every small step, and a new page is only read out as such.
#[test]
fn moving_the_page_says_where_it_is() {
    let mut b = Bench::new(&["a.pdf"]);
    for page in 0..3 {
        b.page_says(page, 0, "words");
    }
    const FIRST: &str = "Page 1 of 3";
    assert!(b.told().live().is_empty());
    let t = b.type_key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!((t.live(), name(t.focus())), (vec![FIRST], "a.pdf, Page 1 of 3"));
    // Then it's gone, and the next small steps on this page are silent.
    b.time += 2.0;
    assert!(b.told().live().is_empty());
    for key in [Key::ArrowDown, Key::ArrowUp, Key::ArrowUp] {
        assert!(b.type_key(key, Modifiers::NONE).live().is_empty());
    }
    // A large one always says it, also where it goes no further.
    for _ in 0..2 {
        b.time += 2.0;
        assert_eq!(b.type_key(Key::PageUp, Modifiers::NONE).live(), [FIRST]);
    }
    // On to the next page while the last words are still there: the keyboard goes to the new one, and that says it.
    let (mut turned, mut said) = (0, Vec::new());
    for _ in 0..60 {
        let t = b.type_key(Key::ArrowDown, Modifiers::NONE);
        said.extend(t.live().iter().map(|s| s.to_string()));
        if b.app.docs[0].current == 1 {
            turned += 1;
            assert_eq!(name(t.focus()), "a.pdf, Page 2 of 3");
            assert!(t.live().is_empty(), "{:?}", t.live());
        }
        if turned > 2 {
            break;
        }
    }
    assert!(turned > 2 && said.iter().all(|s| s == FIRST), "{turned} {said:?}");
}

/// Without our copy of its Windows part a reader says typed letters twice. After an update of AccessKit cargo would leave
/// that copy out with no more than a warning.
#[test]
fn each_part_says_which_program_it_belongs_to() {
    let lock = include_str!("../../../Cargo.lock");
    let used = lock.split("[[package]]").find(|p| p.contains("name = \"accesskit_windows\"")).unwrap();
    assert!(!used.contains("source = "), "not the one in vendor: {used}");
    let copy = include_str!("../../../vendor/accesskit_windows/src/node.rs");
    assert!(copy.contains("UIA_ProcessIdPropertyId => {"));
}

#[test]
fn fields_have_names_and_can_be_filled_in() {
    let mut b = Bench::new(&["a.pdf"]);
    let mut secret = field(2, FieldKind::Text, "Code", "made up secret");
    secret.password = true;
    let fields = vec![field(0, FieldKind::Text, "Town", "Made-up"), field(1, FieldKind::Tick, "Yes", ""), secret];
    b.say(Resp::Fields { id: 1, epoch: 0, page: 0, fields: Arc::new(fields), signed: false, other: false });
    let t = b.told();
    assert_eq!(t.get(Role::TextInput, "Town").1.value(), Some("Made-up"));
    assert_eq!(t.get(Role::CheckBox, "Yes").1.toggled(), Some(Toggled::False));
    t.get(Role::PasswordInput, "Code");
    assert!(!t.everything().contains("made up secret"));
    let (town, yes, code) = (t.get(Role::TextInput, "Town").0, t.get(Role::CheckBox, "Yes").0, t.get(Role::PasswordInput, "Code").0);
    let t = b.ask(yes, Press::Click);
    assert_eq!(t.get(Role::CheckBox, "Yes").1.toggled(), Some(Toggled::True));
    let t = b.ask(code, Press::Click);
    assert!(b.app.docs[0].forms.now.is_some() && !t.everything().contains("made up secret"));
    b.type_key(Key::Escape, Modifiers::NONE);
    let t = b.ask(town, Press::Click);
    assert!(b.app.docs[0].forms.now.is_some() && name(t.focus()) == "Town" && t.focus().role() == Role::TextInput);
}

/// Every question: it has a name, the harmless button has the keyboard first, nothing behind it is told or pressed.
#[test]
fn questions_begin_with_the_safe_button() {
    let mut b = Bench::new(&["a.pdf", "b.pdf"]);
    b.act(Action::Activate(0));
    let print = b.told().get(Role::Button, "Print").0;
    let redact = |b: &mut Bench| {
        let mut r = Redacting::default();
        r.lines(0, &[[10.0, 10.0, 90.0, 30.0]]);
        b.app.docs[0].redact = Some(r);
    };
    redact(&mut b);
    // There is something to ask about.
    b.app.docs.iter_mut().for_each(|d| d.dirty = true);
    b.app.jobs.store(1, Ordering::Relaxed);
    for (ask, title, safe) in [
        (Confirm::CloseTab(1), "Save changes?", "Cancel"),
        (Confirm::CloseTab(2), "Save changes?", "Cancel"),
        (Confirm::Quit, "Save changes?", "Cancel"),
        (Confirm::Signed(1), "This PDF is signed", "Cancel"),
        (Confirm::SignedForm(1), "This PDF is signed", "Cancel"),
        (Confirm::Redact(1), "Redact what is marked?", "Cancel"),
        (Confirm::Wait, "Still working", "Keep open"),
    ] {
        // One right after the other, with the keyboard on the wrong button of the one before.
        b.app.confirm = Some(ask);
        b.time += 2.0;
        b.told();
        b.time += 2.0;
        let t = b.told();
        assert_eq!((name(t.focus()), t.focus().role()), (safe, Role::Button), "{title}");
        assert!(t.get(Role::Dialog, title).1.is_modal() && t.all(Role::Dialog).len() == 1);
        t.get(Role::Heading, title);
        assert!(t.find(Role::Button, "Print").is_none() && t.all(Role::Document).is_empty() && t.all(Role::Tab).is_empty());
        // Tab stays in it, and goes on from there.
        let mut seen = HashSet::new();
        for _ in 0..8 {
            seen.insert(name(b.type_key(Key::Tab, Modifiers::NONE).focus()).to_string());
        }
        assert!(seen.len() >= 2 && !seen.iter().any(|n| n.contains("Print") || n.contains(".pdf")), "{seen:?}");
        // A press that was meant for the window behind does nothing.
        b.asks();
        b.ask(print, Press::Click);
        assert!(b.app.confirm == Some(ask) && b.asks().is_empty());
        while name(b.told().focus()) == safe {
            b.type_key(Key::Tab, Modifiers::NONE);
        }
    }
    b.app.confirm = None;
    assert!(b.told().find(Role::Button, "Print").is_some());
}

/// Without a reader, the mouse finds the questions as they were: no button has the keyboard. A key gives it to the safe one.
#[test]
fn a_question_for_the_mouse_looks_as_ever() {
    let mut b = Bench::new(&["a.pdf"]);
    b.step(vec![Event::PointerMoved(pos2(5.0, 700.0))]);
    b.app.docs[0].dirty = true;
    b.app.confirm = Some(Confirm::CloseTab(1));
    b.time += 2.0;
    b.step(Vec::new());
    b.step(Vec::new());
    assert!(b.ctx.memory(|m| m.focused()).is_none());
    b.key(Key::Tab);
    // Enter is for the button with the keyboard, and that is Cancel.
    b.key(Key::Enter);
    assert!(b.app.confirm.is_none() && b.app.docs.len() == 1 && b.asks().is_empty());
}

#[test]
fn the_password_question_lets_the_keyboard_go_on() {
    let mut b = Bench::new(&["a.pdf"]);
    b.app.password_prompt = Some((1, "typed".into(), true));
    b.time += 2.0;
    let t = b.told();
    assert!(t.focus().role() == Role::PasswordInput && !t.everything().contains("typed"));
    assert!(t.live().contains(&"That password didn't open a.pdf."), "{:?}", t.live());
    b.time += 2.0;
    b.told();
    while name(b.told().focus()) != "Cancel" {
        b.type_key(Key::Tab, Modifiers::NONE);
    }
    b.type_key(Key::Enter, Modifiers::NONE);
    // Not sent as a password: the tab is closed.
    assert!(b.app.password_prompt.is_none() && b.app.docs.is_empty() && !b.asks().iter().any(|r| matches!(r, Req::Open { .. })));
}

#[test]
fn what_happens_is_read_out() {
    let mut b = Bench::new(&["a.pdf"]);
    b.say(Resp::Notice { text: "Something is done".into(), error: false });
    assert!(b.told().live().contains(&"Something is done"));
    // Also over a question.
    b.app.jobs.store(1, Ordering::Relaxed);
    b.app.confirm = Some(Confirm::Wait);
    assert!(b.told().live().contains(&"Something is done"));
    b.app.confirm = None;
    b.app.jobs.store(0, Ordering::Relaxed);
    b.app.docs[0].error = Some("It is damaged.".into());
    assert!(b.told().live().contains(&"Can't open this file. It is damaged."));
}

#[test]
fn results_are_told() {
    let mut b = Bench::new(&["a.pdf"]);
    b.app.sidebar = true;
    b.act(Action::SearchOpen);
    b.told();
    let t = b.hear(vec![Event::Text("word".into())]);
    t.get(Role::TextInput, "Find");
    let stamp = b.app.docs[0].search_stamp;
    b.say(Resp::Hits { id: 1, stamp, page: 1, hits: vec![hit("before the ", "word"), hit("once more ", "word")] });
    b.say(Resp::SearchDone { id: 1, stamp });
    let t = b.told();
    t.get(Role::ListBoxOption, "Page 2: before the word after");
    assert_eq!(t.get(Role::ListBox, "Results").1.size_of_set(), Some(2));
    assert!(t.live().contains(&"1 / 2, Page 2: before the word after"), "{:?}", t.live());
    b.act(Action::SearchStep(1));
    assert!(b.told().live().contains(&"2 / 2, Page 2: once more word after"));
}

/// What is cut out is told nowhere from the moment "Redact" is chosen: not in that picture of the window, not while the
/// worker is at it, not when old answers still come in, and not after it, before the file is saved.
#[test]
fn a_word_that_is_cut_out_is_never_told() {
    // One the dictionary knows too, whose card says what it means.
    const WORD: &str = "食べる";
    const MEANS: &str = "to eat";
    let mut b = Bench::new(&["a.pdf"]);
    b.with_dictionary("cut-told");
    let item = OutlineItem { depth: 0, title: format!("About {WORD}"), page: Some(0) };
    b.say(Resp::Opened { id: 1, sizes: vec![[400.0, 600.0]; 3], outline: vec![item] });
    b.app.sidebar = true;
    b.app.settings.editing = true;
    b.told();
    let old = |b: &mut Bench, stamp: u64| {
        let mut text = PageText::made(format!("Go to {WORD} now").chars().collect(), (0..13).map(|i| [6.0 * i as f32, 100.0, 6.0 * i as f32 + 5.0, 112.0]).collect());
        text.notes = vec![([10.0, 10.0, 30.0, 30.0], format!("{WORD} noted"))];
        text.links = vec![([30.0, 95.0, 90.0, 115.0], Link::Page(1)), ([200.0, 95.0, 220.0, 115.0], Link::Uri(format!("https://example.com/{WORD}")))];
        b.say(Resp::Text { id: 1, epoch: 0, page: 0, text: Arc::new(text) });
        b.say(Resp::Fields { id: 1, epoch: 0, page: 0, fields: Arc::new(vec![field(0, FieldKind::Text, "Where", WORD)]), signed: false, other: false });
        b.say(Resp::Hits { id: 1, stamp, page: 0, hits: vec![hit("Go to ", WORD)] });
    };
    b.act(Action::SearchOpen);
    b.app.docs[0].query = "to".into();
    start_search(&mut b.app.docs[0], &b.app.req, &b.app.gens);
    let stamp = b.app.docs[0].search_stamp;
    old(&mut b, stamp);
    for tab in [SideTab::Outline, SideTab::Results] {
        b.app.side_tab = tab;
        let t = b.told();
        // It is there before: on the page, in a link, a note, a field, and in what the side shows.
        assert!(t.page().contains(WORD) && t.everything().matches(WORD).count() >= 6, "{}", t.everything());
    }
    let mut r = Redacting::default();
    r.lines(0, &[[30.0, 95.0, 90.0, 115.0]]);
    b.app.docs[0].redact = Some(r);
    assert!(b.looked_up(WORD).everything().contains(MEANS));
    b.act(Action::RedactNow);
    assert_eq!(b.app.confirm, Some(Confirm::Redact(1)));
    b.time += 2.0;
    assert!(!b.told().everything().contains(MEANS));
    b.time += 2.0;
    let yes = b.told().get(Role::Button, "Redact").0;
    // The very picture in which it was chosen.
    let t = b.hear(vec![Event::AccessKitActionRequest(ActionRequest { action: Press::Click, target_tree: TreeId::ROOT, target_node: yes, data: None })]);
    assert!(b.app.confirm.is_none() && matches!(&b.asks()[..], [.., Req::Edit { edit: Edit::Redact { .. }, .. }]));
    assert!(!t.everything().contains(WORD), "{}", t.everything());
    // While the worker is at it, and with old answers that were on their way.
    old(&mut b, stamp);
    for tab in [SideTab::Outline, SideTab::Results, SideTab::Pages] {
        b.app.side_tab = tab;
        let t = b.told();
        assert!(!t.everything().contains(WORD), "{}", t.everything());
        t.get(Role::Document, "a.pdf, Page 1 of 3");
        // Nor can it be looked up meanwhile.
        let t = b.looked_up(WORD);
        assert!(!t.everything().contains(WORD) && !t.everything().contains(MEANS), "{}", t.everything());
    }
    // Done, not saved.
    let edited = |epoch| Resp::Edited { id: 1, epoch, sizes: vec![[400.0, 600.0]; 3], outline: Vec::new(), pages: None, moved: false, note: "Redacted.", can_undo: true, can_redo: true };
    b.say(edited(1));
    b.say(Resp::EditDone { id: 1 });
    old(&mut b, stamp);
    b.page_says(0, 1, "Go to now");
    for tab in [SideTab::Outline, SideTab::Results, SideTab::Pages] {
        b.app.side_tab = tab;
        let t = b.told();
        assert!(!t.everything().contains(WORD), "{}", t.everything());
        assert_eq!(t.page(), "Go to now\n");
    }
    // Brought back by choice, it is told again, and not once it's cut out again.
    b.page_says(0, 1, &format!("Go to {WORD} now"));
    let t = b.told();
    assert!(t.page().contains(WORD));
    // The card is open when it is cut out again.
    let t = b.looked_up(WORD);
    assert!(t.everything().contains(MEANS));
    let again = t.get(Role::Button, "Redo").0;
    let t = b.hear(vec![Event::AccessKitActionRequest(ActionRequest { action: Press::Click, target_tree: TreeId::ROOT, target_node: again, data: None })]);
    assert!(b.app.docs[0].cutting && !t.everything().contains(WORD) && !t.everything().contains(MEANS), "{}", t.everything());
    let t = b.told();
    assert!(!t.everything().contains(WORD) && !t.everything().contains(MEANS));
    b.say(edited(2));
    b.say(Resp::EditDone { id: 1 });
    assert!(!b.told().everything().contains(WORD));
}

/// The card of the dictionary: one thing with a name, whose answer is told once, and the keyboard goes back to the page.
#[test]
fn the_card_is_told_once_and_leaves_the_keyboard_where_it_was() {
    let mut b = Bench::new(&["a.pdf"]);
    b.with_dictionary("card-told");
    b.page_says(0, 0, "食べる");
    b.told();
    for close in ["Esc", "Close"] {
        let t = b.looked_up("食べる");
        assert!(t.focus().role() == Role::Label && name(t.focus()).contains("to eat"), "{:?}", t.focus());
        // Read out because the keyboard is there, and by nothing else.
        assert!(t.live().is_empty(), "{:?}", t.live());
        assert_eq!(t.all(Role::Dialog).into_iter().map(name).collect::<Vec<_>>(), ["Dictionary"]);
        t.get(Role::Heading, "食べる、喰べる");
        let button = t.get(Role::Button, "Close").0;
        // Later pictures don't take the keyboard again.
        assert_eq!(name(b.told().focus()), name(t.focus()));
        let t = if close == "Esc" { b.type_key(Key::Escape, Modifiers::NONE) } else { b.ask(button, Press::Click) };
        assert!(!t.everything().contains("to eat") && t.focus().role() == Role::Document, "{close}: {:?}", t.focus());
        assert!(b.ctx.memory(|m| m.focused()).is_some_and(|f| Some(f) == b.app.docs[0].read), "{close}");
    }
    // Its part of the settings: every control has a name and a kind.
    b.act(Action::Lookup(lookup::Ask::Settings));
    let t = b.told();
    t.get(Role::Link, "Remove the dictionary");
    t.get(Role::Link, "edrdg.org");
    let pack = made::pack(made::WORDS);
    b.app.lookup.shelf = made::shelf("card-none", &pack[..9], &pack);
    let t = b.told();
    t.get(Role::Button, "Japanese dictionary, 1 MB download");
}

/// If it couldn't be cut out, the page is as it was, and is told again.
#[test]
fn a_page_that_stays_is_told_again() {
    let mut b = Bench::new(&["a.pdf"]);
    b.page_says(0, 0, "as before");
    b.app.docs[0].cutting = true;
    b.app.docs[0].waiting = 1;
    assert_eq!(b.told().page(), "");
    b.say(Resp::EditFailed { error: "Made up".into() });
    b.say(Resp::EditDone { id: 1 });
    assert_eq!(b.told().page(), "as before\n");
}

/// Every bar, window and question, one after the other: `hear` looks at each.
#[test]
fn every_control_has_a_name() {
    let mut b = Bench::new(&["a.pdf"]);
    b.app.sidebar = true;
    b.app.settings.editing = true;
    b.told();
    b.act(Action::SearchOpen);
    b.told();
    b.app.docs[0].search_open = false;
    b.app.pen = true;
    for tool in [Tool::Highlighter, Tool::Pen, Tool::Text, Tool::Eraser] {
        b.app.tool = tool;
        b.told();
    }
    b.app.pen = false;
    b.act(Action::Crop(None));
    b.told();
    b.act(Action::CropEnd);
    b.act(Action::Redact);
    b.told();
    b.act(Action::RedactEnd);
    b.say(Resp::Searchable { step: Some((1, scans::Step::Reading(1))) });
    b.told();
    b.say(Resp::Searchable { step: None });
    b.app.settings_open = true;
    b.told().get(Role::Dialog, "Settings");
    b.app.problems.open = true;
    b.told().get(Role::Dialog, "Problems");
    b.app.settings_open = false;
    b.app.converter.open = true;
    b.told().get(Role::Dialog, "Convert files");
    b.act(Action::Convert(vec!["C:/made up/a.pdf".into(), "C:/made up/b.epub".into()]));
    b.told();
    b.app.converter.open = false;
    b.app.note_prompt = Some((1, 0, Vec2::ZERO, "a note".into(), 0));
    b.told().get(Role::Dialog, "Add note");
    b.app.note_prompt = None;
    b.app.update = Update::Available("9.9.9".into());
    b.app.update_popup = true;
    b.told();
    b.time += 2.0;
    assert_eq!(name(b.told().focus()), "Later");
    b.app.update_popup = false;
    b.app.close(0);
    b.app.settings.recent = Vec::new();
    let t = b.told();
    t.get(Role::Heading, "Drop a PDF or a book anywhere");
    t.get(Role::Button, "Books");
}
