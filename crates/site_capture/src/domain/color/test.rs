use super::*;

#[test]
fn computed_colors_read_as_hex() {
    assert_eq!(readable("rgb(11, 37, 69)"), "#0b2545");
    assert_eq!(readable("rgba(255, 255, 255, 0.5)"), "#ffffff at 50%");
    assert_eq!(readable("rgb(0 128 255 / 1)"), "#0080ff");
    assert_eq!(readable("#A1B2C3"), "#a1b2c3");
    assert!(parse("transparent").is_some_and(Rgba::is_clear));
    assert!(parse("rgba(0, 0, 0, 0)").is_some_and(Rgba::is_clear));
    assert_eq!(parse("linear-gradient(red, blue)"), None);
    assert_eq!(parse("rgb(300, 0, 0)"), None);
}

#[test]
fn distance_runs_from_same_to_opposite() {
    let black = parse("#000000").unwrap();
    let white = parse("#ffffff").unwrap();
    let near_white = parse("#fafafa").unwrap();
    assert!(black.distance(black) < 1e-9);
    assert!((black.distance(white) - 1.0).abs() < 1e-9);
    assert!(white.distance(near_white) < 0.03);
}
