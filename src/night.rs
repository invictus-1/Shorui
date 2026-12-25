//! Night reading: light text on dark paper. Photographs stay as they are, on the page and inside a scan.
//!
//! What is a photograph is told from a small picture of the page, always the same one, so all parts of a page
//! agree about it. Text and line art stand on bright paper, which shows between them nearly everywhere. In a
//! photograph there are whole patches without any, and they aren't plain like the fields of a drawing.

/// How high the small picture is, in dots.
pub const LOOK: i32 = 1024;
/// How wide a patch is, in dots of it.
const PATCH: usize = 8;

/// Flips each pixel's lightness between a dark paper and a light ink, keeping its colour, so text reads light on
/// dark and drawings stay recognisable. `at`: where these pixels are on the page, whose size is `page` in pixels and
/// `points` in points. `photos` are left alone, in points from the page's top left.
pub fn turn(rgba: &mut [u8], width: usize, at: [i32; 2], page: [i32; 2], points: [f32; 2], photos: &[[f32; 4]]) {
    let k = [page[0] as f32 / points[0].max(1.0), page[1] as f32 / points[1].max(1.0)];
    let photos: Vec<[i32; 4]> = photos
        .iter()
        .map(|r| [(r[0] * k[0]).round() as i32 - at[0], (r[1] * k[1]).round() as i32 - at[1], (r[2] * k[0]).round() as i32 - at[0], (r[3] * k[1]).round() as i32 - at[1]])
        .collect();
    for (y, row) in rgba.chunks_exact_mut(width * 4).enumerate() {
        let y = y as i32;
        let mut x = 0;
        let here: Vec<_> = photos.iter().filter(|r| r[1] <= y && y < r[3]).collect();
        while x < width as i32 {
            if let Some(r) = here.iter().find(|r| r[0] <= x && x < r[2]) {
                x = r[2];
                continue;
            }
            let end = here.iter().map(|r| r[0]).filter(|a| *a > x).min().unwrap_or(i32::MAX).min(width as i32);
            flip(&mut row[x as usize * 4..end as usize * 4]);
            x = end;
        }
    }
}

pub fn flip(rgba: &mut [u8]) {
    const PAPER: f32 = 22.0;
    const INK: f32 = 226.0;
    for px in rgba.chunks_exact_mut(4) {
        let (r, g, b) = (px[0] as f32, px[1] as f32, px[2] as f32);
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let shift = PAPER + (INK - PAPER) * (1.0 - l / 255.0) - l;
        px[0] = (r + shift).clamp(0.0, 255.0) as u8;
        px[1] = (g + shift).clamp(0.0, 255.0) as u8;
        px[2] = (b + shift).clamp(0.0, 255.0) as u8;
    }
}

/// The small picture, only how bright each dot is.
pub struct Look {
    pub wide: usize,
    pub high: usize,
    pub light: Vec<u8>,
}

/// Dots from, and up to.
type Area = [usize; 4];

