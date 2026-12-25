//! The order of recognised lines on a page with several columns.
//!
//! An OCR engine gives lines row by row across the page, or in an order of its own. Where a page is set in columns
//! that mixes them. Here each column is read to its end before the next one, between the headings that go across.
//! Whatever isn't surely set in columns (tables, forms, lists beside each other) stays in the engine's order.

use crate::ocr::Recognised;

/// Part of a line without a wide gap in it, in line heights along and down the straightened page.
#[derive(Clone, Copy, Debug)]
struct Piece {
    /// Which line it is from, and its first and last letter there.
    line: usize,
    from: usize,
    to: usize,
    x0: f32,
    x1: f32,
    y: f32,
    /// It begins like a sentence or an entry: with a capital or a number, and isn't all capitals.
    begins: bool,
}

type Line = Vec<(char, [f32; 4])>;

/// A gap this wide, in line heights, may be the space between two columns.
const GAP: f32 = 0.7;
/// Lines are taken apart at gaps like this, so one that an engine drew across two columns is cut there.
const CUT: f32 = 1.2;
/// A column is at least this wide.
const WIDE: f32 = 9.0;
/// Most lines of a text in columns reach to its edge. The cells of a table don't.
const FULL: f32 = 0.85;
/// More pieces than any page has: they stay as they are.
const MOST: usize = 2000;

fn middle(mut all: Vec<f32>) -> f32 {
    if all.is_empty() {
        return 0.0;
    }
    let at = all.len() / 2;
    *all.select_nth_unstable_by(at, f32::total_cmp).1
}

fn shaped(b: &[f32; 4]) -> bool {
    b[2] > b[0] && b[3] > b[1]
}

/// The same letters with each column read to its end. A page without columns comes back as it is.
pub fn arrange(r: Recognised) -> Recognised {
    let lines = lines(&r);
    let Some(pieces) = pieces(&lines) else { return r };
    let all: Vec<usize> = (0..pieces.len()).collect();
    let (above, page, below) = numbers(&pieces);
    let order = [above, order(&pieces, page, 0), below].concat();
    if order == all {
        return r;
    }
    let (mut chars, mut boxes) = (Vec::with_capacity(r.0.len()), Vec::with_capacity(r.1.len()));
    for (n, &i) in order.iter().enumerate() {
        let p = pieces[i];
        // The pieces of a line that still follow each other are one line again, with what was between them.
        let joined = |a: usize, b: usize| pieces[a].line == pieces[b].line && b == a + 1;
        let to = match order.get(n + 1) {
            Some(&next) if joined(i, next) => pieces[next].from,
            _ => p.to + 1,
        };
        for (c, b) in &lines[p.line][p.from..to] {
            chars.push(*c);
            boxes.push(*b);
        }
        if to == p.to + 1 && order.get(n + 1).is_none_or(|&next| !joined(i, next)) {
            chars.extend(['\r', '\n']);
            boxes.extend([[0.0; 4]; 2]);
        }
    }
    (chars, boxes)
}

/// Taken apart at the line ends, which every line has (see `ocr::to_points`).
pub fn lines(r: &Recognised) -> Vec<Line> {
    let mut out = vec![Line::new()];
    for (c, b) in r.0.iter().zip(&r.1) {
        match c {
            '\r' => {}
            '\n' => out.push(Line::new()),
            _ => out.last_mut().unwrap().push((*c, *b)),
        }
    }
    out.retain(|l| l.iter().any(|(_, b)| shaped(b)));
    out
}

/// How much the page leans, as the rise of its long lines.
fn lean(lines: &[Line], high: f32) -> f32 {
    let centre = |some: &[[f32; 4]]| {
        let n = some.len() as f32;
        some.iter().fold((0.0, 0.0), |a, b| (a.0 + (b[0] + b[2]) / 2.0 / n, a.1 + (b[1] + b[3]) / 2.0 / n))
    };
    let slopes = lines.iter().filter_map(|l| {
        let b: Vec<_> = l.iter().map(|c| c.1).filter(shaped).collect();
        if b.len() < 10 {
            return None;
        }
        let (a, z) = (centre(&b[..4]), centre(&b[b.len() - 4..]));
        (z.0 - a.0 > 8.0 * high).then(|| (z.1 - a.1) / (z.0 - a.0))
    });
    middle(slopes.collect())
}

