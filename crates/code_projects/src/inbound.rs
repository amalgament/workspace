//! Authenticated inbound adapters for code projects.

#[cfg(feature = "inbound")]
pub mod axum_router;
#[cfg(feature = "ai_tools")]
pub mod toolset;

#[cfg(any(feature = "inbound", feature = "ai_tools"))]
pub(crate) fn encode_file(bytes: Vec<u8>) -> (String, &'static str) {
    match String::from_utf8(bytes) {
        Ok(text) => (text, "utf8"),
        Err(error) => {
            use base64::Engine;
            (
                base64::engine::general_purpose::STANDARD.encode(error.into_bytes()),
                "base64",
            )
        }
    }
}

#[cfg(any(feature = "inbound", feature = "ai_tools"))]
pub(crate) fn decode_change(
    path: String,
    content: Option<String>,
    delete: Option<bool>,
    encoding: Option<&str>,
) -> Result<crate::domain::models::FileChange, crate::domain::models::CodeProjectError> {
    use crate::domain::models::{CodeProjectError as Error, FileChange};
    if delete.unwrap_or(false) {
        if content.is_some() || encoding.is_some() {
            return Err(Error::Invalid("change"));
        }
        return Ok(FileChange {
            path,
            content: None,
        });
    }
    let content = content.ok_or(Error::Invalid("change"))?;
    let bytes = match encoding.unwrap_or("utf8") {
        "utf8" => content.into_bytes(),
        "base64" => {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .decode(content)
                .map_err(|_| Error::Invalid("base64 content"))?
        }
        _ => return Err(Error::Invalid("encoding")),
    };
    Ok(FileChange {
        path,
        content: Some(bytes),
    })
}

#[cfg(all(test, any(feature = "inbound", feature = "ai_tools")))]
mod test;
