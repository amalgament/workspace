//! Scoring a rebuild against the original, section by section.
//!
//! Each original section is paired with the rebuild's section that best
//! matches its role and place on the page, in order. A pair scores on how
//! alike the two look ([`imaging::similarity`] of their screenshots) and how
//! alike their boxes are (left edge, width, height). An original section with
//! no partner scores 0. A width's score is the sections' scores weighted by
//! their height; the overall score weighs desktop 0.6 and phone 0.4. The worst
//! pairs are described in words from their computed styles.

#[cfg(test)]
mod test;

use image::RgbImage;
use serde::Serialize;

use super::color;
use super::imaging;
use super::limits::MAX_DIFFERENCES;
use super::models::{Section, Width};

/// Weight of looks against layout in a section's score.
const LOOKS_WEIGHT: f64 = 0.55;
/// The overall score's weight of the desktop score.
const DESKTOP_WEIGHT: f64 = 0.6;

/// One page at one width, as compared.
#[derive(Debug, Clone)]
pub struct Side<'a> {
    /// Its sections.
    pub sections: &'a [Section],
    /// Its screenshot at [`imaging::stored_width`].
    pub image: &'a RgbImage,
}

/// One original section's result.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SectionScore {
    /// Its place among the original's sections, from 1.
    pub section: usize,
    /// Its role.
    pub role: String,
    /// 0 to 1.
    pub score: f64,
    /// How alike the two look, 0 to 1.
    pub looks: f64,
    /// How alike their boxes are, 0 to 1.
    pub layout: f64,
    /// What differs, in words.
    pub differences: Vec<String>,
}

/// One width's result.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WidthScore {
    /// Which width.
    pub width: Width,
    /// 0 to 1.
    pub score: f64,
    /// Per original section, top to bottom.
    pub sections: Vec<SectionScore>,
    /// Sections the rebuild has that the original does not.
    pub extra_sections: usize,
}

/// Score `rebuild` against `original` at `width`.
pub fn score_width(width: Width, original: &Side<'_>, rebuild: &Side<'_>) -> WidthScore {
    let scale = imaging::stored_scale(width);
    let page_width = f64::from(width.pixels());
    let original_height = page_height(original.sections);
    let rebuild_height = page_height(rebuild.sections);

    // Pair in order: each original section takes the best of the rebuild's
    // next few unpaired sections, by role and relative place on the page.
    let mut next = 0usize;
    let mut paired = 0usize;
    let mut scores = Vec::with_capacity(original.sections.len());
    for (index, section) in original.sections.iter().enumerate() {
        let place = f64::from(section.rect.y) / original_height;
        let partner = rebuild
            .sections
            .iter()
            .enumerate()
            .skip(next)
            .take(4)
            .map(|(at, candidate)| {
                let candidate_place = f64::from(candidate.rect.y) / rebuild_height;
                let role = if candidate.role == section.role {
                    0.0
                } else {
                    0.5
                };
                (at, role + (candidate_place - place).abs())
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, cost)| *cost < 0.9)
            .map(|(at, _)| at);

        let Some(at) = partner else {
            scores.push(SectionScore {
                section: index + 1,
                role: section.role.clone(),
                score: 0.0,
                looks: 0.0,
                layout: 0.0,
                differences: vec!["it is missing from the rebuild".to_owned()],
            });
            continue;
        };
        next = at + 1;
        paired += 1;
        let Some(built) = rebuild.sections.get(at) else {
            continue;
        };

        let looks = match (
            imaging::region(original.image, section.rect, scale),
            imaging::region(rebuild.image, built.rect, scale),
        ) {
            (Some(a), Some(b)) => imaging::similarity(&a, &b),
            _ => 0.0,
        };
        let layout = layout_likeness(section, built, page_width);
        scores.push(SectionScore {
            section: index + 1,
            role: section.role.clone(),
            score: LOOKS_WEIGHT * looks + (1.0 - LOOKS_WEIGHT) * layout,
            looks,
            layout,
            differences: differences(section, built),
        });
    }

    let weights: f64 = original
        .sections
        .iter()
        .map(|section| f64::from(section.rect.h.max(1)))
        .sum();
    let score = if weights > 0.0 {
        scores
            .iter()
            .zip(original.sections)
            .map(|(score, section)| score.score * f64::from(section.rect.h.max(1)))
            .sum::<f64>()
            / weights
    } else {
        0.0
    };
    WidthScore {
        width,
        score,
        sections: scores,
        extra_sections: rebuild.sections.len().saturating_sub(paired),
    }
}

fn page_height(sections: &[Section]) -> f64 {
    sections
        .iter()
        .map(|section| f64::from(section.rect.y + section.rect.h))
        .fold(1.0, f64::max)
}

/// How alike two boxes are: left edge and width against the page, and
/// height against the larger of the two.
fn layout_likeness(original: &Section, rebuild: &Section, page_width: f64) -> f64 {
    let left =
        1.0 - (f64::from(original.content.x - rebuild.content.x).abs() / page_width).min(1.0);
    let width =
        1.0 - (f64::from(original.content.w - rebuild.content.w).abs() / page_width).min(1.0);
    let (a, b) = (
        f64::from(original.rect.h.max(1)),
        f64::from(rebuild.rect.h.max(1)),
    );
    let height = a.min(b) / a.max(b);
    0.25 * left + 0.25 * width + 0.5 * height
}

