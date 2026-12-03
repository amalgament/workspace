//! The platforms a post can go to, one row each: the Composio toolkit and
//! actions that publish to it, what it requires, and its limits. Adding a
//! platform is a row in [`PLATFORMS`] plus a builder that turns a post into
//! its Composio calls.
//!
//! Action slugs and fields were checked against Composio's tool schemas
//! (`COMPOSIO_GET_TOOL_SCHEMAS`, 2026-11-27). Composio has no Bluesky or
//! Mastodon toolkit, so neither is here. YouTube, X media and LinkedIn images
//! take only Composio-hosted file objects, not URLs, so those posts carry
//! text (and links) only until files are uploaded to Composio first.

#[cfg(test)]
mod test;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A social platform a post can go to.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::EnumIter,
)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Platform {
    /// A Facebook Page.
    Facebook,
    /// An Instagram business or creator account.
    Instagram,
    /// A LinkedIn member or company page.
    Linkedin,
    /// X (Twitter).
    Twitter,
    /// Threads.
    Threads,
    /// TikTok (video).
    Tiktok,
    /// Pinterest (a Pin on a board).
    Pinterest,
    /// A Google Business Profile location.
    GoogleBusinessProfile,
    /// A subreddit.
    Reddit,
}

/// What kind of media a platform needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaNeed {
    /// Text alone is fine; media is optional.
    Optional,
    /// At least one image or video.
    Required,
    /// Exactly one video.
    Video,
    /// Media cannot be attached through Composio yet; any is refused.
    Unsupported,
}

/// How a platform takes a post's link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkUse {
    /// In its own field.
    Field,
    /// Appended to the text, so it counts toward the limit.
    InText,
}

/// One platform's row.
#[derive(Debug, Clone, Copy)]
pub struct PlatformSpec {
    /// The platform.
    pub platform: Platform,
    /// Its name, for people.
    pub label: &'static str,
    /// The Composio toolkit (connected app) slug whose account posts.
    pub toolkit: &'static str,
    /// Every Composio action a post may call, in call order.
    pub actions: &'static [&'static str],
    /// Most characters in the text.
    pub text_limit: usize,
    /// Whether a title is required (and its limit when one is used).
    pub title: Option<usize>,
    /// The destination it needs (`None` posts as the connected account),
    /// described for people and the AI.
    pub destination: Option<&'static str>,
    /// What media it needs.
    pub media: MediaNeed,
    /// Most media items in one post.
    pub max_media: usize,
    /// How it takes a link.
    pub link: LinkUse,
}

/// Every platform, in the order people see them.
pub const PLATFORMS: &[PlatformSpec] = &[
    PlatformSpec {
        platform: Platform::Facebook,
        label: "Facebook Page",
        toolkit: "facebook",
        actions: &[
            "FACEBOOK_CREATE_POST",
            "FACEBOOK_CREATE_PHOTO_POST",
            "FACEBOOK_CREATE_MULTI_PHOTO_POST",
            "FACEBOOK_CREATE_VIDEO_POST",
        ],
        text_limit: 63_206,
        title: None,
        destination: Some("the Facebook Page id (numeric)"),
        media: MediaNeed::Optional,
        max_media: 10,
        link: LinkUse::Field,
    },
    PlatformSpec {
        platform: Platform::Instagram,
        label: "Instagram",
        toolkit: "instagram",
        actions: &[
            "INSTAGRAM_POST_IG_USER_MEDIA",
            "INSTAGRAM_CREATE_CAROUSEL_CONTAINER",
            "INSTAGRAM_POST_IG_USER_MEDIA_PUBLISH",
        ],
        text_limit: 2_200,
        title: None,
        destination: None,
        media: MediaNeed::Required,
        max_media: 10,
        link: LinkUse::InText,
    },
    PlatformSpec {
        platform: Platform::Linkedin,
        label: "LinkedIn",
        toolkit: "linkedin",
        actions: &["LINKEDIN_CREATE_LINKED_IN_POST"],
        text_limit: 3_000,
        title: None,
        destination: Some("the author URN: urn:li:person:{id} or urn:li:organization:{id}"),
        media: MediaNeed::Unsupported,
        max_media: 0,
        link: LinkUse::InText,
    },
    PlatformSpec {
        platform: Platform::Twitter,
        label: "X",
        toolkit: "twitter",
        actions: &["TWITTER_CREATION_OF_A_POST"],
        text_limit: 280,
        title: None,
        destination: None,
        media: MediaNeed::Unsupported,
        max_media: 0,
        link: LinkUse::InText,
    },
    PlatformSpec {
        platform: Platform::Threads,
        label: "Threads",
        toolkit: "threads",
        actions: &["THREADS_CREATE_POST"],
        text_limit: 500,
        title: None,
        destination: None,
        media: MediaNeed::Optional,
        max_media: 20,
        link: LinkUse::Field,
    },
    PlatformSpec {
        platform: Platform::Tiktok,
        label: "TikTok",
        toolkit: "tiktok",
        actions: &["TIKTOK_PUBLISH_VIDEO"],
        text_limit: 2_200,
        title: None,
        destination: None,
        media: MediaNeed::Video,
        max_media: 1,
        link: LinkUse::InText,
    },
    PlatformSpec {
        platform: Platform::Pinterest,
        label: "Pinterest",
        toolkit: "pinterest",
        actions: &["PINTEREST_CREATE_PIN"],
        text_limit: 500,
        title: Some(100),
        destination: Some("the board id"),
        media: MediaNeed::Required,
        max_media: 1,
        link: LinkUse::Field,
    },
    PlatformSpec {
        platform: Platform::GoogleBusinessProfile,
        label: "Google Business Profile",
        toolkit: "google_business_profile",
        actions: &["GOOGLE_BUSINESS_PROFILE_CREATE_LOCAL_POST"],
        text_limit: 1_500,
        title: None,
        destination: Some("the location name: accounts/{account}/locations/{location}"),
        media: MediaNeed::Optional,
        max_media: 1,
        link: LinkUse::Field,
    },
    PlatformSpec {
        platform: Platform::Reddit,
        label: "Reddit",
        toolkit: "reddit",
        actions: &["REDDIT_CREATE_REDDIT_POST"],
        text_limit: 40_000,
        title: Some(300),
        destination: Some("the subreddit, without r/"),
        media: MediaNeed::Unsupported,
        max_media: 0,
        link: LinkUse::Field,
    },
];

