//! Takes the endings off Japanese words: 食べた is 食べる, していました is する, 高くない is 高い.
//!
//! By rules only. Each says which ending becomes which other one, what the longer form has to be for that, and what
//! the shorter one is then. 食べた can be 食べる only if that is a verb that loses its る (V1), and the dictionary says
//! whether it is: so 帰た isn't 帰る, though 帰った is. Words come here in hiragana and kanji (`pack::folded`).

use std::collections::HashSet;

/// What a form is. The first ones are kinds of words in the dictionary.
pub type Kinds = u32;
/// 食べる: る goes.
pub const V1: Kinds = 1;
/// 読む, 書く: the last letter changes.
pub const V5: Kinds = 1 << 1;
pub const SURU: Kinds = 1 << 2;
pub const KURU: Kinds = 1 << 3;
/// 高い, and ない and たい, which bend like it.
pub const ADJ: Kinds = 1 << 4;
/// 行く (行って), 問う (問うて), くださる (くださいます): V5, and each with something of its own.
pub const IKU: Kinds = 1 << 5;
pub const TOU: Kinds = 1 << 6;
pub const ARU: Kinds = 1 << 7;
/// Forms on the way: before て; before ます; before ない for each of the three; and one nothing comes after.
const TE: Kinds = 1 << 8;
const MASU: Kinds = 1 << 9;
const NAI1: Kinds = 1 << 10;
const NAI5: Kinds = 1 << 11;
const NAIS: Kinds = 1 << 12;
const END: Kinds = 1 << 13;
const NAI: Kinds = NAI1 | NAI5 | NAIS;
/// What a text can be before anything is taken off: 読ま alone is nothing.
const ANY: Kinds = (TE - 1) | TE | MASU | END;

/// Steps and forms for one word: more than any real one needs.
const STEPS: usize = 10;
const FORMS: usize = 400;

/// The ending, what the form with it has to be, the ending in its place, what the form is then.
type Rule = (&'static str, Kinds, &'static str, Kinds);

