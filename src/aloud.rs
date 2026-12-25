//! Reading aloud with the voices Windows has: a text cut into sentences, and who reads them one after the other.
//! What it looks like is in app/aloud_bar.rs for PDFs and in ui/aloud.js for books.
//!
//! In tests and self-tests nobody speaks: `speaker` gives a stand-in then.

use std::sync::Arc;

/// One sentence: which letters it has (`to` isn't one of them any more), and what is said.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub from: usize,
    pub to: usize,
    pub text: String,
}

/// Longer ones are cut. A table without a full stop would be one endless sentence.
const LONGEST: usize = 600;

fn cjk(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

/// Where a word is parted at the end of a line. Pdfium has its own letters for it.
fn hidden(c: char) -> bool {
    matches!(c, '\u{2}' | '\u{ad}' | '\u{fffe}' | '\u{ffff}' | '\u{200b}' | '\u{feff}')
}

/// Words that end with a full stop inside a sentence.
const SHORT: [&str; 44] = [
    "mr", "mrs", "ms", "dr", "prof", "st", "jr", "sr", "vs", "fig", "figs", "no", "vol", "pp", "ed", "eds", "cf", "e.g", "i.e", "al", "ca", "approx", "z.b", "bzw", "nr", "abb", "bd", "hrsg", "vgl", "usw", "d.h",
    "u.a", "s.o", "str", "sog", "sra", "srta", "ud", "núm", "pág", "г", "т.е", "т.д", "стр",
];

/// Whether the full stop at `i` belongs to the word before it.
fn abbreviation(chars: &[char], i: usize) -> bool {
    let start = chars[..i].iter().rposition(|c| !c.is_alphanumeric() && *c != '.').map_or(0, |p| p + 1);
    let word: String = chars[start..i].iter().collect::<String>().to_lowercase();
    let number = !word.is_empty() && word.len() <= 2 && word.bytes().all(|b| b.is_ascii_digit());
    // One letter: a first name.
    let letter = word.chars().count() == 1 && word.chars().all(char::is_alphabetic) && chars[start].is_uppercase();
    number || letter || SHORT.contains(&word.as_str())
}

/// The sentences of a text. `breaks(i)`: a new paragraph, heading or cell starts at letter `i`, whatever stands
/// before it.
pub fn sentences(chars: &[char], breaks: impl Fn(usize) -> bool) -> Vec<Line> {
    let n = chars.len();
    let (mut out, mut start, mut i) = (Vec::new(), 0, 0);
    let mut push = |from: usize, to: usize| {
        let trim = |c: &char| c.is_whitespace() || c.is_control() || hidden(*c);
        let Some(a) = chars[from..to].iter().position(|c| !trim(c)) else { return };
        let b = chars[from..to].iter().rposition(|c| !trim(c)).map_or(a, |b| b + 1);
        let text = spoken(&chars[from + a..from + b]);
        if text.chars().any(char::is_alphanumeric) {
            out.push(Line { from: from + a, to: from + b, text });
        }
    };
    while i < n {
        if i > start && breaks(i) {
            push(start, i);
            start = i;
        }
        let c = chars[i];
        i += 1;
        let wide = matches!(c, '。' | '！' | '？' | '｡');
        if wide || matches!(c, '.' | '!' | '?' | '…') {
            let mut end = i;
            while end < n && !breaks(end) && matches!(chars[end], '.' | '!' | '?' | '…' | '。' | '！' | '？' | '"' | '\'' | '”' | '’' | '»' | ')' | ']' | '」' | '』' | '）' | '】') {
                end += 1;
            }
            let next = chars[end..].iter().find(|c| !c.is_whitespace() && !hidden(**c));
            let gap = end >= n || chars[end].is_whitespace() || cjk(chars[end]);
            let goes_on = next.is_some_and(|c| c.is_lowercase()) || (c == '.' && end == i && abbreviation(chars, i - 1));
            // 「そう。」と言った goes on after the quotation.
            let said = wide && end > i && matches!(chars[end - 1], '」' | '』' | '）') && next.is_some_and(|c| matches!(c, 'と' | 'っ' | 'な'));
            if if wide { !said } else { gap && !goes_on } {
                push(start, end);
                start = end;
            }
            i = end;
        } else if i - start >= LONGEST {
            // At the last gap or comma.
            let gap = chars[start..i].iter().rposition(|c| c.is_whitespace() || matches!(c, ',' | ';' | '、' | '，')).filter(|g| *g > LONGEST / 2);
            let end = gap.map_or(i, |g| start + g + 1);
            push(start, end);
            start = end;
        }
    }
    push(start, n);
    out
}

/// The letters as they are said: words parted at the end of a line are whole again, a new line is a space.
fn spoken(chars: &[char]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if hidden(c) {
            while i < chars.len() && (chars[i] == '\r' || chars[i] == '\n') {
                i += 1;
            }
        } else if c.is_whitespace() || c.is_control() {
            let last = out.chars().next_back();
            let next = chars[i..].iter().find(|c| !c.is_whitespace() && !c.is_control());
            // Japanese and Chinese lines go on without a gap.
            if last.is_some_and(|l| l != ' ') && !(last.is_some_and(cjk) && next.copied().is_some_and(cjk)) {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The sentences of a PDF page, whose paragraphs are known only by the gaps between their lines.
pub fn page_sentences(chars: &[char], boxes: &[[f32; 4]]) -> Vec<Line> {
    // Every line: its first letter, its upper and lower edge.
    let mut lines: Vec<(usize, f32, f32)> = Vec::new();
    let mut fresh = true;
    for (i, (c, b)) in chars.iter().zip(boxes).enumerate() {
        if *c == '\n' || *c == '\r' {
            fresh = true;
        } else if !c.is_whitespace() && b[3] > b[1] {
            match lines.last_mut().filter(|_| !fresh) {
                Some(l) => (l.1, l.2) = (l.1.min(b[1]), l.2.max(b[3])),
                None => lines.push((i, b[1], b[3])),
            }
            fresh = false;
        }
    }
    let mut gaps: Vec<f32> = lines.windows(2).map(|w| w[1].1 - w[0].2).filter(|g| *g > 0.0).collect();
    gaps.sort_by(f32::total_cmp);
    let usual = gaps.get(gaps.len() / 2).copied().unwrap_or(0.0);
    let breaks: std::collections::HashSet<usize> = lines
        .windows(2)
        .filter(|w| {
            let (a, b) = (w[0].2 - w[0].1, w[1].2 - w[1].1);
            let gap = w[1].1 - w[0].2;
            gap > (usual * 1.6).max(a.max(b) * 0.6) || a.max(b) > a.min(b) * 1.7
        })
        .map(|w| w[1].0)
        .collect();
    sentences(chars, |i| breaks.contains(&i))
}

/// Small words that only one language has so often.
const WORDS: [(&str, &[&str]); 7] = [
    ("en", &["the", "and", "of", "to", "is", "that", "it", "was", "with", "for", "are", "this"]),
    ("de", &["der", "die", "das", "und", "ist", "nicht", "ein", "eine", "zu", "den", "mit", "auf"]),
    ("es", &["el", "los", "las", "y", "que", "es", "una", "por", "con", "para", "del", "se"]),
    ("fr", &["le", "les", "et", "des", "est", "une", "que", "dans", "pour", "qui", "du", "pas"]),
    ("it", &["il", "gli", "e", "che", "di", "una", "per", "non", "sono", "della", "con", "è"]),
    ("pt", &["o", "os", "e", "que", "uma", "para", "não", "com", "do", "da", "em", "um"]),
    ("nl", &["het", "een", "en", "van", "de", "niet", "dat", "zijn", "op", "voor", "met", "ik"]),
];

/// The language of a text by its letters, and by its small words where many share them. None: can't be told.
pub fn language(chars: &[char]) -> Option<&'static str> {
    let (mut kana, mut han, mut hangul, mut russian, mut ukrainian, mut greek, mut latin) = (0, 0, 0, 0, 0, 0, 0);
    for c in chars.iter().take(20_000) {
        match c {
            '\u{3041}'..='\u{30fe}' => kana += 1,
            '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' => han += 1,
            '\u{ac00}'..='\u{d7a3}' => hangul += 1,
            'і' | 'ї' | 'є' | 'І' | 'Ї' | 'Є' => ukrainian += 1,
            '\u{400}'..='\u{4ff}' => russian += 1,
            '\u{370}'..='\u{3ff}' => greek += 1,
            c if c.is_alphabetic() => latin += 1,
            _ => {}
        }
    }
    let east = (kana + han) * 3; // One such letter says as much as a few of ours.
    let most = [east, hangul * 2, russian + ukrainian, greek, latin].into_iter().max().filter(|m| *m > 0)?;
    if most == east {
        return Some(if kana * 12 > han { "ja" } else { "zh" });
    }
    if most == hangul * 2 {
        return Some("ko");
    }
    if most == russian + ukrainian {
        return Some(if ukrainian * 25 > russian { "uk" } else { "ru" });
    }
    if most == greek {
        return Some("el");
    }
    let text: String = chars.iter().take(20_000).collect::<String>().to_lowercase();
    let mut found = [0; WORDS.len()];
    for word in text.split(|c: char| !c.is_alphabetic()) {
        for (n, (_, words)) in found.iter_mut().zip(WORDS) {
            *n += usize::from(words.contains(&word));
        }
    }
    let best = (0..WORDS.len()).max_by_key(|i| (found[*i], WORDS.len() - i))?;
    let second = found.iter().enumerate().filter(|(i, _)| *i != best).map(|(_, n)| *n).max().unwrap_or(0);
    (found[best] >= 2 && found[best] > second).then_some(WORDS[best].0)
}

/// "de" of "de-AT".
pub fn base(tag: &str) -> &str {
    tag.split(['-', '_']).next().unwrap_or(tag)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Voice {
    pub name: String,
    /// Such as "de-DE".
    pub lang: String,
    /// The one chosen in Windows.
    pub usual: bool,
}

/// Who says it.
pub trait Speaker {
    fn voices(&mut self) -> Vec<Voice>;
    /// Says this at once, instead of what it says now. `next` most likely comes after it.
    fn say(&mut self, n: u64, text: &str, next: Option<&str>, voice: Option<&str>, speed: f32);
    fn pause(&mut self);
    fn resume(&mut self);
    fn stop(&mut self);
    /// The sentences that are over, by the number they got, and whether they could be said.
    fn heard(&mut self) -> Vec<(u64, bool)>;
}

pub const SPEEDS: [f32; 11] = [0.5, 0.7, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Stopped,
    Playing,
    Paused,
}

/// What came of a step, for whoever shows the text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    /// Another sentence.
    Moved,
    /// Past the last one, or before the first: more text, please.
    End,
    Before,
    /// Windows couldn't say it.
    Failed,
}

/// Goes from sentence to sentence.
pub struct Reader {
    speaker: Box<dyn Speaker>,
    pub voices: Vec<Voice>,
    pub lines: Arc<Vec<Line>>,
    pub at: usize,
    pub state: State,
    /// Of the text, "" if it can't be told.
    pub lang: String,
    pub speed: f32,
    n: u64,
}

impl Reader {
    pub fn new(mut speaker: Box<dyn Speaker>, speed: f32) -> Self {
        let voices = speaker.voices();
        Self { speaker, voices, lines: Default::default(), at: 0, state: State::Stopped, lang: String::new(), speed, n: 0 }
    }

    /// The voices for the text's language, or all when that isn't known.
    pub fn fitting(&self) -> Vec<&Voice> {
        self.voices.iter().filter(|v| self.lang.is_empty() || base(&v.lang).eq_ignore_ascii_case(base(&self.lang))).collect()
    }

    /// The one that reads: `chosen` if it can, or Windows' own.
    pub fn voice(&self, chosen: Option<&str>) -> Option<&Voice> {
        let all = self.fitting();
        let by = |f: &dyn Fn(&Voice) -> bool| all.iter().copied().find(|v| f(v));
        by(&|v| Some(v.name.as_str()) == chosen).or_else(|| by(&|v| v.usual)).or_else(|| by(&|v| v.lang.eq_ignore_ascii_case(&self.lang))).or_else(|| all.first().copied())
    }

    /// Reads this text from a sentence on. False: it has none, or there is no voice for it.
    pub fn read(&mut self, lines: Vec<Line>, at: usize, chosen: Option<&str>) -> bool {
        self.lines = Arc::new(lines);
        self.at = at.min(self.lines.len().saturating_sub(1));
        self.play(chosen)
    }

    /// The sentence it is at, from its beginning.
    pub fn play(&mut self, chosen: Option<&str>) -> bool {
        let voice = self.voice(chosen).map(|v| v.name.clone());
        let (Some(line), Some(voice)) = (self.lines.get(self.at), voice) else {
            self.stop();
            return false;
        };
        self.n += 1;
        self.speaker.say(self.n, &line.text, self.lines.get(self.at + 1).map(|l| l.text.as_str()), Some(&voice), self.speed);
        self.state = State::Playing;
        true
    }

    pub fn pause(&mut self) {
        if self.state == State::Playing {
            self.speaker.pause();
            self.state = State::Paused;
        }
    }

    pub fn resume(&mut self, chosen: Option<&str>) {
        match self.state {
            State::Paused => {
                self.speaker.resume();
                self.state = State::Playing;
            }
            State::Stopped => {
                self.play(chosen);
            }
            State::Playing => {}
        }
    }

    pub fn stop(&mut self) {
        // What was still on its way counts no more.
        self.n += 1;
        self.speaker.stop();
        self.state = State::Stopped;
    }

    /// The next sentence, or the one before. A paused one stays quiet and is read from its beginning later.
    pub fn step(&mut self, by: i32, chosen: Option<&str>) -> Turn {
        let to = self.at as i64 + i64::from(by);
        if to < 0 {
            return Turn::Before;
        }
        if to as usize >= self.lines.len() {
            return Turn::End;
        }
        self.at = to as usize;
        if self.state == State::Playing {
            self.play(chosen);
        } else {
            self.stop();
        }
        Turn::Moved
    }

    /// Another voice or speed: the sentence begins again with it.
    pub fn changed(&mut self, chosen: Option<&str>) {
        match self.state {
            State::Playing => {
                self.play(chosen);
            }
            State::Paused => self.stop(),
            State::Stopped => {}
        }
    }

    /// What happened since the last time.
    pub fn poll(&mut self, chosen: Option<&str>) -> Option<Turn> {
        let (_, well) = self.speaker.heard().into_iter().find(|(n, _)| *n == self.n)?;
        if self.state != State::Playing {
            return None;
        }
        if !well {
            self.stop();
            return Some(Turn::Failed);
        }
        Some(self.step(1, chosen))
    }
}

/// A language's own name for itself: "Deutsch".
pub fn name_of(lang: &str) -> String {
    let own = windows::Globalization::Language::CreateLanguage(&windows::core::HSTRING::from(lang)).and_then(|l| l.NativeName());
    own.map_or_else(|_| lang.into(), |n| n.to_string())
}

/// Windows' voices, or nobody in a test. `wake` is called when a sentence is over.
pub fn speaker(wake: impl Fn() + Send + Sync + 'static) -> Box<dyn Speaker> {
    if cfg!(test) || std::env::var_os("SHORUI_SELFTEST").is_some() {
        let who = nobody::Nobody::default();
        if std::env::var_os("SHORUI_SELFTEST_BARS").is_some() {
            // For looking at the bar as it is with voices.
            who.0.lock().unwrap().voices = vec![Voice { name: "Stand-in".into(), lang: "en-US".into(), usual: true }];
        }
        return Box::new(who);
    }
    Box::new(real::Windows::new(wake))
}

/// The stand-in: notes what it was told, and is never heard.
pub mod nobody {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct Notes {
        /// What was said: number, words, voice and speed.
        pub said: Vec<(u64, String, String, f32)>,
        pub next: Option<String>,
        /// "pause", "resume", "stop".
        pub told: Vec<&'static str>,
        pub over: Vec<(u64, bool)>,
        pub voices: Vec<Voice>,
    }

    #[derive(Default, Clone)]
    pub struct Nobody(pub Arc<Mutex<Notes>>);

    impl Speaker for Nobody {
        fn voices(&mut self) -> Vec<Voice> {
            self.0.lock().unwrap().voices.clone()
        }
        fn say(&mut self, n: u64, text: &str, next: Option<&str>, voice: Option<&str>, speed: f32) {
            let mut s = self.0.lock().unwrap();
            s.said.push((n, text.into(), voice.unwrap_or_default().into(), speed));
            s.next = next.map(Into::into);
        }
        fn pause(&mut self) {
            self.0.lock().unwrap().told.push("pause");
        }
        fn resume(&mut self) {
            self.0.lock().unwrap().told.push("resume");
        }
        fn stop(&mut self) {
            self.0.lock().unwrap().told.push("stop");
        }
        fn heard(&mut self) -> Vec<(u64, bool)> {
            std::mem::take(&mut self.0.lock().unwrap().over)
        }
    }
}

/// Windows' own voices, on a thread of their own: making the sound of a long sentence takes a moment.
mod real {
    use super::*;
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, Sender, channel},
    };
    use windows::{
        Foundation::TypedEventHandler,
        Media::{Core::MediaSource, Playback::*, SpeechSynthesis::*},
        core::{HSTRING, Result},
    };

    enum Cmd {
        Say { n: u64, what: What, next: Option<What> },
        Pause,
        Resume,
        Stop,
    }

    #[derive(Clone, PartialEq)]
    struct What {
        text: String,
        voice: Option<String>,
        speed: f32,
    }

    pub struct Windows {
        cmds: Sender<Cmd>,
        over: Receiver<(u64, bool)>,
    }

    impl Windows {
        pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
            let (cmds, rx) = channel();
            let (tx, over) = channel();
            let tell: Tell = Arc::new(move |n, well| {
                let _ = tx.send((n, well));
                wake();
            });
            let _ = std::thread::Builder::new().name("voice".into()).spawn(move || work(&rx, &tell));
            Self { cmds, over }
        }
    }

    impl Speaker for Windows {
        fn voices(&mut self) -> Vec<Voice> {
            voices()
        }
        fn say(&mut self, n: u64, text: &str, next: Option<&str>, voice: Option<&str>, speed: f32) {
            let what = |text: &str| What { text: text.into(), voice: voice.map(Into::into), speed };
            let _ = self.cmds.send(Cmd::Say { n, what: what(text), next: next.map(what) });
        }
        fn pause(&mut self) {
            let _ = self.cmds.send(Cmd::Pause);
        }
        fn resume(&mut self) {
            let _ = self.cmds.send(Cmd::Resume);
        }
        fn stop(&mut self) {
            let _ = self.cmds.send(Cmd::Stop);
        }
        fn heard(&mut self) -> Vec<(u64, bool)> {
            self.over.try_iter().collect()
        }
    }

    pub(super) fn voices() -> Vec<Voice> {
        let all = || -> Result<Vec<Voice>> {
            let usual = SpeechSynthesizer::DefaultVoice().and_then(|v| v.Id()).unwrap_or_default();
            let all = SpeechSynthesizer::AllVoices()?;
            all.into_iter().map(|v| Ok(Voice { name: v.DisplayName()?.to_string(), lang: v.Language()?.to_string(), usual: v.Id()? == usual })).collect()
        };
        all().unwrap_or_default()
    }

    type Tell = Arc<dyn Fn(u64, bool) + Send + Sync>;

    /// A sentence ready to be heard. Each has a player of its own: the end of one can't be taken for another's.
    struct Sound {
        player: MediaPlayer,
        n: Arc<AtomicU64>,
    }

    impl Drop for Sound {
        fn drop(&mut self) {
            let _ = self.player.Close();
        }
    }

    impl Sound {
        fn new(stream: &SpeechSynthesisStream, tell: &Tell) -> Result<Self> {
            let player = MediaPlayer::new()?;
            let n = Arc::new(AtomicU64::new(0));
            // The media keys and Windows' own player stay with the music.
            player.CommandManager()?.SetIsEnabled(false)?;
            player.SetAutoPlay(false)?;
            player.SetAudioCategory(MediaPlayerAudioCategory::Speech)?;
            let (a, b, tell_end, tell_bad) = (n.clone(), n.clone(), tell.clone(), tell.clone());
            player.MediaEnded(&TypedEventHandler::new(move |_, _| {
                tell_end(a.load(Ordering::Relaxed), true);
                Ok(())
            }))?;
            player.MediaFailed(&TypedEventHandler::new(move |_, _| {
                tell_bad(b.load(Ordering::Relaxed), false);
                Ok(())
            }))?;
            player.SetSource(&MediaSource::CreateFromStream(stream, &stream.ContentType()?)?)?;
            Ok(Self { player, n })
        }
    }

    /// The sound of a sentence. Nothing is heard yet.
    pub(super) fn sound(synth: &SpeechSynthesizer, text: &str, voice: Option<&str>, speed: f32) -> Result<SpeechSynthesisStream> {
        if let Some(v) = voice.and_then(|name| SpeechSynthesizer::AllVoices().ok()?.into_iter().find(|v| v.DisplayName().is_ok_and(|n| n == name))) {
            synth.SetVoice(&v)?;
        }
        synth.Options()?.SetSpeakingRate(f64::from(speed))?;
        synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.join()
    }

    fn work(cmds: &Receiver<Cmd>, tell: &Tell) {
        let mut synth = None;
        let mut now: Option<Sound> = None;
        let mut ready: Option<(What, Sound)> = None;
        let make = |synth: &mut Option<SpeechSynthesizer>, w: &What| -> Result<Sound> {
            if synth.is_none() {
                *synth = Some(SpeechSynthesizer::new()?);
            }
            Sound::new(&sound(synth.as_ref().expect("just made"), &w.text, w.voice.as_deref(), w.speed)?, tell)
        };
        let mut wait = None;
        while let Some(cmd) = wait.take().or_else(|| cmds.recv().ok()) {
            match cmd {
                Cmd::Say { n, what, next } => {
                    now = None;
                    let sound = match ready.take().filter(|r| r.0 == what) {
                        Some((_, s)) => Ok(s),
                        None => make(&mut synth, &what),
                    };
                    // Someone who presses "next" quickly hears only the last.
                    wait = cmds.try_recv().ok();
                    if matches!(wait, Some(Cmd::Say { .. } | Cmd::Stop)) {
                        continue;
                    }
                    match sound.and_then(|s| {
                        s.n.store(n, Ordering::Relaxed);
                        s.player.Play()?;
                        Ok(s)
                    }) {
                        Ok(s) => now = Some(s),
                        Err(_) => tell(n, false),
                    }
                    if wait.is_none() {
                        ready = next.and_then(|w| Some((w.clone(), make(&mut synth, &w).ok()?)));
                    }
                }
                Cmd::Pause => {
                    let _ = now.as_ref().map(|s| s.player.Pause());
                }
                Cmd::Resume => {
                    let _ = now.as_ref().map(|s| s.player.Play());
                }
                Cmd::Stop => (now, ready) = (None, None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let all = sentences(&chars, |i| i > 1 && chars[i - 1] == '\n' && chars[i - 2] == '\n');
        for l in &all {
            assert!(l.from < l.to && !chars[l.from].is_whitespace() && !chars[l.to - 1].is_whitespace());
        }
        assert!(all.windows(2).all(|w| w[0].to <= w[1].from));
        all.into_iter().map(|l| l.text).collect()
    }

    #[test]
    fn a_text_becomes_sentences() {
        assert_eq!(cut("One day. \"Is it?\" she asked. Yes!  It was 3.5 km (or so.) Then"), ["One day.", "\"Is it?\" she asked.", "Yes!", "It was 3.5 km (or so.)", "Then"]);
        assert_eq!(cut("Dr. Weber met J. S. Bach on 3. Mai, e.g. at www.x.org today. Fine."), ["Dr. Weber met J. S. Bach on 3. Mai, e.g. at www.x.org today.", "Fine."]);
        // Lines of a PDF, a word parted at the end of one, and a heading without a full stop.
        assert_eq!(cut("Chapter one\n\nIt was a won\u{fffe}\r\nderful\r\nday. So."), ["Chapter one", "It was a wonderful day.", "So."]);
        assert_eq!(cut("吾輩は猫\nである。名前は「まだ。」と言った。無い！\n本当"), ["吾輩は猫である。", "名前は「まだ。」と言った。", "無い！", "本当"]);
        assert_eq!(cut("...\n\n* * *\n\n—"), [""; 0]);
        assert_eq!(cut(""), [""; 0]);
        let long = cut(&"word and, ".repeat(500));
        assert!(long.len() > 7 && long.iter().all(|l| l.len() <= LONGEST && l.ends_with("and,")), "{}", long.len());
        assert!(cut(&"x".repeat(5000)).iter().all(|l| l.len() <= LONGEST));
    }

    /// Lines 14 apart with letters 10 high; the heading stands alone.
    #[test]
    fn a_page_has_paragraphs() {
        let (mut chars, mut boxes) = (Vec::new(), Vec::new());
        for (y, h, text) in [(50.0, 20.0, "The Lamp"), (100.0, 10.0, "It was"), (114.0, 10.0, "green"), (128.0, 10.0, "all over"), (160.0, 10.0, "A new one"), (174.0, 10.0, "begins")] {
            for (i, c) in text.chars().enumerate() {
                chars.push(c);
                boxes.push([i as f32 * 6.0, y, i as f32 * 6.0 + 5.0, y + h]);
            }
            chars.extend(['\r', '\n']);
            boxes.extend([[0.0; 4]; 2]);
        }
        let all: Vec<_> = page_sentences(&chars, &boxes).into_iter().map(|l| l.text).collect();
        assert_eq!(all, ["The Lamp", "It was green all over", "A new one begins"]);
        assert!(page_sentences(&[], &[]).is_empty());
    }

    #[test]
    fn the_language_is_told() {
        let is = |t: &str| language(&t.chars().collect::<Vec<_>>());
        assert_eq!(is("The lamp was on the table and it was green."), Some("en"));
        assert_eq!(is("Die Lampe stand auf dem Tisch und war nicht grün."), Some("de"));
        assert_eq!(is("La lámpara que se ve es una de las que hay por la casa."), Some("es"));
        assert_eq!(is("吾輩は猫である。名前はまだ無い。"), Some("ja"));
        assert_eq!(is("我是猫，还没有名字。"), Some("zh"));
        assert_eq!(is("나는 고양이로소이다. 이름은 아직 없다."), Some("ko"));
        assert_eq!(is("Я кот. Имени у меня пока нет."), Some("ru"));
        assert_eq!((is("Lorem ipsum dolor"), is("123 – 456"), is("")), (None, None, None));
    }

    fn voices() -> Vec<Voice> {
        [("Anna", "de-DE", false), ("Ben", "en-GB", false), ("Cara", "en-US", true), ("Dora", "en-US", false)].map(|(n, l, usual)| Voice { name: n.into(), lang: l.into(), usual }).into()
    }

    fn reader(lang: &str) -> (Reader, nobody::Nobody) {
        let who = nobody::Nobody::default();
        who.0.lock().unwrap().voices = voices();
        let mut r = Reader::new(Box::new(who.clone()), 1.0);
        r.lang = lang.into();
        (r, who)
    }

    fn lines() -> Vec<Line> {
        sentences(&"One. Two. Three.".chars().collect::<Vec<_>>(), |_| false)
    }

    /// The last thing that was said is over.
    fn over(who: &nobody::Nobody, well: bool) {
        let mut s = who.0.lock().unwrap();
        let n = s.said.last().unwrap().0;
        s.over.push((n, well));
    }

    #[test]
    fn it_reads_from_sentence_to_sentence() {
        let (mut r, who) = reader("en-US");
        assert!(r.read(lines(), 0, None));
        assert_eq!(r.poll(None), None);
        assert_eq!(who.0.lock().unwrap().next.as_deref(), Some("Two."));
        over(&who, true);
        assert_eq!((r.poll(None), r.at), (Some(Turn::Moved), 1));
        // Paused, nothing goes on, and "next" stays quiet.
        r.pause();
        over(&who, true);
        assert_eq!((r.poll(None), r.at, r.state), (None, 1, State::Paused));
        assert_eq!(r.step(1, None), Turn::Moved);
        assert_eq!((r.state, who.0.lock().unwrap().said.len()), (State::Stopped, 2));
        r.resume(None);
        assert_eq!(who.0.lock().unwrap().said.last().unwrap().1, "Three.");
        over(&who, true);
        assert_eq!(r.poll(None), Some(Turn::End));
        assert_eq!((r.step(-1, None), r.step(-1, None), r.step(-1, None)), (Turn::Moved, Turn::Moved, Turn::Before));
        // The end of a sentence that was left meanwhile says nothing.
        let old = who.0.lock().unwrap().said.last().unwrap().0;
        r.step(1, None);
        who.0.lock().unwrap().over.push((old, true));
        assert_eq!((r.poll(None), r.at), (None, 1));
        over(&who, false);
        assert_eq!((r.poll(None), r.state), (Some(Turn::Failed), State::Stopped));
    }

    #[test]
    fn the_voice_speaks_the_language() {
        let (mut r, who) = reader("en");
        assert_eq!(r.voice(None).unwrap().name, "Cara");
        assert_eq!(r.voice(Some("Ben")).unwrap().name, "Ben");
        // Chosen for another language.
        assert_eq!(r.voice(Some("Anna")).unwrap().name, "Cara");
        r.lang = "en-GB".into();
        assert_eq!(r.voice(None).unwrap().name, "Cara");
        r.lang = "ja".into();
        assert!(!r.read(lines(), 0, None) && r.state == State::Stopped && who.0.lock().unwrap().said.is_empty());
        r.lang = String::new();
        assert!(r.read(lines(), 0, None));
        r.speed = 1.5;
        r.changed(Some("Dora"));
        let last = who.0.lock().unwrap().said.last().cloned().unwrap();
        assert_eq!((last.1.as_str(), last.2.as_str(), last.3), ("One.", "Dora", 1.5));
    }

    /// Only makes the sound, into memory. Nothing plays it.
    #[test]
    fn windows_makes_the_sound() {
        use windows::Media::SpeechSynthesis::SpeechSynthesizer;
        let Ok(synth) = SpeechSynthesizer::new() else { return };
        if SpeechSynthesizer::AllVoices().map_or(0, |v| v.Size().unwrap_or(0)) == 0 {
            return;
        }
        let size = |speed| real::sound(&synth, "A green lamp stood on the table.", None, speed).unwrap().Size().unwrap();
        assert!(size(1.0) > 10_000 && size(2.0) < size(1.0));
        // Every voice says something in its own language: a sound file that isn't silence.
        for v in super::real::voices() {
            let text = if v.lang.starts_with("ja") { "緑の電灯が机の上にあります。" } else { "A green lamp stood on the table. 2, 3." };
            let stream = real::sound(&synth, text, Some(&v.name), 1.0).unwrap();
            let len = stream.Size().unwrap() as u32;
            let from = windows::Storage::Streams::DataReader::CreateDataReader(&stream.GetInputStreamAt(0).unwrap()).unwrap();
            assert_eq!(from.LoadAsync(len).unwrap().join().unwrap(), len);
            let mut wav = vec![0; len as usize];
            from.ReadBytes(&mut wav).unwrap();
            assert!(wav.starts_with(b"RIFF") && &wav[8..12] == b"WAVE", "{}", v.name);
            let loud = wav[100..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs()).max().unwrap();
            assert!(loud > 1000, "{} is silent: {loud}", v.name);
            if let Some(dir) = std::env::var_os("SHORUI_VOICES") {
                std::fs::write(std::path::Path::new(&dir).join(format!("{} {}.wav", v.lang, v.name)), wav).unwrap();
            }
        }
    }
}
