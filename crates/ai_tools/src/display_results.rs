use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use dynamic_ui::View;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

use crate::ToolServiceContext;

/// The view, decoded. Readers render it from the result, never from the
/// model's streamed arguments.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DisplayResultsResponse {
    pub view: View,
}

#[cfg(test)]
mod test;

/// Decoding the arguments checks the view: one the renderer would not draw
/// fails the call with what to fix, and the model can call again.
#[derive(Debug, Deserialize)]
pub struct DisplayResults {
    #[serde(deserialize_with = "dynamic_ui::deserialize_view")]
    pub view: View,
}

/// The arguments as the model reads them: the typed [`View`], so the schema
/// can never describe anything decoding refuses.
#[derive(JsonSchema)]
#[schemars(
    title = "DisplayResults",
    description = include_str!("display_results/description.md")
)]
#[expect(dead_code, reason = "only describes the arguments to the model")]
struct DisplayResultsArguments {
    view: View,
}

impl JsonSchema for DisplayResults {
    fn schema_name() -> Cow<'static, str> {
        "DisplayResults".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        if generator.settings().inline_subschemas {
            // The AI pipeline inlines every type where it is used. The view's
            // filter and reference types are used in many places, so inlined
            // they are sent several times over on every chat step. Chat sends
            // this schema with each request, so it keeps each type once, under
            // `$defs` at the tool root, which providers accept: the recursive
            // widget already needs a `$ref` there.
            generator
                .settings()
                .clone()
                .with(|settings| settings.inline_subschemas = false)
                .into_generator()
                .into_root_schema_for::<DisplayResultsArguments>()
        } else {
            DisplayResultsArguments::json_schema(generator)
        }
    }
}

impl ToolAnnotated for DisplayResults {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::read_only("Show results").without_idempotent();
}

#[async_trait]
impl AsyncTool<ToolServiceContext> for DisplayResults {
    type Output = DisplayResultsResponse;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        _service_context: ServiceContext<ToolServiceContext>,
        _request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        Ok(DisplayResultsResponse {
            view: self.view.clone(),
        })
    }
}