impl Platform {
    /// This platform's row.
    #[must_use]
    pub fn spec(self) -> &'static PlatformSpec {
        // Every variant has a row; the table test checks it.
        PLATFORMS
            .iter()
            .find(|spec| spec.platform == self)
            .unwrap_or(&PLATFORMS[0])
    }

    /// The platform whose Composio toolkit is `toolkit`.
    #[must_use]
    pub fn for_toolkit(toolkit: &str) -> Option<Self> {
        PLATFORMS
            .iter()
            .find(|spec| spec.toolkit == toolkit)
            .map(|spec| spec.platform)
    }
}

/// What a post holds for one platform, checked before it is saved.
#[derive(Debug, Clone, Copy)]
pub struct Draft<'post> {
    /// The text for this platform.
    pub text: &'post str,
    /// The title, if any.
    pub title: Option<&'post str>,
    /// The link, if any.
    pub link: Option<&'post str>,
    /// Where on the platform.
    pub destination: &'post str,
    /// How many media items.
    pub media: usize,
}

impl PlatformSpec {
    /// The characters the text takes on this platform, the link included
    /// when the platform puts it in the text.
    #[must_use]
    pub fn text_length(&self, text: &str, link: Option<&str>) -> usize {
        let text = text.chars().count();
        match (self.link, link) {
            (LinkUse::InText, Some(link)) if !link.is_empty() => text + 1 + link.chars().count(),
            _ => text,
        }
    }

    /// Every problem with `draft` on this platform, each as a fix in plain
    /// words; empty when it can go out.
    #[must_use]
    pub fn problems(&self, draft: Draft<'_>) -> Vec<String> {
        let label = self.label;
        let mut problems = Vec::new();

        let length = self.text_length(draft.text, draft.link);
        if length > self.text_limit {
            problems.push(format!(
                "{label} allows {} characters; this text is {length}. Shorten it or add a {label} version.",
                self.text_limit
            ));
        }
        if draft.text.trim().is_empty() && draft.media == 0 && draft.link.is_none() {
            problems.push(format!("{label} needs text, a link or media."));
        }

        if let Some(limit) = self.title {
            match draft.title.map(str::trim) {
                None | Some("") => problems.push(format!("{label} needs a title.")),
                Some(title) if title.chars().count() > limit => problems.push(format!(
                    "{label} titles allow {limit} characters; shorten the title."
                )),
                Some(_) => {}
            }
        }

        if let Some(described) = self.destination
            && draft.destination.trim().is_empty()
        {
            problems.push(format!("{label} needs {described}."));
        }

        match self.media {
            MediaNeed::Required if draft.media == 0 => {
                problems.push(format!("{label} needs an image or a video."));
            }
            MediaNeed::Video if draft.media != 1 => {
                problems.push(format!("{label} needs exactly one video."));
            }
            MediaNeed::Unsupported if draft.media > 0 => {
                problems.push(format!(
                    "Images and videos cannot be posted to {label} yet; remove them or post the text alone."
                ));
            }
            _ if draft.media > self.max_media && self.max_media > 0 => {
                problems.push(format!(
                    "{label} takes at most {} media items.",
                    self.max_media
                ));
            }
            _ => {}
        }
        problems
    }
}

