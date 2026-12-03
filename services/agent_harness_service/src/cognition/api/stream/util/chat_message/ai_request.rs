use crate::cognition::model::stream::SendChatMessagePayload;

use crate::cognition::model::chats::ChatResponse;

use agent::types::{ChatMessage, ChatMessageContent, Role};
use anyhow::Result;
use attachment::{AttachmentContent, AttachmentPart, Attachments, FormattedParts, TextOrImage};
use model::chat::ChatMessageWithAttachments;
use model_entity::EntityType;
use non_empty::NonEmpty;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod test;

/// Each earlier message keeps the attachments it was sent with, so the
/// conversation prefix is byte-stable from one message to the next and the
/// provider's prompt cache reuses it. Moving every attachment onto the newest
/// message instead re-bills all of them at the uncached rate on each message.
/// Parts whose message is not in `chat` (the incoming message, stored after
/// `chat` was read) go on the incoming message.
#[tracing::instrument(skip(chat, incoming_message, resolved_parts), err)]
pub fn build_chat_messages(
    chat: &ChatResponse,
    incoming_message: &SendChatMessagePayload,
    resolved_parts: Vec<(String, FormattedParts)>,
) -> Result<Vec<ChatMessage>> {
    Ok(place_messages(
        &chat.messages,
        &incoming_message.content,
        resolved_parts,
    ))
}

fn place_messages(
    history: &[ChatMessageWithAttachments],
    incoming_text: &str,
    resolved_parts: Vec<(String, FormattedParts)>,
) -> Vec<ChatMessage> {
    let known: HashSet<&str> = history.iter().map(|message| message.id.as_str()).collect();
    let mut by_message: HashMap<String, Vec<FormattedParts>> = HashMap::new();
    let mut incoming_parts = Vec::new();
    for (message_id, parts) in resolved_parts {
        if known.contains(message_id.as_str()) {
            by_message.entry(message_id).or_default().push(parts);
        } else {
            incoming_parts.push(parts);
        }
    }

    let mut messages: Vec<ChatMessage> = history
        .iter()
        .map(|message| ChatMessage {
            role: message.role,
            content: message.content.clone(),
            attachments: by_message
                .remove(&message.id)
                .and_then(merge_formatted_parts_to_attachments),
        })
        .collect();

    messages.push(ChatMessage {
        role: Role::User,
        content: ChatMessageContent::Text(incoming_text.to_owned()),
        attachments: merge_formatted_parts_to_attachments(incoming_parts),
    });

    messages
}

fn merge_formatted_parts_to_attachments(
    all_parts: Vec<FormattedParts>,
) -> Option<Attachments<'static>> {
    let contents: Vec<_> = all_parts
        .into_iter()
        .flat_map(|parts| parts.into_parts().into_inner())
        .map(|part| {
            let (attachment_part, entity_type) = match part {
                TextOrImage::Text(text) => (AttachmentPart::Content(text), EntityType::Document),
                TextOrImage::Image(data) => (AttachmentPart::Image(data), EntityType::StaticFile),
            };
            Ok(AttachmentContent {
                reference: entity_type.with_entity_string(String::new()),
                name: None,
                content: NonEmpty::one(attachment_part),
            })
        })
        .collect();

    NonEmpty::new(contents).ok().map(Attachments::new)
}
