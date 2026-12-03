//! What a capture holds: each page at desktop and phone width as the browser
//! drew it (screenshot, section outline, text) and the site's assets.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A capture's id.
pub type CaptureId = Uuid;

/// The two widths every page is drawn at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Width {
    /// 1440 CSS pixels.
    Desktop,
    /// 390 CSS pixels, with a phone browser's name.
    Phone,
}

impl Width {
    /// Both widths, desktop first.
    pub const ALL: [Width; 2] = [Width::Desktop, Width::Phone];

    /// The viewport width in CSS pixels.
    pub fn pixels(self) -> u32 {
        match self {
            Self::Desktop => 1440,
            Self::Phone => 390,
        }
    }

    /// The viewport height in CSS pixels, before the full page is drawn.
    pub fn viewport_height(self) -> u32 {
        match self {
            Self::Desktop => 900,
            Self::Phone => 844,
        }
    }

    /// How it reads in words.
    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Phone => "Phone",
        }
    }
}

/// A box on the page in CSS pixels, from the top of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    /// Left edge.
    #[serde(default)]
    pub x: i32,
    /// Top edge.
    #[serde(default)]
    pub y: i32,
    /// Width.
    #[serde(default)]
    pub w: i32,
    /// Height.
    #[serde(default)]
    pub h: i32,
}

/// A font as computed by the browser.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Font {
    /// The family stack.
    #[serde(default)]
    pub family: String,
    /// Size in pixels.
    #[serde(default)]
    pub size: i32,
    /// Weight, 100 to 900.
    #[serde(default)]
    pub weight: i32,
    /// Line height in pixels; 0 when the browser's normal.
    #[serde(default)]
    pub line_height: i32,
}

/// A section's main heading.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Heading {
    /// Its tag, h1 to h3.
    #[serde(default)]
    pub tag: String,
    /// Its text, shortened.
    #[serde(default)]
    pub text: String,
    /// Its font.
    #[serde(default)]
    pub font: Font,
    /// Its color.
    #[serde(default)]
    pub color: String,
    /// `uppercase` and the like, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<String>,
    /// Letter spacing, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<String>,
}

/// A button or button-looking link.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Button {
    /// Its text.
    #[serde(default)]
    pub text: String,
    /// Its background color.
    #[serde(default)]
    pub background: String,
    /// Its text color.
    #[serde(default)]
    pub color: String,
    /// Its border, as written (`1px solid rgb(...)`), when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    /// Corner radius.
    #[serde(default)]
    pub radius: String,
    /// Padding top, right, bottom, left.
    #[serde(default)]
    pub padding: [i32; 4],
    /// Its font.
    #[serde(default)]
    pub font: Font,
    /// Its box.
    #[serde(default)]
    pub rect: Rect,
}

/// One horizontal band of the page (header, hero, a content section,
/// footer), as the browser laid it out.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Section {
    /// `header`, `nav`, `hero`, `section`, `form` or `footer`.
    #[serde(default)]
    pub role: String,
    /// The element's tag.
    #[serde(default)]
    pub tag: String,
    /// Its id or first class, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its box.
    #[serde(default)]
    pub rect: Rect,
    /// The box of the content inside it (the centered column).
    #[serde(default)]
    pub content: Rect,
    /// Its background color (the nearest one painted, when its own is clear).
    #[serde(default)]
    pub background: String,
    /// Its background image or gradient, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_image: Option<String>,
    /// Its text color.
    #[serde(default)]
    pub color: String,
    /// Padding top, right, bottom, left.
    #[serde(default)]
    pub padding: [i32; 4],
    /// The gap between its items, when it is a flex or grid.
    #[serde(default)]
    pub gap: i32,
    /// `block`, `flex row`, `flex column` or `grid` with its columns.
    #[serde(default)]
    pub layout: String,
    /// How many items sit side by side in its first row.
    #[serde(default)]
    pub columns: i32,
    /// Alignment of its items and text, as computed.
    #[serde(default)]
    pub align: String,
    /// Its body font.
    #[serde(default)]
    pub font: Font,
    /// Its first heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<Heading>,
    /// Up to three buttons.
    #[serde(default)]
    pub buttons: Vec<Button>,
    /// Images in it, background images included.
    #[serde(default)]
    pub images: i32,
    /// Its text, shortened.
    #[serde(default)]
    pub text: String,
}

/// A link on a page.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageLink {
    /// Where it goes, absolute.
    #[serde(default)]
    pub href: String,
    /// Its text.
    #[serde(default)]
    pub text: String,
    /// Whether it sits in the header or navigation.
    #[serde(default)]
    pub nav: bool,
}

/// What kind of file an asset is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum AssetKind {
    /// A raster image.
    Image,
    /// An SVG file.
    Svg,
    /// A site or touch icon.
    Icon,
    /// A web font file.
    Font,
    /// A video.
    Video,
    /// A stylesheet.
    Stylesheet,
}

impl AssetKind {
    /// Whether a capture downloads it: images, icons, fonts and stylesheets.
    /// Videos are only listed.
    pub fn is_downloaded(self) -> bool {
        !matches!(self, Self::Video)
    }
}

/// An asset the site uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    /// Where the site loads it from.
    pub url: String,
    /// What it is.
    pub kind: AssetKind,
    /// The workspace file holding the person's copy, when it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    /// Its size in bytes, when it was downloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// Why no copy was saved, when none was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One page at one width.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// The full page height in CSS pixels.
    pub page_height: i32,
    /// The workspace file holding the full-page screenshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_file_id: Option<String>,
    /// The page's bands, top to bottom.
    pub sections: Vec<Section>,
}

/// One page of the site.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageCapture {
    /// The page's address, after redirects.
    pub url: String,
    /// Its title.
    pub title: String,
    /// Its meta description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// At 1440 pixels.
    pub desktop: View,
    /// At 390 pixels.
    pub phone: View,
    /// Its visible text, shortened.
    pub text: String,
    /// Its navigation links.
    pub nav: Vec<PageLink>,
}

impl PageCapture {
    /// The view at `width`.
    pub fn view(&self, width: Width) -> &View {
        match width {
            Width::Desktop => &self.desktop,
            Width::Phone => &self.phone,
        }
    }
}

/// How the person's control of a site was shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OwnershipProof {
    /// The business connected a hostname on the same domain.
    ConnectedDomain {
        /// The connected hostname.
        hostname: String,
    },
    /// The DNS TXT record the business was asked to add is there.
    DnsRecord,
    /// The person said they own it, and it is on their email's domain.
    EmailDomain,
}

/// A finished capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SiteCapture {
    /// Its id, for ReadSiteCapture, ComparePage and ImportSite.
    pub id: CaptureId,
    /// The address asked for.
    pub url: String,
    /// The site's domain (its name without `www.`).
    pub site: String,
    /// The workspace folder holding its screenshots and assets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    /// How the person's control was shown.
    pub proof: OwnershipProof,
    /// The pages, the asked-for one first.
    pub pages: Vec<PageCapture>,
    /// Every image, icon, font, stylesheet and video the pages load.
    pub assets: Vec<Asset>,
    /// Inline SVG drawings in the pages (they have no address to save).
    pub inline_svgs: u32,
    /// What could not be captured, in plain words.
    pub notes: Vec<String>,
}

/// What a page is compared against: the original screenshot and outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredShot {
    /// Which page, by its place in the capture.
    pub page: usize,
    /// Which width.
    pub width: Width,
    /// The screenshot scaled to [`crate::domain::imaging::stored_width`],
    /// as JPEG.
    pub jpeg: Vec<u8>,
}