/// A media file ready to post: a URL the platform can fetch for a short
/// while, and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFile {
    /// The fetchable URL.
    pub url: String,
    /// Image or video.
    pub kind: MediaKind,
}

/// Image or video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// A still image.
    Image,
    /// A video.
    Video,
}

/// One delivery, resolved, ready to turn into Composio calls.
#[derive(Debug, Clone)]
pub struct Outgoing<'post> {
    /// The text for this platform.
    pub text: &'post str,
    /// The title, if any.
    pub title: Option<&'post str>,
    /// The link, if any.
    pub link: Option<&'post str>,
    /// Where on the platform.
    pub destination: &'post str,
    /// Its media, ready to fetch.
    pub media: &'post [MediaFile],
}

/// One Composio call of a publish.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The action slug.
    pub action: &'static str,
    /// Its arguments.
    pub arguments: Value,
    /// The argument that takes the previous step's created id (Instagram's
    /// container id), if any.
    pub previous_id_into: Option<&'static str>,
}

impl Step {
    fn single(action: &'static str, arguments: Value) -> Self {
        Self {
            action,
            arguments,
            previous_id_into: None,
        }
    }
}

/// Where a created id may be in an action's answer, tried in order.
pub const ID_POINTERS: &[&str] = &[
    "/post_id",
    "/id",
    "/data/id",
    "/x_restli_id",
    "/name",
    "/publish_id",
    "/data/publish_id",
];

