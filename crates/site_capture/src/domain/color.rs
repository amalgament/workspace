//! Computed colors (`rgb(...)`, `rgba(...)`, `#rrggbb`): read, compared and
//! written as hex.

#[cfg(test)]
mod test;

use nom::{
    IResult, Parser,
    branch::alt,
    bytes::complete::{tag, take_while_m_n},
    character::complete::{char, multispace0},
    combinator::{all_consuming, map_res, opt},
    number::complete::double,
    sequence::{delimited, preceded},
};

/// A color with its alpha, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    /// Red, 0 to 255.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// Alpha, 0 (clear) to 1.
    pub a: f64,
}

impl Rgba {
    /// Whether nothing is painted.
    pub fn is_clear(self) -> bool {
        self.a < 0.01
    }

    /// `#rrggbb`, with the alpha as a percentage when it is not opaque.
    pub fn hex(self) -> String {
        let hex = format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b);
        if self.a >= 0.995 {
            hex
        } else {
            format!("{hex} at {}%", (self.a * 100.0).round())
        }
    }

    /// How far apart two colors look, 0 (same) to 1 (black and white),
    /// weighted for the eye.
    pub fn distance(self, other: Rgba) -> f64 {
        let dr = f64::from(self.r) - f64::from(other.r);
        let dg = f64::from(self.g) - f64::from(other.g);
        let db = f64::from(self.b) - f64::from(other.b);
        let weighted = (2.0 * dr * dr + 4.0 * dg * dg + 3.0 * db * db).sqrt();
        (weighted / (9.0f64 * 255.0 * 255.0).sqrt()).min(1.0)
    }
}

fn channel(input: &str) -> IResult<&str, u8> {
    map_res(delimited(multispace0, double, multispace0), |value: f64| {
        if (0.0..=255.0).contains(&value) {
            // Checked to be within 0..=255, so the cast keeps the value.
            Ok(value.round() as u8)
        } else {
            Err(())
        }
    })
    .parse(input)
}

/// A comma, or nothing when the channels are space separated (a channel
/// already took the spaces around it).
fn separator(input: &str) -> IResult<&str, Option<char>> {
    opt(char(',')).parse(input)
}

fn functional(input: &str) -> IResult<&str, Rgba> {
    let (input, _) = alt((tag("rgba("), tag("rgb("))).parse(input)?;
    let (input, r) = channel(input)?;
    let (input, _) = separator(input)?;
    let (input, g) = channel(input)?;
    let (input, _) = separator(input)?;
    let (input, b) = channel(input)?;
    let (input, a) = opt(preceded(
        alt((char(','), char('/'))),
        delimited(multispace0, double, multispace0),
    ))
    .parse(input)?;
    let (input, _) = char(')').parse(input)?;
    Ok((
        input,
        Rgba {
            r,
            g,
            b,
            a: a.unwrap_or(1.0).clamp(0.0, 1.0),
        },
    ))
}

fn hex_pair(input: &str) -> IResult<&str, u8> {
    map_res(
        take_while_m_n(2, 2, |c: char| c.is_ascii_hexdigit()),
        |pair: &str| u8::from_str_radix(pair, 16),
    )
    .parse(input)
}

fn hex(input: &str) -> IResult<&str, Rgba> {
    let (input, _) = char('#').parse(input)?;
    let (input, (r, g, b)) = (hex_pair, hex_pair, hex_pair).parse(input)?;
    Ok((input, Rgba { r, g, b, a: 1.0 }))
}

/// Read a computed color; `transparent` is clear black. Anything else
/// (`currentcolor`, a gradient) is `None`.
pub fn parse(value: &str) -> Option<Rgba> {
    let value = value.trim().to_ascii_lowercase();
    if value == "transparent" {
        return Some(Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 0.0,
        });
    }
    all_consuming(alt((functional, hex)))
        .parse(value.as_str())
        .ok()
        .map(|(_, color)| color)
}

/// A computed color as hex, or as written when it can't be read.
pub fn readable(value: &str) -> String {
    parse(value).map_or_else(|| value.to_owned(), Rgba::hex)
}