/// None if there is nothing to put in order, or it isn't written from left to right.
fn pieces(lines: &[Line]) -> Option<Vec<Piece>> {
    let high = middle(lines.iter().flatten().filter(|(_, b)| shaped(b)).map(|(_, b)| b[3] - b[1]).collect());
    if lines.len() < 4 || high <= 0.0 {
        return None;
    }
    let down = |l: &&Line| {
        let b: Vec<_> = l.iter().map(|c| c.1).filter(shaped).collect();
        let (first, last) = (b[0], b[b.len() - 1]);
        b.len() > 2 && last[1] - first[1] > 2.0 * (last[2] - first[0]).abs()
    };
    if lines.iter().filter(down).count() * 4 > lines.len() {
        return None;
    }
    let lean = lean(lines, high);
    let mut out: Vec<Piece> = Vec::new();
    for (line, l) in lines.iter().enumerate() {
        let first = out.len();
        for (k, (_, b)) in l.iter().enumerate().filter(|(_, (_, b))| shaped(b)) {
            let y = (b[1] + b[3]) / 2.0;
            let (x0, x1) = ((b[0] + lean * y) / high, (b[2] + lean * y) / high);
            let y = (y - lean * (b[0] + b[2]) / 2.0) / high;
            match out[first..].last_mut() {
                Some(p) if x0 - p.x1 < CUT => {
                    (p.to, p.x0, p.x1) = (k, p.x0.min(x0), p.x1.max(x1));
                    // The middle of all its letters so far.
                    p.y += (y - p.y) / (k - p.from + 1) as f32;
                }
                _ => out.push(Piece { line, from: k, to: k, x0, x1, y, begins: false }),
            }
        }
    }
    for p in &mut out {
        let text = || lines[p.line][p.from..=p.to].iter().map(|c| c.0);
        let first = text().find(|c| c.is_alphanumeric());
        p.begins = first.is_some_and(|c| c.is_uppercase() || c.is_numeric()) && text().any(char::is_lowercase);
    }
    (out.len() <= MOST).then_some(out)
}

/// Page numbers and the like, alone above and below everything else: they belong to no column.
fn numbers(all: &[Piece]) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    const ALONE: f32 = 1.6;
    const SHORT: f32 = 6.0;
    let mut by: Vec<usize> = (0..all.len()).collect();
    by.sort_by(|a, b| all[*a].y.total_cmp(&all[*b].y));
    let ends = |mut by: std::vec::IntoIter<usize>, away: f32| {
        // Up to two of them, one at each side.
        let some: Vec<usize> = by.by_ref().take(3).collect();
        let first = all[some[0]].y;
        let row = some.iter().take_while(|&&i| (all[i].y - first).abs() < 0.5).count();
        let alone = some.get(row).is_some_and(|&i| (all[i].y - first) * away > ALONE) && some[..row].iter().all(|&i| all[i].x1 - all[i].x0 < SHORT);
        let mut out = if alone { some[..row].to_vec() } else { Vec::new() };
        out.sort_unstable();
        out
    };
    if by.len() < 6 {
        return (Vec::new(), (0..all.len()).collect(), Vec::new());
    }
    let above = ends(by.clone().into_iter(), 1.0);
    let below = ends(by.into_iter().rev().collect::<Vec<_>>().into_iter(), -1.0);
    let page = (0..all.len()).filter(|i| !above.contains(i) && !below.contains(i)).collect();
    (above, page, below)
}

/// Part of a page from top to bottom: something across it, or what is left and right of a gap.
enum Band {
    Across(usize),
    Sides(Vec<usize>, Vec<usize>),
}

