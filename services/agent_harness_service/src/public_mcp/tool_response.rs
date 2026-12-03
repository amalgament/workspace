//! Convert authorized tool output into MCP text, images, and media links.

use crate::public_mcp::markdown_images::{MarkdownImageResolver, tool_result_with_images};
use futures::future::join_all;
use macro_user_id::user_id::MacroUserIdStr;
use rmcp::model::{CallToolResult, ContentBlock, Resource};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;
use url::Url;

#[cfg(test)]
mod test;

const MAX_CHANNEL_IMAGES: usize = 8;
const CHANNEL_IMAGE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum MediaKind {
    Image,
    Video,
}

struct ChannelMedia {
    kind: MediaKind,
    entity_id: String,
    /// The link the reader is given: on the public static-file origin.
    url: String,
    /// Where this service fetches the bytes for inline images: the in-network
    /// static file service, which a reader off the host can not reach.
    fetch_url: String,
}

/// Where channel attachment links point (`public`) and where this service
/// reads their bytes (`fetch`). On the single host the two differ: the
/// service address is `http://static-file-service:8080`, which no MCP client
/// can open.
pub(crate) struct StaticFileBases<'a> {
    /// Browser-facing base (`StaticFilePublicUrl`).
    pub(crate) public: &'a Url,
    /// In-network base (`StaticFileServiceUrl`).
    pub(crate) fetch: &'a Url,
}

/// Called only after the tool has authorized and successfully read its data.
pub(crate) async fn tool_result_with_media<R: MarkdownImageResolver>(
    resolver: &R,
    user_id: &MacroUserIdStr<'_>,
    tool_name: &str,
    static_files: StaticFileBases<'_>,
    mut value: Value,
) -> CallToolResult {
    if tool_name == "RenderCanvas" {
        return canvas_render_result(value);
    }
    if SCREENSHOT_TOOLS.contains(&tool_name) {
        return screenshot_result(value);
    }
    if !matches!(
        tool_name,
        "ReadChannelMessages" | "ReadChannelThread" | "ReadChannelMessageContext"
    ) {
        return tool_result_with_images(resolver, user_id, value).await;
    }

    let mut media = Vec::new();
    add_media_urls(&mut value, &static_files, &mut HashSet::new(), &mut media);

    // Build both JSON representations after enrichment so text-only clients
    // also receive the URLs, including images beyond the inline image budget.
    let mut result = crate::mcp_result::structured(value);
    let mut image_resolutions = Vec::new();
    for attachment in media {
        match attachment.kind {
            MediaKind::Image if image_resolutions.len() < MAX_CHANNEL_IMAGES => {
                image_resolutions.push(async move {
                    let image = tokio::time::timeout(
                        CHANNEL_IMAGE_TIMEOUT,
                        resolver.resolve_channel_image(&attachment.fetch_url),
                    )
                    .await
                    .ok()
                    .flatten()?;
                    Some((attachment, image))
                });
            }
            MediaKind::Image => {}
            MediaKind::Video => {
                result.content.push(ContentBlock::resource_link(
                    Resource::new(
                        attachment.url,
                        format!("Channel video attachment {}", attachment.entity_id),
                    )
                    .with_description(
                        "Download this channel video attachment to inspect it with a video-capable tool.",
                    ),
                ));
            }
        }
    }

    // Video links are ready before any image fetch is awaited. Resolve the
    // bounded image batch concurrently, retaining attachment order in the output.
    for (attachment, image) in join_all(image_resolutions).await.into_iter().flatten() {
        result.content.push(ContentBlock::text(format!(
            "Channel image attachment {} ({})",
            attachment.entity_id, attachment.url,
        )));
        result
            .content
            .push(ContentBlock::image(image.data, image.mime_type));
    }
    result
}

/// Site capture tools whose results carry screenshots the model looks at,
/// as the same bounded `modelMedia` contract as a canvas render.
const SCREENSHOT_TOOLS: &[&str] = &["CaptureSite", "ComparePage", "ReadSiteCapture"];