impl Look {
    pub fn new(wide: usize, high: usize, rgb: impl Iterator<Item = [u8; 3]>) -> Self {
        let light = rgb.map(|[r, g, b]| ((2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b)) / 10_000) as u8).collect();
        Self { wide, high, light }
    }

    fn row(&self, y: usize, x0: usize, x1: usize) -> &[u8] {
        &self.light[y * self.wide + x0..y * self.wide + x1]
    }

    /// The brightness that most of an area has, within a little, and how much of it.
    fn usual(&self, a: Area) -> (usize, f32) {
        let mut n = [0u32; 256];
        for y in a[1]..a[3] {
            self.row(y, a[0], a[2]).iter().for_each(|l| n[usize::from(*l)] += 1);
        }
        let around = |m: usize| n[m.saturating_sub(16)..(m + 17).min(256)].iter().sum::<u32>();
        // Of equal ones the brightest: paper that is all white.
        let m = (0..256).max_by_key(|m| (around(*m), n[*m], *m)).unwrap_or(255);
        (m, around(m) as f32 / ((a[2] - a[0]) * (a[3] - a[1])).max(1) as f32)
    }

    /// For every patch of an area, whether it is one of a photograph; and how many there are across.
    fn patches(&self, a: Area, paper: usize) -> (Vec<bool>, usize) {
        let across = (a[2] - a[0]) / PATCH;
        let bright = paper.saturating_sub(24);
        let mut out = Vec::new();
        for py in 0..(a[3] - a[1]) / PATCH {
            for px in 0..across {
                let (mut clear, mut least, mut most) = (0, 255, 0);
                for y in 0..PATCH {
                    let x0 = a[0] + px * PATCH;
                    for l in self.row(a[1] + py * PATCH + y, x0, x0 + PATCH) {
                        clear += usize::from(usize::from(*l) >= bright);
                        (least, most) = (least.min(*l), most.max(*l));
                    }
                }
                out.push(clear < PATCH * PATCH / 10 && most - least >= 5);
            }
        }
        (out, across)
    }

    /// The photographs on a page. `pictures`: where the page has pictures, in dots; one may be a scan of all of it.
    fn photos(&self, pictures: &[Area]) -> Vec<Area> {
        let mut out = Vec::new();
        for &a in pictures {
            // Letters and signs made of pictures.
            if a[2] < a[0] + PATCH * 5 || a[3] < a[1] + PATCH * 5 {
                continue;
            }
            let whole = (a[2] - a[0]) * (a[3] - a[1]) * 5 > self.wide * self.high * 4;
            let (paper, share) = self.usual(a);
            if paper < 160 || share < if whole { 0.2 } else { 0.35 } {
                // No paper anywhere. What is dark as it is would shine if it was turned.
                out.extend(self.trimmed(a));
                continue;
            }
            let (patches, across) = self.patches(a, paper);
            let share = patches.iter().filter(|p| **p).count() as f32 / patches.len().max(1) as f32;
            if share > if whole { 0.4 } else { 0.2 } {
                out.extend(self.trimmed(a));
            } else if whole {
                out.extend(groups(&patches, across).into_iter().map(|g| {
                    let r = [a[0] + g[0] * PATCH, a[1] + g[1] * PATCH, a[0] + g[2] * PATCH, a[1] + g[3] * PATCH];
                    self.fitted(r, a, paper.saturating_sub(24))
                }));
            }
        }
        out
    }

    /// Without white edges: what a picture was cut to isn't told, and paper around it should be dark.
    fn trimmed(&self, mut a: Area) -> Option<Area> {
        let white = |r: Area| (r[1]..r[3]).all(|y| self.row(y, r[0], r[2]).iter().all(|l| *l >= 254));
        while a[1] < a[3] && white([a[0], a[1], a[2], a[1] + 1]) {
            a[1] += 1;
        }
        while a[1] < a[3] && white([a[0], a[3] - 1, a[2], a[3]]) {
            a[3] -= 1;
        }
        while a[0] < a[2] && white([a[0], a[1], a[0] + 1, a[3]]) {
            a[0] += 1;
        }
        while a[0] < a[2] && white([a[2] - 1, a[1], a[2], a[3]]) {
            a[2] -= 1;
        }
        (a[1] < a[3] && a[0] < a[2]).then_some(a)
    }

    /// The edges of a photograph in a scan lie somewhere in the patches around it.
    fn fitted(&self, mut r: Area, within: Area, bright: usize) -> Area {
        let covered = |r: Area| {
            let all = (r[2] - r[0]) * (r[3] - r[1]);
            let clear: usize = (r[1]..r[3]).map(|y| self.row(y, r[0], r[2]).iter().filter(|l| usize::from(**l) >= bright).count()).sum();
            clear * 2 < all
        };
        for _ in 0..PATCH {
            if r[0] > within[0] && covered([r[0] - 1, r[1], r[0], r[3]]) {
                r[0] -= 1;
            }
            if r[1] > within[1] && covered([r[0], r[1] - 1, r[2], r[1]]) {
                r[1] -= 1;
            }
            if r[2] < within[2] && covered([r[2], r[1], r[2] + 1, r[3]]) {
                r[2] += 1;
            }
            if r[3] < within[3] && covered([r[0], r[3], r[2], r[3] + 1]) {
                r[3] += 1;
            }
        }
        r
    }

    /// The same in points, for `pictures` in points.
    pub fn photos_in(&self, pictures: &[[f32; 4]], points: [f32; 2]) -> Vec<[f32; 4]> {
        let k = [self.wide as f32 / points[0].max(1.0), self.high as f32 / points[1].max(1.0)];
        let dots = |r: &[f32; 4]| {
            let to = |v: f32, k: f32, most: usize| (v * k).round().clamp(0.0, most as f32) as usize;
            [to(r[0], k[0], self.wide), to(r[1], k[1], self.high), to(r[2], k[0], self.wide), to(r[3], k[1], self.high)]
        };
        let pictures: Vec<_> = pictures.iter().map(dots).collect();
        let back = |a: Area| [a[0] as f32 / k[0], a[1] as f32 / k[1], a[2] as f32 / k[0], a[3] as f32 / k[1]];
        self.photos(&pictures).into_iter().map(back).collect()
    }
}

