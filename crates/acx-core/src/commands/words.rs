//! The words of a text, without those too common to mean anything. This knows English
//! only: in other languages more words count, so fewer made-up values are found.

const COMMON: &str = "a about all am an and any are as at be been by can could did do does for \
    from get give had has have he her him his how i if in into is it its just let like ll make me \
    my need no not of on or our out please re s she should so some t tell than that the their \
    them then there these they this to up us ve want was we were what when where which who will \
    with would you your";

/// All words of a text, in lower case.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

pub fn meaningful(text: &str) -> Vec<String> {
    words(text)
        .into_iter()
        .filter(|word| !COMMON.split_whitespace().any(|common| common == word))
        .collect()
}

/// Whether two words are likely forms of one: `emails` and `email`, `moved` and `moving`.
pub fn alike(a: &str, b: &str) -> bool {
    let shared = a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count();
    let (a_len, b_len) = (a.chars().count(), b.chars().count());
    let (short, long) = (a_len.min(b_len), a_len.max(b_len));
    a == b || (shared >= 4 && shared + 1 >= short && long - shared <= 3)
}