const RULES: &[Rule] = &[
    // The past and what is made like it, by way of て.
    ("った", END, "って", TE), ("いた", END, "いて", TE), ("した", END, "して", TE), ("んだ", END, "んで", TE), ("いだ", END, "いで", TE), ("た", END, "て", TE),
    ("たら", END, "て", TE), ("んだら", END, "んで", TE), ("いだら", END, "いで", TE), ("たり", END, "て", TE), ("んだり", END, "んで", TE), ("いだり", END, "いで", TE),
    ("ちゃ", END, "て", TE), ("んじゃ", END, "んで", TE), ("いじゃ", END, "いで", TE), ("たって", END, "て", TE), ("んだって", END, "んで", TE),
    // Helpers after て.
    ("ている", V1, "て", TE), ("でいる", V1, "で", TE), ("てる", V1, "て", TE), ("んでる", V1, "んで", TE), ("いでる", V1, "いで", TE),
    ("ておる", V5, "て", TE), ("でおる", V5, "で", TE), ("てある", V5, "て", TE), ("である", V5, "で", TE),
    ("ておく", V5, "て", TE), ("でおく", V5, "で", TE), ("とく", V5, "て", TE), ("んどく", V5, "んで", TE), ("いどく", V5, "いで", TE),
    ("てしまう", V5, "て", TE), ("でしまう", V5, "で", TE), ("ちゃう", V5, "て", TE), ("んじゃう", V5, "んで", TE), ("いじゃう", V5, "いで", TE), ("ちまう", V5, "て", TE), ("んじまう", V5, "んで", TE),
    ("ていく", V5 | IKU, "て", TE), ("でいく", V5 | IKU, "で", TE), ("てく", V5 | IKU, "て", TE), ("んでく", V5 | IKU, "んで", TE), ("て行く", V5 | IKU, "て", TE), ("で行く", V5 | IKU, "で", TE),
    ("てくる", KURU, "て", TE), ("でくる", KURU, "で", TE), ("て来る", KURU, "て", TE), ("で来る", KURU, "で", TE),
    ("てみる", V1, "て", TE), ("でみる", V1, "で", TE), ("てくれる", V1, "て", TE), ("でくれる", V1, "で", TE), ("てあげる", V1, "て", TE), ("であげる", V1, "で", TE),
    ("てもらう", V5, "て", TE), ("でもらう", V5, "で", TE), ("ていただく", V5, "て", TE), ("でいただく", V5, "で", TE), ("てくださる", V5 | ARU, "て", TE), ("でくださる", V5 | ARU, "で", TE),
    ("てほしい", ADJ, "て", TE), ("でほしい", ADJ, "で", TE), ("てない", ADJ, "て", TE), ("んでない", ADJ, "んで", TE),
    ("ても", END, "て", TE), ("でも", END, "で", TE), ("ては", END, "て", TE), ("では", END, "で", TE), ("てから", END, "て", TE), ("でから", END, "で", TE),
    // て itself.
    ("て", TE, "る", V1),
    ("って", TE, "う", V5), ("って", TE, "つ", V5), ("って", TE, "る", V5), ("んで", TE, "む", V5), ("んで", TE, "ぶ", V5), ("んで", TE, "ぬ", V5),
    ("いて", TE, "く", V5), ("いで", TE, "ぐ", V5), ("して", TE, "す", V5), ("って", TE, "く", IKU), ("うて", TE, "う", TOU),
    ("して", TE, "する", SURU), ("きて", TE, "くる", KURU), ("来て", TE, "来る", KURU), ("くて", TE, "い", ADJ),
    // Before ます and what else stands there.
    ("ます", END, "", MASU), ("ました", END, "", MASU), ("ません", END, "", MASU), ("ませんでした", END, "", MASU), ("ましょう", END, "", MASU), ("まして", END, "", MASU), ("ましたら", END, "", MASU), ("ませ", END, "", MASU),
    ("たい", ADJ, "", MASU), ("たがる", V5, "", MASU), ("そう", END, "", MASU), ("すぎる", V1, "", MASU), ("過ぎる", V1, "", MASU), ("ながら", END, "", MASU), ("つつ", END, "", MASU), ("なさい", END, "", MASU),
    ("やすい", ADJ, "", MASU), ("にくい", ADJ, "", MASU), ("づらい", ADJ, "", MASU), ("やがる", V5, "", MASU), ("方", END, "", MASU), ("始める", V1, "", MASU), ("はじめる", V1, "", MASU), ("続ける", V1, "", MASU), ("つづける", V1, "", MASU), ("出す", V5, "", MASU), ("終わる", V5, "", MASU),
    ("", MASU, "る", V1),
    ("い", MASU, "う", V5), ("き", MASU, "く", V5), ("ぎ", MASU, "ぐ", V5), ("し", MASU, "す", V5), ("ち", MASU, "つ", V5), ("に", MASU, "ぬ", V5), ("び", MASU, "ぶ", V5), ("み", MASU, "む", V5), ("り", MASU, "る", V5),
    ("い", MASU, "る", ARU), ("し", MASU, "する", SURU), ("き", MASU, "くる", KURU), ("来", MASU, "来る", KURU),
    // No.
    ("ない", ADJ, "", NAI), ("ず", END, "", NAI), ("ずに", END, "", NAI), ("ぬ", END, "", NAI), ("ん", END, "", NAI), ("ないで", END, "", NAI), ("なきゃ", END, "", NAI), ("なくちゃ", END, "", NAI), ("ねば", END, "", NAI), ("まい", END, "", NAI1),
    ("", NAI1, "る", V1), ("こ", NAI1, "くる", KURU), ("来", NAI1, "来る", KURU),
    ("わ", NAI5, "う", V5), ("か", NAI5, "く", V5), ("が", NAI5, "ぐ", V5), ("さ", NAI5, "す", V5), ("た", NAI5, "つ", V5), ("な", NAI5, "ぬ", V5), ("ば", NAI5, "ぶ", V5), ("ま", NAI5, "む", V5), ("ら", NAI5, "る", V5),
    ("し", NAIS, "する", SURU), ("せ", NAIS, "する", SURU),
    // Being done to, making do, being able to.
    ("れる", V1, "", NAI5), ("られる", V1, "", NAI1), ("される", V1, "する", SURU), ("される", V1, "", NAI5),
    ("せる", V1, "", NAI5), ("させる", V1, "", NAI1), ("させる", V1, "する", SURU),
    ("える", V1, "う", V5), ("ける", V1, "く", V5), ("げる", V1, "ぐ", V5), ("せる", V1, "す", V5), ("てる", V1, "つ", V5), ("ねる", V1, "ぬ", V5), ("べる", V1, "ぶ", V5), ("める", V1, "む", V5), ("れる", V1, "る", V5 | V1),
    ("これる", V1, "くる", KURU), ("来れる", V1, "来る", KURU),
    // If.
    ("えば", END, "う", V5), ("けば", END, "く", V5), ("げば", END, "ぐ", V5), ("せば", END, "す", V5), ("てば", END, "つ", V5), ("ねば", END, "ぬ", V5), ("べば", END, "ぶ", V5), ("めば", END, "む", V5), ("れば", END, "る", V1 | V5 | SURU | KURU),
    // Let's.
    ("おう", END, "う", V5), ("こう", END, "く", V5), ("ごう", END, "ぐ", V5), ("そう", END, "す", V5), ("とう", END, "つ", V5), ("のう", END, "ぬ", V5), ("ぼう", END, "ぶ", V5), ("もう", END, "む", V5), ("ろう", END, "る", V5),
    ("よう", END, "る", V1), ("しよう", END, "する", SURU), ("こよう", END, "くる", KURU), ("来よう", END, "来る", KURU),
    // Do it.
    ("え", END, "う", V5), ("け", END, "く", V5), ("げ", END, "ぐ", V5), ("せ", END, "す", V5), ("て", END, "つ", V5), ("ね", END, "ぬ", V5), ("べ", END, "ぶ", V5), ("め", END, "む", V5), ("れ", END, "る", V5),
    ("ろ", END, "る", V1), ("よ", END, "る", V1), ("しろ", END, "する", SURU), ("せよ", END, "する", SURU), ("こい", END, "くる", KURU), ("来い", END, "来る", KURU), ("い", END, "る", ARU),
    // 高い.
    ("くない", ADJ, "い", ADJ), ("かった", END, "い", ADJ), ("かったら", END, "い", ADJ), ("かったり", END, "い", ADJ), ("ければ", END, "い", ADJ), ("く", END, "い", ADJ), ("さ", END, "い", ADJ), ("そう", END, "い", ADJ), ("すぎる", V1, "い", ADJ), ("過ぎる", V1, "い", ADJ), ("かろう", END, "い", ADJ), ("くなる", V5, "い", ADJ), ("くする", SURU, "い", ADJ), ("がる", V5, "い", ADJ),
];