/// Patches that lie together, as the box around them, if they fill it.
fn groups(patches: &[bool], across: usize) -> Vec<Area> {
    let mut left = patches.to_vec();
    let down = patches.len() / across.max(1);
    let mut out = Vec::new();
    for start in 0..left.len() {
        if !std::mem::take(&mut left[start]) {
            continue;
        }
        let (mut todo, mut r, mut n) = (vec![start], [usize::MAX, usize::MAX, 0, 0], 0);
        while let Some(i) = todo.pop() {
            let (x, y) = (i % across, i / across);
            n += 1;
            r = [r[0].min(x), r[1].min(y), r[2].max(x + 1), r[3].max(y + 1)];
            // Over a gap of one, too.
            for ny in y.saturating_sub(2)..(y + 3).min(down) {
                for nx in x.saturating_sub(2)..(x + 3).min(across) {
                    if std::mem::take(&mut left[ny * across + nx]) {
                        todo.push(ny * across + nx);
                    }
                }
            }
        }
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        if w >= 6 && h >= 6 && n * 2 > w * h {
            out.push(r);
        }
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const W: usize = 700;
    const H: usize = 1000;

    /// Paper with lines of text: strokes of ink with gaps between them.
    fn text(x: usize, y: usize, paper: u8) -> u8 {
        if y % 14 < 8 && x % 5 < 2 && x % 40 < 33 && x > 50 && x < W - 50 { paper / 5 } else { paper - (x * 7 + y * 3) as u8 % 4 }
    }

    /// Hills under a sky, all in greys that change slowly.
    pub fn hills(x: usize, y: usize) -> u8 {
        let s = ((x as f32 / 23.0).sin() + (y as f32 / 31.0).cos()) * 30.0;
        (110.0 + s + ((x * 13 + y * 7) % 11) as f32) as u8
    }

    fn look(f: impl Fn(usize, usize) -> u8) -> Look {
        Look { wide: W, high: H, light: (0..W * H).map(|i| f(i % W, i / W)).collect() }
    }

    const ALL: Area = [0, 0, W, H];

    #[test]
    fn text_and_drawings_are_turned() {
        // A scan, white and yellowed, with a shadow along one side.
        assert!(look(|x, y| text(x, y, 255)).photos(&[ALL]).is_empty());
        assert!(look(|x, y| text(x, y, 205)).photos(&[ALL, [100, 100, 400, 400]]).is_empty());
        assert!(look(|x, y| text(x, y, 235) - ((60usize.saturating_sub(x)) as u8).min(40)).photos(&[ALL]).is_empty());
        // Bars of plain colour, and lines.
        let bars = |x: usize, y: usize| if y > 300 && y < 600 && x % 80 < 50 { 120 } else if y == 600 { 0 } else { 255 };
        assert!(look(bars).photos(&[[60, 250, 640, 700]]).is_empty());
    }

    #[test]
    fn photographs_stay() {
        let p = [100, 200, 500, 500];
        let inside = |x: usize, y: usize| x >= p[0] && x < p[2] && y >= p[1] && y < p[3];
        // With a bright sky over the upper half.
        let page = look(|x, y| if !inside(x, y) { text(x, y, 255) } else if y < 330 { 252 - (y % 3) as u8 } else { hills(x, y) });
        assert_eq!(page.photos(&[[100, 200, 500, 500]]), [p]);
        // The picture is larger than what is seen of it.
        let page = look(|x, y| if inside(x, y) { hills(x, y) } else { 255 });
        assert_eq!(page.photos(&[[60, 150, 540, 560]]), [p]);
        // A dark one with little in it.
        let page = look(|x, y| if inside(x, y) { 12 } else { 255 });
        assert_eq!(page.photos(&[p]), [p]);
        // A page that is one photograph.
        assert_eq!(look(hills).photos(&[ALL]), [ALL]);
    }

    #[test]
    fn a_photograph_in_a_scan_is_found() {
        let p = [103, 206, 509, 497];
        let page = look(|x, y| if x >= p[0] && x < p[2] && y >= p[1] && y < p[3] { hills(x, y) } else { text(x, y, 230) });
        let got = page.photos(&[ALL]);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].iter().zip(p).all(|(a, b)| a.abs_diff(b) <= 2), "{got:?}");
    }

    /// A page drawn in parts is the same as in one piece.
    #[test]
    fn only_what_is_no_photograph_is_turned() {
        let photos = [[10.0, 5.0, 20.0, 15.0], [18.0, 10.0, 30.0, 12.0]];
        let mut whole = vec![255; 80 * 60 * 4];
        turn(&mut whole, 80, [0, 0], [80, 60], [40.0, 30.0], &photos);
        let at = |x: usize, y: usize| whole[(y * 80 + x) * 4];
        assert_eq!((at(0, 0), at(20, 10), at(19, 10), at(39, 29), at(40, 29), at(50, 22), at(60, 22), at(79, 59)), (22, 255, 22, 255, 22, 255, 22, 22));
        let mut part = vec![255; 30 * 20 * 4];
        turn(&mut part, 30, [25, 15], [80, 60], [40.0, 30.0], &photos);
        for y in 0..20 {
            assert!(part[y * 120..(y + 1) * 120] == whole[((y + 15) * 80 + 25) * 4..((y + 15) * 80 + 55) * 4]);
        }
    }
}
