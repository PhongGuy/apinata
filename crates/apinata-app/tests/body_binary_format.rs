//! The Hex and Base64 formatters behind the binary body views.

use apinata_app::body_text::{
    BINARY_VIEW_CAP, BinaryMode, ROW_WIDTH, base64_text, binary_rows, hex_rows, masked_binary_rows,
};

// The cap is checked at compile time: a whole number of hex rows, never zero.
const _: () = assert!(BINARY_VIEW_CAP > 0 && BINARY_VIEW_CAP.is_multiple_of(16));

#[test]
fn hex_rows_follow_the_reference_layout() {
    let mut bytes = b"Hello, World!".to_vec();
    bytes.extend([0x00, 0x01, 0xff, b'A', b'B']);
    let rows = hex_rows(&bytes);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].as_ref(),
        "00000000: 48 65 6C 6C 6F 2C 20 57 6F 72 6C 64 21 00 01 FF  Hello, World!..."
    );
    assert_eq!(rows[1].as_ref(), format!("00000010: {:<48} AB", "41 42"));
}

#[test]
fn hex_offsets_are_eight_lowercase_digits() {
    let rows = hex_rows(&[0u8; 16 * 11]);
    assert!(rows[10].starts_with("000000a0: "), "{}", rows[10]);
    assert!(hex_rows(&[]).is_empty());
}

#[test]
fn base64_is_standard_with_padding() {
    assert_eq!(base64_text(b"hello"), "aGVsbG8=");
    assert_eq!(base64_text(&[0xfb, 0xff]), "+/8=");
    assert_eq!(base64_text(&[]), "");
}

#[test]
fn binary_rows_stop_at_the_cap() {
    let bytes = vec![7u8; BINARY_VIEW_CAP + 32];
    assert_eq!(
        binary_rows(&bytes, BinaryMode::Hex).len(),
        BINARY_VIEW_CAP / 16
    );
    let joined: String = binary_rows(&bytes, BinaryMode::Base64).concat();
    assert_eq!(joined, base64_text(&bytes[..BINARY_VIEW_CAP]));
    assert!(
        binary_rows(&bytes, BinaryMode::Base64)
            .iter()
            .all(|r| r.len() <= ROW_WIDTH)
    );
}

#[test]
fn an_empty_body_has_no_base64_rows() {
    assert!(binary_rows(&[], BinaryMode::Base64).is_empty());
}

#[test]
fn hex_is_the_default_mode() {
    assert_eq!(BinaryMode::default(), BinaryMode::Hex);
}

#[test]
fn base64_rows_are_mime_lines_that_join_to_the_full_encoding() {
    // 1000 bytes encode to 1336 characters: seventeen full 76-character rows and a short one.
    let bytes: Vec<u8> = (0..1000).map(|i| (i % 256) as u8).collect();
    let rows = binary_rows(&bytes, BinaryMode::Base64);
    assert!(rows.iter().all(|r| r.len() <= 76), "a row is wider than 76");
    assert_eq!(rows.len(), 1336_usize.div_ceil(76));
    assert_eq!(rows.concat(), base64_text(&bytes));
}

#[test]
fn masked_hex_hides_the_digits_and_the_text_of_each_hidden_byte() {
    // Bytes 14..18 cross a row boundary; offsets and layout stay as they were.
    let bytes = b"0123456789abcdSECRETxyz".to_vec();
    let rows = masked_binary_rows(&bytes, BinaryMode::Hex, std::slice::from_ref(&(14..20)));
    assert_eq!(
        rows[0].as_ref(),
        "00000000: 30 31 32 33 34 35 36 37 38 39 61 62 63 64 ** **  0123456789abcd**"
    );
    assert_eq!(
        rows[1].as_ref(),
        format!("00000010: {:<48} ****xyz", "** ** ** ** 78 79 7A")
    );
}

#[test]
fn masked_base64_hides_every_group_that_encodes_a_hidden_byte() {
    let bytes = b"abcdefSECRETghijkl".to_vec();
    let joined: String =
        masked_binary_rows(&bytes, BinaryMode::Base64, std::slice::from_ref(&(6..12))).concat();
    let plain = base64_text(&bytes);
    assert_eq!(joined.len(), plain.len());
    assert_eq!(&joined[..8], &plain[..8]);
    assert_eq!(&joined[8..16], "********");
    assert_eq!(&joined[16..], &plain[16..]);
    // A span inside a group masks the whole group, since its edge characters carry its bits.
    let joined: String =
        masked_binary_rows(&bytes, BinaryMode::Base64, std::slice::from_ref(&(7..8))).concat();
    assert_eq!(&joined[8..12], "****");
    assert_eq!(&joined[12..], &plain[12..]);
}

#[test]
fn masked_rows_without_spans_are_the_plain_rows() {
    let bytes: Vec<u8> = (0..300).map(|i| (i % 256) as u8).collect();
    for mode in [BinaryMode::Hex, BinaryMode::Base64] {
        assert_eq!(
            masked_binary_rows(&bytes, mode, &[]),
            binary_rows(&bytes, mode)
        );
    }
}

#[test]
fn masked_rows_ignore_spans_past_the_cap() {
    let bytes = vec![7u8; BINARY_VIEW_CAP + 32];
    let end = BINARY_VIEW_CAP + 10;
    let rows = masked_binary_rows(
        &bytes,
        BinaryMode::Hex,
        std::slice::from_ref(&(BINARY_VIEW_CAP - 2..end)),
    );
    assert_eq!(rows.len(), BINARY_VIEW_CAP / 16);
    assert!(
        rows.last().unwrap().ends_with("..............**"),
        "{}",
        rows.last().unwrap()
    );
}