/// Every form this may come from, and what it has to be in the dictionary to be one. The first is the text as it is,
/// which may be anything.
pub fn bases(text: &str) -> Vec<(String, Kinds)> {
    let mut all = vec![(text.to_string(), ANY)];
    let mut seen = HashSet::new();
    let (mut from, mut steps) = (0, 0);
    while from < all.len() && steps < STEPS {
        let to = all.len();
        for i in from..to {
            let (form, kinds) = all[i].clone();
            for (end, needs, new, gives) in RULES {
                // Something of the word has to be left, or する and くる would come out of an ending alone.
                let Some(rest) = form.strip_suffix(end).filter(|r| kinds & needs != 0 && !(r.is_empty() && new.chars().count() < 2)) else { continue };
                let next = (format!("{rest}{new}"), *gives);
                if all.len() < FORMS && next.0 != text && seen.insert(next.clone()) {
                    all.push(next);
                }
            }
        }
        (from, steps) = (to, steps + 1);
    }
    // Forms on the way are no words.
    all.retain(|(_, kinds)| kinds & (TE - 1) != 0);
    all
}

/// What a word can be, by the short names of its kinds in the dictionary.
pub fn kinds(name: &str) -> Kinds {
    match name {
        "vk" => KURU,
        "vs-i" | "vs-s" => SURU,
        "v5k-s" => V5 | IKU,
        "v5u-s" => V5 | TOU,
        "v5aru" => V5 | ARU,
        "adj-i" | "adj-ix" | "aux-adj" => ADJ,
        n if n.starts_with("v1") => V1,
        n if n.starts_with("v5") => V5,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form comes from this word, of this kind.
    fn is(form: &str, word: &str, kind: Kinds) -> bool {
        bases(form).iter().skip(1).any(|(w, k)| w == word && k & kind != 0)
    }

    #[test]
    fn verbs_and_adjectives() {
        for (form, word, kind) in [
            ("食べた", "食べる", V1), ("食べて", "食べる", V1), ("食べます", "食べる", V1), ("食べません", "食べる", V1), ("食べませんでした", "食べる", V1), ("食べない", "食べる", V1), ("食べなかった", "食べる", V1),
            ("食べられる", "食べる", V1), ("食べられなかった", "食べる", V1), ("食べさせられた", "食べる", V1), ("食べたい", "食べる", V1), ("食べたくなかった", "食べる", V1), ("食べれば", "食べる", V1), ("食べよう", "食べる", V1), ("食べろ", "食べる", V1),
            ("食べている", "食べる", V1), ("食べてる", "食べる", V1), ("食べちゃった", "食べる", V1), ("食べてしまいました", "食べる", V1), ("食べ", "食べる", V1), ("食べすぎた", "食べる", V1), ("食べなければ", "食べる", V1), ("食べずに", "食べる", V1), ("食べながら", "食べる", V1),
            ("読めば", "読む", V5), ("読んだ", "読む", V5), ("読んで", "読む", V5), ("読みました", "読む", V5), ("読まない", "読む", V5), ("読める", "読む", V5), ("読めない", "読む", V5), ("読まれた", "読む", V5), ("読ませる", "読む", V5), ("読まされた", "読む", V5), ("読もう", "読む", V5), ("読め", "読む", V5), ("読んでいる", "読む", V5), ("読んじゃった", "読む", V5), ("読んどく", "読む", V5),
            ("書いた", "書く", V5), ("泳いだ", "泳ぐ", V5), ("話した", "話す", V5), ("待った", "待つ", V5), ("死んだ", "死ぬ", V5), ("飛んだ", "飛ぶ", V5), ("買った", "買う", V5), ("買わない", "買う", V5), ("帰った", "帰る", V5), ("帰って", "帰る", V5), ("分からない", "分かる", V5), ("わかりません", "わかる", V5),
            ("行った", "行く", IKU), ("いって", "いく", IKU), ("問うた", "問う", TOU), ("くださいます", "くださる", ARU), ("いらっしゃい", "いらっしゃる", ARU),
            ("した", "する", SURU), ("していました", "する", SURU), ("しない", "する", SURU), ("される", "する", SURU), ("させた", "する", SURU), ("すれば", "する", SURU), ("しよう", "する", SURU), ("せずに", "する", SURU), ("愛している", "愛する", SURU),
            ("来た", "来る", KURU), ("きた", "くる", KURU), ("こない", "くる", KURU), ("来られる", "来る", KURU), ("こよう", "くる", KURU), ("来ています", "来る", KURU),
            ("高くない", "高い", ADJ), ("高かった", "高い", ADJ), ("高くなかった", "高い", ADJ), ("高くて", "高い", ADJ), ("高ければ", "高い", ADJ), ("高く", "高い", ADJ), ("高さ", "高い", ADJ), ("高そう", "高い", ADJ), ("高すぎる", "高い", ADJ), ("高くなった", "高い", ADJ),
        ] {
            assert!(is(form, word, kind), "{form} isn't {word}: {:?}", bases(form));
        }
    }

    /// What isn't one stays what it is.
    #[test]
    fn nothing_is_guessed() {
        for (form, word, kind) in [
            ("帰た", "帰る", V5), ("食べった", "食べる", V1), ("読た", "読む", V5), ("書んだ", "書く", V5), ("買いだ", "買う", V5), ("行った", "行く", V5), ("歩った", "歩く", V5), ("買うて", "買う", V5),
            ("高いた", "高い", ADJ), ("食べくない", "食べい", V1), ("食べたた", "食べる", V1), ("食べましたない", "食べる", V1), ("た", "る", V1), ("ない", "る", V1), ("本", "本い", ADJ),
        ] {
            assert!(!is(form, word, kind), "{form} became {word}");
        }
        assert_eq!(bases("猫").len(), 2, "only itself and 猫る, which no dictionary has: {:?}", bases("猫"));
        assert_eq!(bases("")[0].0, "");
    }

    /// However long and odd the text is, it ends.
    #[test]
    fn it_ends() {
        for t in ["させられ".repeat(20), "ている".repeat(20), "かった".repeat(30), "てててて".repeat(10), "れる".repeat(40)] {
            assert!(bases(&t).len() <= FORMS);
        }
    }

    #[test]
    fn kinds_have_their_names() {
        assert_eq!([kinds("v1"), kinds("v1-s"), kinds("v5r"), kinds("v5k-s"), kinds("vs"), kinds("vs-i"), kinds("n"), kinds("adj-na")], [V1, V1, V5, V5 | IKU, 0, SURU, 0, 0]);
    }
}
