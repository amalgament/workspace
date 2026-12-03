//! `ReadSiteStyle`: a live website's look, for building a workspace app in
//! the style of the person's own site.

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::domain::models::SiteStyle;
use crate::domain::ports::PageFetcher;
use crate::domain::service::read_site_style;

/// The fetcher the tool reads through.
pub struct SiteStyleToolContext<Fetcher> {
    /// The public-only fetcher.
    pub fetcher: Arc<Fetcher>,
}

impl<Fetcher> Clone for SiteStyleToolContext<Fetcher> {
    fn clone(&self) -> Self {
        Self {
            fetcher: self.fetcher.clone(),
        }
    }
}

/// Read a live website's look.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ReadSiteStyle",
    description = "Read a live website's look from its public page: logo, icon, colors (most \
        used, and their roles: page background, text, links, buttons, headings), the root CSS \
        variables, fonts and the web-font links, heading and button styles, and the navigation \
        and footer links. It reads the page's HTML and CSS without drawing it, so it sees no \
        layout, spacing or imagery and little of a site built in JavaScript. To build, recreate \
        or match the person's own website, use CaptureSite first (it draws every page in a real \
        browser); use this when CaptureSite is not available or refused, or to style a new page \
        \"in the style of\" their site, or when recreating an outside page as a workspace app \
        for their own domain: read their main website, then match its colors, fonts, buttons, \
        logo, navigation labels and footer in the app's CSS and HTML. Public pages only; it \
        signs in to nothing."
)]
pub struct ReadSiteStyle {
    /// The site's address, e.g. https://www.example.com.
    pub url: String,
}

impl ToolAnnotated for ReadSiteStyle {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Read a site's style")
        .with_open_world()
        .without_idempotent();
}

#[async_trait]
impl<Fetcher: PageFetcher> AsyncTool<SiteStyleToolContext<Fetcher>> for ReadSiteStyle {
    type Output = SiteStyle;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<SiteStyleToolContext<Fetcher>>,
        _request: RequestContext,
    ) -> ToolResult<Self::Output> {
        read_site_style(context.fetcher.as_ref(), &self.url)
            .await
            .map_err(|error| ToolCallError {
                description: error.to_string(),
                internal_error: anyhow::Error::new(error),
            })
    }
}

/// The site style tool, for every host.
pub fn site_style_toolset<Fetcher: PageFetcher>()
-> AsyncToolCollection<SiteStyleToolContext<Fetcher>> {
    AsyncToolCollection::new().add_tool::<ReadSiteStyle, SiteStyleToolContext<Fetcher>>()
}
