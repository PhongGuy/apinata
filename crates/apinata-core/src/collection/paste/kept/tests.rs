//! Which texts are kept, and how a new name and `seq` go into one.

use super::*;

#[test]
fn comments_are_told_from_other_number_signs() {
    for (text, comments) in [
        ("a: x\n", false),
        ("a: x # c\n", true),
        ("# c\na: x\n", true),
        ("a: 'x # y'\n", false),
        ("a: x#y\n", false),
        ("a: |\n  # x\n", false),
        ("a: |\n  # x\n# c\n", true),
        ("a: \"\\x23\"\n", false),
        // Without counting the escape, its `#` in the written text would hide the comment.
        ("a: \"\\x23\" # c\n", true),
        ("a: \"\\u0023 \\U00000023\" # c\n", true),
        // An alias repeats a `#` in the written text, which would hide a comment too.
        ("a: &a x#y\nb: *a # c\n", true),
        // False answers, all on the side that keeps an original and warns.
        ("a: '\\x23 #'\n", true),
        ("a: [1.10, x#y]\n", true),
    ] {
        assert_eq!(has_comments(text), comments, "{text}");
    }
}

#[test]
fn a_kept_text_is_never_printed() {
    let text = "a: x # token\n";
    let kept = Kept::new(text.to_owned());
    assert!(!format!("{kept:?}").contains("token"));
}
