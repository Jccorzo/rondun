//! Letters with an accent, for comparing a path or a name with one that somebody typed. `é` can be
//! one sign, or an `e` with the accent as a sign of its own behind it, which a file's name on a
//! Mac may have; and many people leave the accents of a name out.
//!
//! Small letters with one accent, of the Latin and Cyrillic scripts. A letter that isn't here is
//! compared as it is written.

/// Each accent as a sign of its own, and the letters it stands on: without it, with it.
const LETTERS: [(char, &str); 13] = [
    ('\u{300}', "aàeèiìnǹoòuù"),
    ('\u{301}', "aácćeégǵiílĺnńoórŕsśuúyýzź"),
    ('\u{302}', "aâcĉeêgĝhĥiîjĵoôsŝuûwŵyŷ"),
    ('\u{303}', "aãeẽiĩnñoõuũyỹ"),
    ('\u{304}', "aāeēiīoōuū"),
    ('\u{306}', "aăeĕgğiĭoŏuŭий"),
    ('\u{307}', "cċeėgġzż"),
    ('\u{308}', "aäeëiïoöuüyÿеёії"),
    ('\u{30a}', "aåuů"),
    ('\u{30b}', "oőuű"),
    ('\u{30c}', "cčdďeělľnňrřsštťzž"),
    ('\u{327}', "cçgģkķlļnņrŗsştţ"),
    ('\u{328}', "aąeęiįuų"),
];

/// The letter without its accent, and the accent.
fn apart(letter: char) -> (char, Option<char>) {
    if letter.is_ascii() {
        return (letter, None);
    }
    for (accent, letters) in LETTERS {
        let mut signs = letters.chars();
        while let (Some(bare), Some(with)) = (signs.next(), signs.next()) {
            if with == letter {
                return (bare, Some(accent));
            }
        }
    }
    (letter, None)
}

/// The text with each accent as a sign of its own: the same for both ways to write a letter.
pub(crate) fn taken_apart(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        let (bare, accent) = apart(letter);
        out.push(bare);
        out.extend(accent);
    }
    out
}

/// The text without its accents: `josé` is `jose`.
pub(crate) fn left_out(text: &str) -> String {
    let bare = text.chars().map(|c| match c {
        'ø' => 'o',
        'ł' => 'l',
        'đ' => 'd',
        'ı' => 'i',
        c => apart(c).0,
    });
    bare.filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways_to_write_a_letter_are_one() {
        for (one, two) in [
            ("diseño", "disen\u{303}o"),
            ("größe", "gro\u{308}ße"),
            ("andré", "andre\u{301}"),
            ("č", "c\u{30c}"),
            ("сергей", "сергеи\u{306}"),
        ] {
            assert_ne!(one, two);
            assert_eq!(taken_apart(one), taken_apart(two));
        }
        assert_ne!(taken_apart("diseño"), taken_apart("diseno"));
        assert_eq!(taken_apart("plans/棚卸し.md"), "plans/棚卸し.md");
    }

    #[test]
    fn a_name_is_the_same_without_its_accents() {
        for (name, bare) in [
            ("josé", "jose"),
            ("jose\u{301}", "jose"),
            ("maría-josé", "maria-jose"),
            ("søren", "soren"),
            ("łukasz", "lukasz"),
            ("ana", "ana"),
        ] {
            assert_eq!(left_out(name), bare);
        }
    }

    #[test]
    fn every_letter_stands_beside_the_one_without_its_accent() {
        for (accent, letters) in LETTERS {
            assert_eq!(letters.chars().count() % 2, 0, "{accent:?}");
            let signs: Vec<char> = letters.chars().collect();
            for pair in signs.chunks(2) {
                assert_eq!(apart(pair[1]), (pair[0], Some(accent)));
                assert_eq!(apart(pair[0]), (pair[0], None));
            }
        }
    }
}
