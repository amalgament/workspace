use image::Rgb;

use super::*;
use crate::domain::models::{Font, Heading, Rect};

fn section(role: &str, y: i32, h: i32, padding: i32, background: &str) -> Section {
    Section {
        role: role.to_owned(),
        tag: "section".to_owned(),
        rect: Rect {
            x: 0,
            y,
            w: 1440,
            h,
        },
        content: Rect {
            x: 240,
            y,
            w: 960,
            h,
        },
        background: background.to_owned(),
        padding: [padding, 32, padding, 32],
        layout: "block".to_owned(),
        font: Font {
            family: "Inter, sans-serif".to_owned(),
            size: 16,
            weight: 400,
            line_height: 24,
        },
        heading: Some(Heading {
            tag: "h2".to_owned(),
            text: "Title".to_owned(),
            font: Font {
                family: "Inter".to_owned(),
                size: 40,
                weight: 700,
                line_height: 48,
            },
            color: "rgb(0, 0, 0)".to_owned(),
            ..Heading::default()
        }),
        ..Section::default()
    }
}

/// A page drawn from its sections: each band filled with its background,
/// at the stored desktop scale (half).
fn draw(sections: &[Section]) -> RgbImage {
    let height = sections
        .iter()
        .map(|s| s.rect.y + s.rect.h)
        .max()
        .unwrap_or(1);
    let mut image = RgbImage::from_pixel(720, (height / 2) as u32, Rgb([255, 255, 255]));
    for s in sections {
        let fill = color::parse(&s.background).unwrap();
        for y in (s.rect.y / 2)..((s.rect.y + s.rect.h) / 2) {
            for x in 0..720 {
                // A dark stripe in each band gives it structure.
                let stripe = x % 90 < 10 && y % 40 < 20;
                let pixel = if stripe {
                    Rgb([30, 30, 30])
                } else {
                    Rgb([fill.r, fill.g, fill.b])
                };
                image.put_pixel(x, y as u32, pixel);
            }
        }
    }
    image
}

fn original() -> Vec<Section> {
    vec![
        section("header", 0, 100, 16, "rgb(255, 255, 255)"),
        section("hero", 100, 600, 96, "rgb(11, 37, 69)"),
        section("section", 700, 500, 64, "rgb(245, 245, 240)"),
        section("footer", 1200, 300, 48, "rgb(20, 20, 20)"),
    ]
}

#[test]
fn an_exact_rebuild_passes_and_names_nothing() {
    let sections = original();
    let image = draw(&sections);
    let side = Side {
        sections: &sections,
        image: &image,
    };
    let result = score_width(Width::Desktop, &side, &side);
    assert!(result.score > 0.98, "{}", result.score);
    assert!(result.sections.iter().all(|s| s.differences.is_empty()));
    assert!(worst(&[result]).is_empty());
}

#[test]
fn a_wrong_hero_scores_lowest_and_says_why() {
    let sections = original();
    let image = draw(&sections);
    let mut rebuilt = original();
    // The hero is shorter, padded less and white, and everything below it
    // moves up.
    rebuilt[1] = section("hero", 100, 360, 40, "rgb(255, 255, 255)");
    rebuilt[2].rect.y = 460;
    rebuilt[3].rect.y = 960;
    let rebuilt_image = draw(&rebuilt);
    let result = score_width(
        Width::Desktop,
        &Side {
            sections: &sections,
            image: &image,
        },
        &Side {
            sections: &rebuilt,
            image: &rebuilt_image,
        },
    );
    let hero = &result.sections[1];
    assert!(result.score < 0.9, "{}", result.score);
    let lowest = result
        .sections
        .iter()
        .min_by(|a, b| a.score.total_cmp(&b.score))
        .unwrap();
    assert_eq!(lowest.role, "hero");
    let words = hero.differences.join("; ");
    assert!(words.contains("240px shorter"), "{words}");
    assert!(words.contains("padding should be 96 32 96 32"), "{words}");
    assert!(words.contains("background should be #0b2545"), "{words}");
    let named = worst(std::slice::from_ref(&result));
    assert!(
        named[0].starts_with("Desktop, section 2 (hero"),
        "{named:?}"
    );
}

#[test]
fn a_missing_section_scores_zero() {
    let sections = original();
    let image = draw(&sections);
    let rebuilt: Vec<Section> = vec![sections[0].clone(), sections[3].clone()];
    let rebuilt_image = draw(&sections);
    let result = score_width(
        Width::Desktop,
        &Side {
            sections: &sections,
            image: &image,
        },
        &Side {
            sections: &rebuilt,
            image: &rebuilt_image,
        },
    );
    assert!(
        result
            .sections
            .iter()
            .any(|s| s.score == 0.0 && s.differences == ["it is missing from the rebuild"])
    );
    assert!((overall(1.0, 0.0) - 0.6).abs() < 1e-9);
}