/// A site capture result: its JSON without the pixels, then each screenshot
/// as an image. Unlike a canvas render, a result may carry none (a page
/// whose screenshot is missing still reads as JSON).
fn screenshot_result(mut value: Value) -> CallToolResult {
    let media = value
        .as_object_mut()
        .and_then(|object| object.remove("modelMedia"));
    let images = match media {
        None => Vec::new(),
        Some(Value::Array(images)) if images.len() <= 2 => images,
        Some(_) => {
            return CallToolResult::error(vec![ContentBlock::text("Invalid screenshot result")]);
        }
    };
    let mut content = Vec::with_capacity(images.len());
    for image in images {
        match image.get("data").and_then(Value::as_str) {
            Some(data)
                if image["type"] == "image"
                    && image["mediaType"] == "image/png"
                    && data.len() <= 4_000_000
                    && data.starts_with("iVBORw0KGgo") =>
            {
                content.push(ContentBlock::image(data, "image/png"));
            }
            _ => {
                return CallToolResult::error(vec![ContentBlock::text(
                    "Invalid bounded screenshot result",
                )]);
            }
        }
    }
    let mut result = crate::mcp_result::structured(value);
    result.content.extend(content);
    result
}

/// Canvas pixels have an explicit, bounded contract; scene text cannot promote media.
fn canvas_render_result(mut value: Value) -> CallToolResult {
    let media = value
        .as_object_mut()
        .and_then(|object| object.remove("modelMedia"));
    let Some(Value::Array(images)) = media else {
        return CallToolResult::error(vec![ContentBlock::text("Invalid Canvas image result")]);
    };
    if images.is_empty() || images.len() > 2 {
        return CallToolResult::error(vec![ContentBlock::text("Invalid Canvas image count")]);
    }
    let mut content = Vec::with_capacity(images.len());
    for image in images {
        let Some(data) = image.get("data").and_then(Value::as_str) else {
            return CallToolResult::error(vec![ContentBlock::text("Missing Canvas image data")]);
        };
        if image["type"] != "image"
            || image["mediaType"] != "image/png"
            || data.len() > 4_000_000
            || !data.starts_with("iVBORw0KGgo")
        {
            return CallToolResult::error(vec![ContentBlock::text(
                "Invalid bounded Canvas PNG result",
            )]);
        }
        content.push(ContentBlock::image(data, "image/png"));
    }
    // Keep the scene revision/crop/layout available to text-only clients without
    // duplicating image bytes into their context or structured JSON histories.
    let mut result = crate::mcp_result::structured(value);
    result.content.extend(content);
    result
}

// Channel results nest messages in timeline windows, thread parents, replies,
// and previews. Only attachment arrays in those successful tool results are
// enriched; message text is never interpreted as attachment references.
fn add_media_urls(
    value: &mut Value,
    bases: &StaticFileBases<'_>,
    seen: &mut HashSet<String>,
    media: &mut Vec<ChannelMedia>,
) {
    match value {
        Value::Array(values) => {
            for value in values {
                add_media_urls(value, bases, seen, media);
            }
        }
        Value::Object(object) => {
            if let Some(Value::Array(attachments)) = object.get_mut("attachments") {
                for attachment in attachments {
                    let Some(attachment) = attachment.as_object_mut() else {
                        continue;
                    };
                    let kind = match attachment.get("entityType").and_then(Value::as_str) {
                        Some("static/image") => MediaKind::Image,
                        Some("static/video") => MediaKind::Video,
                        _ => continue,
                    };
                    let Some(entity_id) = attachment.get("entityId").and_then(Value::as_str) else {
                        continue;
                    };
                    // Static file IDs are path components, never URLs or paths.
                    if entity_id.is_empty()
                        || !entity_id
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    {
                        continue;
                    }
                    let (Some(url), Some(fetch_url)) = (
                        file_url(bases.public, entity_id),
                        file_url(bases.fetch, entity_id),
                    ) else {
                        continue;
                    };
                    let entity_id = entity_id.to_owned();
                    attachment.insert("url".to_owned(), Value::String(url.clone()));
                    if seen.insert(url.clone()) {
                        media.push(ChannelMedia {
                            kind,
                            entity_id,
                            url,
                            fetch_url,
                        });
                    }
                }
            }
            for (key, child) in object {
                if key != "attachments" {
                    add_media_urls(child, bases, seen, media);
                }
            }
        }
        _ => {}
    }
}

/// `{base}/file/{id}`, keeping any path the base already has.
fn file_url(base: &Url, entity_id: &str) -> Option<String> {
    let mut url = base.clone();
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push("file")
        .push(entity_id);
    Some(url.to_string())
}