fn colors_differ(a: &str, b: &str) -> bool {
    match (color::parse(a), color::parse(b)) {
        (Some(a), Some(b)) => a.distance(b) > 0.08,
        _ => a != b,
    }
}

fn sides(values: [i32; 4]) -> String {
    format!("{} {} {} {}", values[0], values[1], values[2], values[3])
}

/// What differs between an original section and its partner, in words, the
/// original's value first.
fn differences(original: &Section, rebuild: &Section) -> Vec<String> {
    let mut found = Vec::new();

    let (a, b) = (original.rect.h, rebuild.rect.h);
    if a > 0 && (f64::from((a - b).abs()) / f64::from(a)) > 0.12 {
        let word = if b > a { "taller" } else { "shorter" };
        found.push(format!(
            "the rebuild is {}px {word} ({b}px, the original {a}px)",
            (a - b).abs()
        ));
    }
    if original
        .padding
        .iter()
        .zip(rebuild.padding)
        .any(|(a, b)| (a - b).abs() > 8)
    {
        found.push(format!(
            "padding should be {} (it is {})",
            sides(original.padding),
            sides(rebuild.padding)
        ));
    }
    if (original.content.w - rebuild.content.w).abs() > 40 {
        found.push(format!(
            "the content column should be {}px wide (it is {}px)",
            original.content.w, rebuild.content.w
        ));
    }
    if colors_differ(&original.background, &rebuild.background) {
        found.push(format!(
            "background should be {} (it is {})",
            color::readable(&original.background),
            color::readable(&rebuild.background)
        ));
    }
    if original.background_image.is_some() && rebuild.background_image.is_none() {
        found.push("the original has a background image here".to_owned());
    }
    if original.layout != rebuild.layout || original.columns != rebuild.columns {
        found.push(format!(
            "layout should be {} with {} side by side (it is {} with {})",
            original.layout, original.columns, rebuild.layout, rebuild.columns
        ));
    }
    if (original.gap - rebuild.gap).abs() > 8 {
        found.push(format!(
            "gap should be {}px (it is {}px)",
            original.gap, rebuild.gap
        ));
    }
    match (&original.heading, &rebuild.heading) {
        (Some(a), Some(b)) => {
            if (a.font.size - b.font.size).abs() > 3 || (a.font.weight - b.font.weight).abs() >= 200
            {
                found.push(format!(
                    "heading should be {}px weight {} (it is {}px weight {})",
                    a.font.size, a.font.weight, b.font.size, b.font.weight
                ));
            }
            if first_family(&a.font.family) != first_family(&b.font.family) {
                found.push(format!(
                    "heading font should be {} (it is {})",
                    a.font.family, b.font.family
                ));
            }
            if colors_differ(&a.color, &b.color) {
                found.push(format!(
                    "heading color should be {} (it is {})",
                    color::readable(&a.color),
                    color::readable(&b.color)
                ));
            }
        }
        (Some(a), None) => found.push(format!(
            "the heading \"{}\" is missing",
            a.text.chars().take(60).collect::<String>()
        )),
        _ => {}
    }
    if first_family(&original.font.family) != first_family(&rebuild.font.family) {
        found.push(format!(
            "body font should be {} (it is {})",
            original.font.family, rebuild.font.family
        ));
    }
    if let (Some(a), Some(b)) = (original.buttons.first(), rebuild.buttons.first()) {
        if colors_differ(&a.background, &b.background) || a.radius != b.radius {
            found.push(format!(
                "buttons should be {} with radius {} (they are {} with radius {})",
                color::readable(&a.background),
                a.radius,
                color::readable(&b.background),
                b.radius
            ));
        }
    } else if !original.buttons.is_empty() && rebuild.buttons.is_empty() {
        found.push(format!(
            "its {} button(s) are missing",
            original.buttons.len()
        ));
    }
    if original.images > 0 && rebuild.images == 0 {
        found.push(format!("its {} image(s) are missing", original.images));
    }
    found
}

fn first_family(stack: &str) -> String {
    stack
        .split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase()
}

/// The overall score from the two widths.
pub fn overall(desktop: f64, phone: f64) -> f64 {
    DESKTOP_WEIGHT * desktop + (1.0 - DESKTOP_WEIGHT) * phone
}

/// The worst sections across widths, in words, worst first.
pub fn worst(widths: &[WidthScore]) -> Vec<String> {
    let mut all: Vec<(f64, String)> = widths
        .iter()
        .flat_map(|width| {
            width
                .sections
                .iter()
                .filter(|section| section.score < 0.97)
                .map(move |section| {
                    let what = if section.differences.is_empty() {
                        "it looks different in the screenshot".to_owned()
                    } else {
                        section.differences.join("; ")
                    };
                    (
                        section.score,
                        format!(
                            "{}, section {} ({}, score {:.2}): {what}",
                            width.width.label(),
                            section.section,
                            section.role,
                            section.score
                        ),
                    )
                })
        })
        .collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    all.into_iter()
        .take(MAX_DIFFERENCES)
        .map(|(_, text)| text)
        .collect()
}
