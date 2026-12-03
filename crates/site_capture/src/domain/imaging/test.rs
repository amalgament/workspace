use super::*;

fn page(width: u32, height: u32, band: u32) -> RgbImage {
    // Alternating dark and light bands, so structure is easy to see.
    RgbImage::from_fn(width, height, |_, y| {
        if (y / band).is_multiple_of(2) {
            Rgb([20, 40, 80])
        } else {
            Rgb([250, 250, 250])
        }
    })
}

#[test]
fn a_tall_page_becomes_strips_side_by_side_within_the_sheet() {
    let desktop = sheet(&page(1440, 6000, 300));
    assert!(desktop.width() <= SHEET_MAX);
    assert!(desktop.height() <= SHEET_MAX + SHEET_MAX / 4);
    assert!(desktop.width() > desktop.height() / 2, "not a sliver");

    let phone = sheet(&page(390, 15_000, 400));
    assert!(phone.width() <= SHEET_MAX);
    assert!(phone.height() <= SHEET_MAX + SHEET_MAX / 4);

    let short = sheet(&page(1440, 900, 300));
    assert_eq!(
        short.width(),
        1440,
        "a short page is one strip at full width"
    );
}

#[test]
fn sheets_for_the_model_are_bounded_pngs() {
    let bytes = sheet_png(&page(1440, 4000, 200)).expect("png");
    assert!(bytes.len() <= MAX_MODEL_PNG_BYTES);
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
}

#[test]
fn stored_copies_are_scaled_jpegs() {
    let png = file_png(&page(1440, 2000, 100)).unwrap();
    let copy = stored_copy(&png, Width::Desktop).unwrap();
    let back = decode(&copy).unwrap();
    assert_eq!(back.width(), 720);
    assert_eq!(back.height(), 1000);
    assert!((stored_scale(Width::Desktop) - 0.5).abs() < 1e-9);
    assert!((stored_scale(Width::Phone) - 1.0).abs() < 1e-9);
}

#[test]
fn similar_regions_score_higher_than_different_ones() {
    let a = page(400, 300, 50);
    let same = page(400, 300, 50);
    let shifted = page(400, 300, 75);
    let blank = RgbImage::from_pixel(400, 300, Rgb([255, 255, 255]));
    let identical = similarity(&a, &same);
    assert!(identical > 0.99, "{identical}");
    assert!(similarity(&a, &shifted) < identical);
    assert!(similarity(&a, &blank) < 0.6, "{}", similarity(&a, &blank));
}

#[test]
fn regions_are_cut_from_css_boxes_at_the_stored_scale() {
    let image = page(720, 1000, 100);
    let cut = region(
        &image,
        Rect {
            x: 0,
            y: 200,
            w: 1440,
            h: 400,
        },
        0.5,
    )
    .unwrap();
    assert_eq!(cut.dimensions(), (720, 200));
    let off_page = Rect {
        x: 0,
        y: 5000,
        w: 100,
        h: 100,
    };
    assert!(region(&image, off_page, 0.5).is_none());
}

#[test]
fn side_by_side_puts_both_at_one_width() {
    let joined = side_by_side(&page(720, 1000, 100), &page(1440, 600, 100));
    assert_eq!(joined.width(), 720 * 2 + 12);
    assert_eq!(joined.height(), 1000);
}
