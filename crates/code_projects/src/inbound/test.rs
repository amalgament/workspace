use super::*;

#[test]
fn binary_read_round_trips_and_ambiguous_delete_is_rejected() {
    let original = vec![0, 255, 10];
    let (content, encoding) = encode_file(original.clone());
    assert_eq!(encoding, "base64");
    let change = decode_change("file.bin".into(), Some(content), None, Some(encoding)).unwrap();
    assert_eq!(change.content.unwrap(), original);
    assert!(decode_change("file.bin".into(), None, Some(false), None).is_err());
    assert!(decode_change("file.bin".into(), Some("x".into()), Some(true), None).is_err());
}
