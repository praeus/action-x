//! The words of a text, without those too common to mean anything.

const COMMON: &str = "a about all am an and any are as at be been by can could did do does for from \
    get give had has have he her him his how i if in into is it its just let like ll make me my need \
    no not of on or our out please re s she should so some t tell than that the their them then \
    there these they this to up us ve want was we were what when where which who will with would \
    you your";

pub fn meaningful(text: &str) -> Vec<String> {
    let words = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let words = words.map(str::to_lowercase);
    words.filter(|w| !COMMON.split_whitespace().any(|c| c == w)).collect()
}

/// Whether two words are likely forms of one: `emails` and `email`, `moved` and `moving`.
pub fn alike(a: &str, b: &str) -> bool {
    let shared = a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count();
    let (short, long) = (a.chars().count().min(b.chars().count()), a.chars().count().max(b.chars().count()));
    a == b || (shared >= 4 && shared + 1 >= short && long - shared <= 3)
}
