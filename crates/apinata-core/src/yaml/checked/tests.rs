use super::*;

fn parsed(text: &str) -> Mapping {
    apinata_format::read_mapping(text.as_bytes()).expect("loads")
}

/// Why `doc` is refused, after checking the kind.
fn refusal(doc: &Mapping) -> String {
    let error = to_checked_yaml(doc).expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    error.to_string()
}

fn message(place: &str) -> String {
    format!("not saved: the file would not read back correctly ({place})")
}

#[test]
fn a_text_that_reads_back_is_the_writers_own() {
    let mut doc =
        parsed("info:\n  name: x\nlist: [1, {a: null}, [], true]\nempty: {}\nd: |\n  b\n");
    for (key, float) in [
        ("whole", 3.0),
        ("large", 2f64.powi(60)),
        ("nan", f64::NAN),
        ("zero", -0.0),
        ("inf", f64::INFINITY),
    ] {
        doc.insert(key.into(), float.into());
    }
    assert_eq!(to_checked_yaml(&doc).expect("passes"), to_bruno_yaml(&doc));
    assert_eq!(to_checked_yaml(&Mapping::new()).expect("passes"), "{}\n");
}

#[test]
fn keys_written_alike_are_refused_with_the_mapping_that_holds_them() {
    for (text, place) in [
        ("1: a\n1.0: b\n", "top level"),
        ("http:\n  body: {1: a, 1.0: b}\n", "http.body"),
        ("a: [x, {b: [{1: a, 1.0: b}]}]\n", "a[1].b[0]"),
        ("7: {1: a, 1.0: b}\n", "7"),
        // The path ends before a key that could hide something.
        ("a: {\"b\\u202e\": {c: {1: a, 1.0: b}}}\n", "a"),
        ("\"\\u00e9\": {1: a, 1.0: b}\n", "top level"),
    ] {
        assert_eq!(refusal(&parsed(text)), message(place), "{text}");
    }
}

#[test]
fn a_refusal_names_no_value() {
    let doc = parsed("token: hunter2\nh: {1: hunter2, 1.0: hunter3}\n");
    assert_eq!(refusal(&doc), message("h"));
}

#[test]
fn text_the_reader_refuses_for_another_reason_has_no_place() {
    let mut deep = Value::from(1);
    for _ in 0..200 {
        let mut map = Mapping::new();
        map.insert("a".into(), deep);
        deep = Value::Mapping(map);
    }
    let mut doc = Mapping::new();
    doc.insert("a".into(), deep);
    assert_eq!(refusal(&doc), message("place not known"));

    let mut marked = Mapping::new();
    marked.insert("a".into(), UNREADABLE.into());
    assert_eq!(refusal(&marked), message("place not known"));
}

/// The place of the first difference between two texts, as a refusal shows it.
fn differs(a: &str, b: &str) -> Option<String> {
    map_difference(&parsed(a), &parsed(b)).map(|place| place.shown())
}

#[test]
fn the_first_difference_is_named() {
    for (a, b, place) in [
        (
            "v: [{n: a, value: 1}]",
            "v: [{n: a, value: 2}]",
            "v[0].value",
        ),
        ("a: 1\nb: {c: x, d: y}", "a: 1\nb: {c: z, d: w}", "b.c"),
        ("a: '1'", "a: 1", "a"),
        ("a: 'true'", "a: true", "a"),
        ("a: ''", "a: null", "a"),
        ("a: {}", "a: []", "a"),
        ("a: [1, 2]", "a: [1]", "a"),
        ("a: {x: 1, y: 2}", "a: {y: 2, x: 1}", "a"),
        ("a: 1", "b: 1", "top level"),
        ("a: 1", "a: 1\nb: 1", "top level"),
        ("a: {'1': x}", "a: {1: x}", "a"),
        // One apart, though both are the same float.
        ("a: 9007199254740993", "a: 9007199254740992", "a"),
        ("a: 1.5", "a: 1", "a"),
        ("a: .nan", "a: 1", "a"),
    ] {
        assert_eq!(differs(a, b).as_deref(), Some(place), "{a} | {b}");
    }
}

#[test]
fn numbers_are_compared_as_floats_when_either_is_one() {
    for (a, b) in [
        ("a: 3.0", "a: 3"),
        ("a: 3", "a: 3.0"),
        ("a: 1.152921504606846976e18", "a: 1152921504606847000"),
        ("a: .nan", "a: .NaN"),
        ("a: -0.0", "a: 0"),
        ("3.0: a", "3: a"),
    ] {
        assert_eq!(differs(a, b), None, "{a} | {b}");
    }
}

#[test]
fn a_text_reads_back_as_a_document_only_with_the_same_order_and_content() {
    let doc = parsed("a: 1\nb: {c: x}\n");
    for (text, same) in [
        ("# c\n\"a\": 1 # d\nb:\n  c: 'x'\n", true),
        ("b: {c: x}\na: 1\n", false),
        ("a: 1\nb: {c: y}\n", false),
        ("a: 1\nb: {c: x}\nd: 1\n", false),
        ("a: 1\nb: {c: x\n", false),
    ] {
        assert_eq!(reads_back_as(text, &doc), same, "{text}");
    }
}