/// The created id in an action's answer, if it has one.
#[must_use]
pub fn created_id(answer: &Value) -> Option<String> {
    ID_POINTERS.iter().find_map(|pointer| {
        answer.pointer(pointer).and_then(|value| match value {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
    })
}

/// The text with the link appended, for platforms that take it in the text.
fn with_link(text: &str, link: Option<&str>) -> String {
    match link {
        Some(link) if !link.is_empty() && text.is_empty() => link.to_owned(),
        Some(link) if !link.is_empty() => format!("{text}\n{link}"),
        _ => text.to_owned(),
    }
}

/// The Composio calls that publish `post` on `platform`, or why it cannot go
/// out (a fix in plain words). Media kinds are checked here, once the files
/// are known.
pub fn steps(platform: Platform, post: &Outgoing<'_>) -> Result<Vec<Step>, String> {
    let images: Vec<&str> = post
        .media
        .iter()
        .filter(|file| file.kind == MediaKind::Image)
        .map(|file| file.url.as_str())
        .collect();
    let videos: Vec<&str> = post
        .media
        .iter()
        .filter(|file| file.kind == MediaKind::Video)
        .map(|file| file.url.as_str())
        .collect();

    match platform {
        Platform::Facebook => Ok(vec![facebook(post, &images, &videos)?]),
        Platform::Instagram => instagram(post, &images, &videos),
        Platform::Linkedin => Ok(vec![Step::single(
            "LINKEDIN_CREATE_LINKED_IN_POST",
            json!({
                "author": post.destination,
                "commentary": with_link(post.text, post.link),
                "visibility": "PUBLIC",
                "lifecycleState": "PUBLISHED",
            }),
        )]),
        Platform::Twitter => Ok(vec![Step::single(
            "TWITTER_CREATION_OF_A_POST",
            json!({ "text": with_link(post.text, post.link) }),
        )]),
        Platform::Threads => Ok(vec![threads(post, &images, &videos)]),
        Platform::Tiktok => {
            let [video] = videos.as_slice() else {
                return Err("TikTok needs exactly one video.".to_owned());
            };
            Ok(vec![Step::single(
                "TIKTOK_PUBLISH_VIDEO",
                json!({
                    "video_url": video,
                    "caption": with_link(post.text, post.link),
                    "privacy_level": "PUBLIC_TO_EVERYONE",
                }),
            )])
        }
        Platform::Pinterest => {
            let [image] = images.as_slice() else {
                return Err("Pinterest needs one image.".to_owned());
            };
            let mut arguments = json!({
                "board_id": post.destination,
                "title": post.title.unwrap_or_default(),
                "description": post.text,
                "media_source": { "source_type": "image_url", "url": image },
            });
            if let Some(link) = post.link {
                arguments["link"] = json!(link);
            }
            Ok(vec![Step::single("PINTEREST_CREATE_PIN", arguments)])
        }
        Platform::GoogleBusinessProfile => {
            if !videos.is_empty() {
                return Err("Google Business Profile posts take images only.".to_owned());
            }
            let mut arguments = json!({
                "location_name": post.destination,
                "language_code": "en",
                "topic_type": "STANDARD",
                "summary": post.text,
            });
            if let Some(link) = post.link {
                arguments["call_to_action"] = json!({ "action_type": "LEARN_MORE", "url": link });
            }
            if let Some(image) = images.first() {
                arguments["media"] = json!([{ "source_url": image, "media_format": "PHOTO" }]);
            }
            Ok(vec![Step::single(
                "GOOGLE_BUSINESS_PROFILE_CREATE_LOCAL_POST",
                arguments,
            )])
        }
        Platform::Reddit => {
            let subreddit = post.destination.trim().trim_start_matches("r/");
            let title = post.title.unwrap_or_default();
            let arguments = match post.link {
                Some(link) if post.text.trim().is_empty() => json!({
                    "subreddit": subreddit, "title": title, "kind": "link", "url": link,
                }),
                link => json!({
                    "subreddit": subreddit, "title": title, "kind": "self",
                    "text": with_link(post.text, link),
                }),
            };
            Ok(vec![Step::single("REDDIT_CREATE_REDDIT_POST", arguments)])
        }
    }
}

fn facebook(post: &Outgoing<'_>, images: &[&str], videos: &[&str]) -> Result<Step, String> {
    let page = post.destination;
    match (images, videos) {
        ([], []) => {
            let mut arguments = json!({ "page_id": page, "message": post.text });
            if let Some(link) = post.link {
                arguments["link"] = json!(link);
            }
            Ok(Step::single("FACEBOOK_CREATE_POST", arguments))
        }
        ([image], []) => Ok(Step::single(
            "FACEBOOK_CREATE_PHOTO_POST",
            json!({ "page_id": page, "url": image, "message": with_link(post.text, post.link) }),
        )),
        (images, []) => Ok(Step::single(
            "FACEBOOK_CREATE_MULTI_PHOTO_POST",
            json!({ "page_id": page, "photo_urls": images, "message": with_link(post.text, post.link) }),
        )),
        ([], [video]) => Ok(Step::single(
            "FACEBOOK_CREATE_VIDEO_POST",
            json!({ "page_id": page, "file_url": video, "description": with_link(post.text, post.link) }),
        )),
        _ => Err("A Facebook post takes images or one video, not both.".to_owned()),
    }
}

fn instagram(post: &Outgoing<'_>, images: &[&str], videos: &[&str]) -> Result<Vec<Step>, String> {
    let caption = with_link(post.text, post.link);
    let container = match (images, videos) {
        ([], []) => return Err("Instagram needs an image or a video.".to_owned()),
        ([image], []) => Step::single(
            "INSTAGRAM_POST_IG_USER_MEDIA",
            json!({ "ig_user_id": "me", "image_url": image, "caption": caption }),
        ),
        ([], [video]) => Step::single(
            "INSTAGRAM_POST_IG_USER_MEDIA",
            json!({ "ig_user_id": "me", "video_url": video, "media_type": "REELS", "caption": caption }),
        ),
        (images, videos) => Step::single(
            "INSTAGRAM_CREATE_CAROUSEL_CONTAINER",
            json!({
                "ig_user_id": "me",
                "child_image_urls": images,
                "child_video_urls": videos,
                "caption": caption,
            }),
        ),
    };
    let publish = Step {
        action: "INSTAGRAM_POST_IG_USER_MEDIA_PUBLISH",
        arguments: json!({ "ig_user_id": "me", "max_wait_seconds": 120 }),
        previous_id_into: Some("creation_id"),
    };
    Ok(vec![container, publish])
}

fn threads(post: &Outgoing<'_>, images: &[&str], videos: &[&str]) -> Step {
    let mut arguments = json!({ "user_id": "me", "text": post.text });
    if let Some(link) = post.link {
        arguments["link_attachment"] = json!(link);
    }
    match (images, videos) {
        ([], []) => arguments["media_type"] = json!("TEXT"),
        ([image], []) => {
            arguments["media_type"] = json!("IMAGE");
            arguments["image_url"] = json!(image);
        }
        ([], [video]) => {
            arguments["media_type"] = json!("VIDEO");
            arguments["video_url"] = json!(video);
        }
        _ => {
            let items: Vec<Value> = post
                .media
                .iter()
                .map(|file| {
                    let kind = match file.kind {
                        MediaKind::Image => "IMAGE",
                        MediaKind::Video => "VIDEO",
                    };
                    json!({ "media_url": file.url, "media_type": kind })
                })
                .collect();
            arguments["media_type"] = json!("CAROUSEL");
            arguments["carousel_items"] = json!(items);
        }
    }
    Step::single("THREADS_CREATE_POST", arguments)
}