fn bands(all: &[Piece], items: &[usize], x: f32) -> Vec<Band> {
    let (mut across, beside): (Vec<usize>, Vec<usize>) = items.iter().partition(|&&i| all[i].x0 < x && all[i].x1 > x);
    // A page number in the gap itself is across too, narrow as it is.
    let (left, right): (Vec<usize>, Vec<usize>) = beside.iter().partition(|&&i| all[i].x1 <= x);
    let (left, right) = (runs(all, &left), runs(all, &right));
    across.extend(left.last().filter(|r| left.len() > 1 && r.2.len() == 1).map(|r| r.2[0]));
    across.extend(right.first().filter(|r| right.len() > 1 && r.2.len() == 1).map(|r| r.2[0]));
    across.sort_by(|a, b| all[*a].y.total_cmp(&all[*b].y));
    let mut sides = vec![(Vec::new(), Vec::new()); across.len() + 1];
    for i in beside {
        if !across.contains(&i) {
            let at = across.partition_point(|&a| all[a].y < all[i].y);
            if all[i].x1 <= x { sides[at].0.push(i) } else { sides[at].1.push(i) }
        }
    }
    let mut across = across.into_iter();
    sides.into_iter().flat_map(|(l, r)| [Some(Band::Sides(l, r)), across.next().map(Band::Across)]).flatten().collect()
}

/// The widths this side is filled in, from left to right, each with its pieces.
fn runs(all: &[Piece], side: &[usize]) -> Vec<(f32, f32, Vec<usize>)> {
    let mut sorted = side.to_vec();
    sorted.sort_by(|a, b| all[*a].x0.total_cmp(&all[*b].x0));
    let mut out: Vec<(f32, f32, Vec<usize>)> = Vec::new();
    for i in sorted {
        let p = all[i];
        match out.last_mut() {
            Some(r) if p.x0 - r.1 < GAP => {
                r.1 = r.1.max(p.x1);
                r.2.push(i);
            }
            _ => out.push((p.x0, p.x1, vec![i])),
        }
    }
    out
}

/// Whether both sides are running text, and not the cells of a table.
fn columns(all: &[Piece], left: &[usize], right: &[usize]) -> bool {
    if left.len() < 2 || right.len() < 2 || left.len() + right.len() < 6 {
        return false;
    }
    let edge = |side: &[usize], f: fn(&Piece) -> f32, pick: fn(f32, f32) -> f32| side.iter().map(|&i| f(&all[i])).reduce(pick).unwrap_or(0.0);
    if edge(right, |p| p.x0, f32::min) - edge(left, |p| p.x1, f32::max) < GAP {
        return false;
    }
    let both = [runs(all, left), runs(all, right)];
    // A column that ends after a line or two is measured by the ones beside it.
    let widest = both.iter().flatten().filter(|r| r.2.len() > 3).map(|r| r.1 - r.0).fold(0.0, f32::max);
    let text = |run: &(f32, f32, Vec<usize>)| {
        let wide = (run.1 - run.0).max(if run.2.len() <= 3 { widest } else { 0.0 });
        let full = run.2.iter().filter(|&&i| all[i].x1 - all[i].x0 >= FULL * wide).count();
        wide >= WIDE && full as f32 >= 0.6 * (run.2.len() - 1) as f32 && full > 0
    };
    // A number at the edge doesn't count.
    let ok = |side: &Vec<(f32, f32, Vec<usize>)>| {
        let counted = |r: &&(f32, f32, Vec<usize>)| r.2.len() >= 2;
        side.iter().any(|r| r.2.len() >= 2) && side.iter().filter(counted).all(text)
    };
    both.iter().all(ok) && !rows(all, left, right) && !entries(all, left, right)
}

/// Whether nearly every line on both sides begins anew, as the cells of a table do that hold a line each. In running
/// text most lines go on in the middle of a sentence, German with its many capitals included.
fn entries(all: &[Piece], left: &[usize], right: &[usize]) -> bool {
    [left, right].iter().all(|side| side.iter().filter(|&&i| all[i].begins).count() * 10 >= side.len() * 9)
}

