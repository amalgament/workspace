//! Reading a live site's look: the page, then the stylesheets it links.

#[cfg(test)]
mod test;

use url::Url;

use super::extract::{extract, stylesheet_links};
use super::models::{SiteStyle, StyleError};
use super::ports::PageFetcher;

/// The page's address as given, or with `https://` added to a bare name.
fn page_url(input: &str) -> Result<Url, StyleError> {
    let input = input.trim();
    let with_scheme = if input.contains("://") {
        input.to_owned()
    } else {
        format!("https://{input}")
    };
    let url = Url::parse(&with_scheme).map_err(|_| StyleError::BadUrl)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(StyleError::BadUrl);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(StyleError::BadUrl);
    }
    Ok(url)
}

/// Read the look of the site at `input` through `fetcher`. A stylesheet that
/// can't be read is noted, not fatal.
#[tracing::instrument(name = "site_style.read", skip_all, err)]
pub async fn read_site_style<Fetcher: PageFetcher>(
    fetcher: &Fetcher,
    input: &str,
) -> Result<SiteStyle, StyleError> {
    let url = page_url(input)?;
    let page = fetcher
        .fetch(&url)
        .await
        .map_err(|error| StyleError::Unreachable(error.0))?;
    if page
        .content_type
        .as_deref()
        .is_some_and(|kind| !kind.contains("html"))
    {
        return Err(StyleError::NotAPage);
    }
    let mut stylesheets = Vec::new();
    let mut unread = 0usize;
    for link in stylesheet_links(&page.url, &page.body) {
        match fetcher.fetch(&link).await {
            Ok(sheet) => stylesheets.push((sheet.url, sheet.body)),
            Err(_) => unread += 1,
        }
    }
    let mut style = extract(&page.url, &page.body, &stylesheets);
    if unread > 0 {
        style.notes.push(format!(
            "{unread} linked stylesheet(s) could not be read, so some styles may be missing."
        ));
    }
    Ok(style)
}
