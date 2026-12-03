//! A live website's look, as read from its public page and stylesheets.

use serde::Serialize;

/// How a site looks, for building a page in its style.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SiteStyle {
    /// The page read, after redirects.
    pub url: String,
    /// Its title.
    pub title: Option<String>,
    /// The most likely logo image.
    pub logo_url: Option<String>,
    /// The site icon.
    pub icon_url: Option<String>,
    /// The social preview image.
    pub preview_image_url: Option<String>,
    /// The browser theme color the page declares.
    pub theme_color: Option<String>,
    /// Colors by how often the CSS uses them, most used first.
    pub colors: Vec<ColorUse>,
    /// Named roles: page background, text, links, buttons, headings.
    pub roles: Vec<ColorRole>,
    /// CSS custom properties on the root that hold a color or a font.
    pub variables: Vec<CssVariable>,
    /// Font families by use, most used first.
    pub fonts: Vec<FontUse>,
    /// Stylesheets that load web fonts (Google Fonts, Adobe Fonts...).
    pub font_links: Vec<String>,
    /// Heading styles (h1 to h3).
    pub headings: Vec<ElementStyle>,
    /// Button styles.
    pub buttons: Vec<ElementStyle>,
    /// The navigation's links, in order.
    pub nav: Vec<SiteLink>,
    /// The footer's links, in order.
    pub footer: Vec<SiteLink>,
    /// The footer's text, shortened.
    pub footer_text: Option<String>,
    /// What could not be read, in plain words.
    pub notes: Vec<String>,
}

/// A color and how many declarations use it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ColorUse {
    /// The color as written, lower case.
    pub value: String,
    /// Declarations that use it.
    pub uses: u32,
}

/// A color with the role it plays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ColorRole {
    /// The role, e.g. `page background` or `button text`.
    pub role: String,
    /// The color.
    pub value: String,
}

/// A root custom property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CssVariable {
    /// Its name, with the leading `--`.
    pub name: String,
    /// Its value.
    pub value: String,
}

/// A font family and where it is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FontUse {
    /// The family stack as written.
    pub family: String,
    /// Declarations that use it.
    pub uses: u32,
    /// Where: `body`, `headings`, `buttons`, or `elsewhere`.
    pub used_for: Vec<String>,
}

/// One element's style rule, reduced to the properties that carry a look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ElementStyle {
    /// The selector.
    pub selector: String,
    /// The kept declarations, as `property: value`.
    pub declarations: Vec<String>,
}

/// A link in the navigation or footer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SiteLink {
    /// Its text.
    pub text: String,
    /// Where it goes, absolute.
    pub href: String,
}

/// Why a site could not be read.
#[derive(Debug, thiserror::Error)]
pub enum StyleError {
    /// Not a public http(s) address.
    #[error(
        "that is not a public web address. Give the site's address, like https://www.example.com"
    )]
    BadUrl,
    /// The site refused or did not answer.
    #[error("the site could not be read: {0}")]
    Unreachable(String),
    /// The page is not HTML.
    #[error("that address is not a web page")]
    NotAPage,
}