/// Whether the wide gaps between the lines of both sides are at the same heights, as between the rows of a table
/// with whole sentences in its cells.
fn rows(all: &[Piece], left: &[usize], right: &[usize]) -> bool {
    let gaps = |side: &[usize]| {
        let mut ys: Vec<f32> = side.iter().map(|&i| all[i].y).collect();
        ys.sort_by(f32::total_cmp);
        let steps: Vec<(f32, f32)> = ys.windows(2).map(|w| (w[0], w[1])).filter(|w| w.1 - w.0 > 0.3).collect();
        let usual = middle(steps.iter().map(|w| w.1 - w.0).collect());
        // With two lines in most cells every other step is a gap, so the smallest steps count too.
        let least = steps.iter().map(|w| w.1 - w.0).fold(f32::MAX, f32::min);
        steps.into_iter().filter(|w| w.1 - w.0 > 1.3 * usual.min(1.3 * least)).collect::<Vec<_>>()
    };
    let (a, b) = (gaps(left), gaps(right));
    let met = |x: &[(f32, f32)], y: &[(f32, f32)]| x.iter().filter(|g| y.iter().any(|h| g.0.max(h.0) < g.1.min(h.1))).count();
    let (ab, ba) = (met(&a, &b), met(&b, &a));
    ab.min(ba) >= 2 && (ab + ba) * 10 >= (a.len() + b.len()) * 8
}

