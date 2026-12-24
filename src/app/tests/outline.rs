//! The outline with its small pictures.

use super::*;

/// A document of 300 pages whose outline has an entry for each, and the pictures that were asked for.
fn pictures(b: &mut Bench) -> Vec<u32> {
    b.step(Vec::new());
    let mut all: Vec<u32> = b.asked.try_iter().filter_map(|r| if let Req::Thumb { page, .. } = r { Some(page) } else { None }).collect();
    all.sort_unstable();
    all.dedup();
    all
}

#[test]
fn pictures_are_made_when_seen() {
    let mut b = Bench::new(&["a.pdf"]);
    let outline = (0..300).map(|n| OutlineItem { depth: (n % 3) as _, title: format!("Chapter {n}"), page: Some(n) }).collect();
    b.say(Resp::Opened { id: 1, sizes: vec![[400.0, 600.0]; 300], outline });
    b.app.sidebar = true;
    b.app.docs[0].fit = Fit::None;
    b.app.side_tab = SideTab::Outline;
    let first = pictures(&mut b);
    assert!(first.len() > 5 && first.len() < 30 && first.contains(&0) && first.contains(&5), "{first:?}");
    // Scrolled down, others are asked for, and still only a few.
    b.step(vec![Event::PointerMoved(pos2(100.0, 500.0))]);
    b.asked.try_iter().for_each(drop);
    let down = Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -5000.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown, modifiers: Modifiers::NONE };
    b.step(vec![down]);
    for _ in 0..30 {
        b.step(Vec::new());
    }
    b.asked.try_iter().for_each(drop);
    b.app.docs[0].thumb_pending.clear();
    let later = pictures(&mut b);
    assert!(later.iter().any(|p| *p > 40) && later.len() < 30, "{later:?}");
    // One that is there isn't asked for again.
    let there = *later.iter().find(|p| **p > 40).unwrap();
    let tex = b.ctx.load_texture("t", egui::ColorImage::filled([4, 6], Color32::RED), Default::default());
    b.say(Resp::Thumb { id: 1, epoch: 0, night: false, page: there, tex });
    b.step(Vec::new());
    b.app.docs[0].thumb_pending.clear();
    b.asked.try_iter().for_each(drop);
    assert!(!pictures(&mut b).contains(&there));
}

#[test]
fn entries_that_lead_nowhere_do_no_harm() {
    let mut b = Bench::new(&["a.pdf"]);
    let item = |depth: usize, page| OutlineItem { depth: depth as _, title: "A heading that is much too long for the sidebar, and goes on".into(), page };
    b.say(Resp::Opened { id: 1, sizes: vec![[400.0, 600.0]; 3], outline: vec![item(0, None), item(200, Some(1)), item(1, Some(900))] });
    b.app.sidebar = true;
    b.app.side_tab = SideTab::Outline;
    b.step(Vec::new());
    assert!(!pictures(&mut b).contains(&900));
    b.step(Vec::new());
    b.press(pos2(60.0, 40.0 + 44.0 + 50.0 + 54.0));
    assert!(b.app.docs[0].current <= 2);
}