/// These pieces in the order they are read. They keep the one they have where no columns are.
fn order(all: &[Piece], items: Vec<usize>, depth: usize) -> Vec<usize> {
    if items.len() < 6 || depth > 6 {
        return items;
    }
    let mut places: Vec<f32> = items.iter().map(|&i| all[i].x1 + GAP / 2.0).collect();
    places.sort_by(f32::total_cmp);
    places.dedup_by(|a, b| (*a - *b).abs() < GAP / 3.0);
    // The gap with the most text in columns beside it, and the least across it.
    let mut best: Option<(usize, usize, Vec<Band>)> = None;
    for x in places {
        let bands = bands(all, &items, x);
        let (mut inside, mut across) = (0, 0);
        for b in &bands {
            match b {
                Band::Across(_) => across += 1,
                Band::Sides(l, r) if columns(all, l, r) => inside += l.len() + r.len(),
                Band::Sides(..) => {}
            }
        }
        if inside > 0 && best.as_ref().is_none_or(|b| (inside, usize::MAX - across) > (b.0, usize::MAX - b.1)) {
            best = Some((inside, across, bands));
        }
    }
    let Some((.., bands)) = best else { return items };
    let mut out = Vec::with_capacity(items.len());
    // What stands between two parts in columns keeps its order.
    let mut plain: Vec<usize> = Vec::new();
    let flush = |plain: &mut Vec<usize>, out: &mut Vec<usize>| {
        plain.sort_unstable();
        out.extend(order(all, std::mem::take(plain), depth + 1));
    };
    for b in bands {
        match b {
            Band::Across(i) => plain.push(i),
            Band::Sides(l, r) if columns(all, &l, &r) => {
                flush(&mut plain, &mut out);
                out.extend(order(all, l, depth + 1));
                out.extend(order(all, r, depth + 1));
            }
            Band::Sides(l, r) => plain.extend(l.into_iter().chain(r)),
        }
    }
    flush(&mut plain, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIGH: f32 = 10.0;
    const PITCH: f32 = 14.0;

    /// Lines as an engine gives them: row by row, each letter half as wide as it is high.
    struct Sheet(Vec<(f32, f32, String)>);

    impl Sheet {
        fn new() -> Self {
            Self(Vec::new())
        }

        fn line(mut self, x: f32, row: f32, text: &str) -> Self {
            self.0.push((x, row * PITCH, text.into()));
            self
        }

        /// A column of running text, its lines called a1, a2 and so on. The last one is short.
        fn column(mut self, name: &str, x: f32, row: f32, lines: usize) -> Self {
            for n in 0..lines {
                let rest = if n + 1 == lines { 8 } else { 36 - n % 3 };
                self.0.push((x, (row + n as f32) * PITCH, format!("{name}{n} {}", "word ".repeat(8)[..rest].trim_end())));
            }
            self
        }

        fn read(mut self, lean: f32) -> Recognised {
            self.0.sort_by(|a, b| (a.1, a.0).partial_cmp(&(b.1, b.0)).unwrap());
            let (mut chars, mut boxes) = (Vec::new(), Vec::new());
            for (x, y, text) in self.0 {
                for (k, c) in text.chars().enumerate() {
                    let x = x + k as f32 * HIGH / 2.0;
                    let y = y + x * lean;
                    chars.push(c);
                    boxes.push(if c == ' ' { [0.0; 4] } else { [x, y, x + HIGH / 2.0, y + HIGH] });
                }
                chars.extend(['\r', '\n']);
                boxes.extend([[0.0; 4]; 2]);
            }
            (chars, boxes)
        }
    }

    /// The first word of each line.
    fn names(r: &Recognised) -> String {
        let text: String = r.0.iter().collect();
        text.lines().filter_map(|l| l.split(' ').next()).collect::<Vec<_>>().join(" ")
    }

    fn run(name: &str, n: usize) -> String {
        (0..n).map(|k| format!("{name}{k}")).collect::<Vec<_>>().join(" ")
    }

    /// The same twice, and no letter lost or made up.
    fn arranged(r: Recognised) -> Recognised {
        let mut before: Vec<(char, [u32; 4])> = r.0.iter().copied().zip(r.1.iter().map(|b| b.map(f32::to_bits))).filter(|c| shaped(&c.1.map(f32::from_bits))).collect();
        let once = arrange(r);
        let mut after: Vec<(char, [u32; 4])> = once.0.iter().copied().zip(once.1.iter().map(|b| b.map(f32::to_bits))).filter(|c| shaped(&c.1.map(f32::from_bits))).collect();
        before.sort();
        after.sort();
        assert_eq!(before, after);
        assert_eq!(once.0.len(), once.1.len());
        let twice = arrange(once.clone());
        assert_eq!(names(&once), names(&twice));
        once
    }

    #[test]
    fn two_columns_are_read_one_after_the_other() {
        for lean in [0.0, 0.03, -0.05] {
            let r = Sheet::new().column("a", 40.0, 0.0, 12).column("b", 260.0, 0.0, 9).read(lean);
            assert!(names(&r).starts_with("a0 b0 a1"));
            assert_eq!(names(&arranged(r)), format!("{} {}", run("a", 12), run("b", 9)), "{lean}");
        }
    }

    /// German writes many words with a capital, and a line may well begin with one.
    #[test]
    fn capitals_in_running_text_make_no_table() {
        let mut sheet = Sheet::new();
        for n in 0..10 {
            let first = if n % 5 < 3 { "Laterne" } else { "hing" };
            sheet = sheet.line(40.0, n as f32, &format!("{first} neben dem alten Tor am Hafen {n}")).line(260.0, n as f32, &format!("{first} unter der hohen Mauer am See {n}"));
        }
        let r = arranged(sheet.read(0.0));
        let text: String = r.0.iter().collect();
        assert!(text.find("Hafen 9") < text.find("See 0"), "{text}");
    }

    #[test]
    fn three_columns_too() {
        let r = Sheet::new().column("a", 40.0, 0.0, 8).column("b", 250.0, 0.3, 8).column("c", 460.0, 0.0, 3).read(0.0);
        assert_eq!(names(&arranged(r)), format!("{} {} {}", run("a", 8), run("b", 8), run("c", 3)));
    }

    #[test]
    fn a_heading_across_divides_the_columns() {
        let r = Sheet::new()
            .line(100.0, 0.0, "Title of the whole page across both")
            .column("a", 40.0, 2.0, 6)
            .column("b", 260.0, 2.0, 6)
            .line(60.0, 9.0, "Middle heading that goes across both of the columns")
            .column("c", 40.0, 11.0, 5)
            .column("d", 260.0, 11.0, 5)
            .line(235.0, 18.0, "17")
            .read(0.0);
        let want = ["Title", &run("a", 6), &run("b", 6), "Middle", &run("c", 5), &run("d", 5), "17"].join(" ");
        assert_eq!(names(&arranged(r)), want);
    }

    /// What isn't in columns comes back letter by letter as it was.
    #[test]
    fn everything_else_stays_as_it_is() {
        let one = Sheet::new().column("a", 40.0, 0.0, 20);
        // Prices beside things.
        let mut prices = Sheet::new().line(40.0, 0.0, "Thing").line(300.0, 0.0, "Price");
        // Names and what belongs to them, of any length.
        let mut form = Sheet::new();
        // Whole sentences in the cells of a table, two lines in each.
        let mut cells = Sheet::new();
        for n in 0..8 {
            let row = n as f32;
            prices = prices.line(40.0, row + 1.0, &"Lantern of paper"[..8 + n]).line(300.0, row + 1.0, "1,250.00").line(400.0, row + 1.0, "17");
            form = form.line(40.0, row, &"Name of the street and town it is in"[..12 + n * 3]).line(300.0, row, &"Somewhere along the river, by the bridge"[..40 - n * 4]);
            for x in [40.0, 260.0] {
                cells = cells.line(x, row * 3.0, "a sentence that fills its cell here").line(x, row * 3.0 + 1.0, "and goes on in another line of it");
            }
        }
        // Numbers of the lines at the edge of a text.
        let mut numbered = Sheet::new().column("a", 80.0, 0.0, 12);
        for n in 0..12 {
            numbered = numbered.line(40.0, n as f32, &n.to_string());
        }
        // A table with a full line in each cell and nothing between its rows.
        let mut full = Sheet::new();
        for n in 0..9 {
            full = full.line(40.0, n as f32, &format!("Lantern {n} hangs beside the old gate")).line(260.0, n as f32, &format!("{} jars of oil for each of the days", 20 + n));
        }
        for (what, sheet) in [("one column", one), ("prices", prices), ("form", form), ("cells", cells), ("full cells", full), ("numbered", numbered)] {
            let r = sheet.read(0.0);
            let after = arranged(r.clone());
            assert!(r.0 == after.0 && r.1 == after.1, "{what}: {}", names(&after));
        }
    }

    /// A table under two columns stays in rows, and the columns above it don't mix.
    #[test]
    fn a_table_below_columns_keeps_its_rows() {
        let mut sheet = Sheet::new().column("a", 40.0, 0.0, 6).column("b", 260.0, 0.0, 6).line(60.0, 7.0, "Table of what each of the things costs across it");
        for n in 0..5 {
            sheet = sheet.line(40.0, 9.0 + n as f32, &format!("t{n} thing")).line(280.0, 9.0 + n as f32, &format!("p{n}"));
        }
        let want = format!("{} {} Table t0 p0 t1 p1 t2 p2 t3 p3 t4 p4", run("a", 6), run("b", 6));
        assert_eq!(names(&arranged(sheet.read(0.0))), want);
    }

    /// An engine that draws one line across both columns: it is cut at the gap.
    #[test]
    fn a_line_drawn_across_the_gap_is_cut() {
        let mut r = Sheet::new().column("a", 40.0, 0.0, 7).column("b", 260.0, 0.0, 7).read(0.0);
        // The end of the first line goes, and a space stands there.
        let at = r.0.iter().position(|c| *c == '\r').unwrap();
        r.0.splice(at..at + 2, [' ']);
        r.1.splice(at..at + 2, [[0.0; 4]]);
        assert_eq!(names(&arranged(r)), format!("{} {}", run("a", 7), run("b", 7)));
    }

    #[test]
    fn odd_pages_are_no_trouble() {
        for r in [(vec![], vec![]), (vec!['\r', '\n'], vec![[0.0; 4]; 2]), (vec!['a'; 5000], vec![[f32::NAN; 4]; 5000]), (vec!['a', '\n'].repeat(3000), vec![[1.0, 1.0, 2.0, 2.0], [0.0; 4]].repeat(3000))] {
            let len = r.0.len();
            assert_eq!(arrange(r).0.len(), len);
        }
    }
}
