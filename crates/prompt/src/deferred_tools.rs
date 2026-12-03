//! Lists Macro's deferred tools so the model knows they exist.
//!
//! Most of Macro's tools are not sent with every request: their parameter
//! schemas are large and most turns never use them. The model still needs to
//! know they exist, so this section names each one, and the model loads the
//! ones it needs with `LoadTools`. Names only: the names say what most tools
//! do, and `SearchTools` finds a tool by what it does, with its description.
//!
//! The deferred set depends on the host's toolset, so this section is rendered
//! by [`render`] rather than declared as a `'static` prompt.

#[cfg(test)]
mod test;

/// The tool that creates databases and tables.
const DATABASE_TOOL: &str = "QueryDatabase";

/// What a host that defers [`DATABASE_TOOL`] is told about loading it.
const LOAD_DATABASE_TOOL: &str = "A request to create a table, list, tracker, log or roster of records needs `QueryDatabase`: load it with `LoadTools` first.\n";

/// Renders the section naming `tools`, given as `(name, description)`
/// pairs. `None` when nothing is deferred.
pub fn render(tools: &[(&str, &str)]) -> Option<String> {
    if tools.is_empty() {
        return None;
    }
    let list = tools
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ");
    // Where the database tool is deferred, the databases section's rule
    // (a table of records is a database) needs its tool loaded first. Hosts
    // that defer nothing never see this section, so they are never told to
    // load anything.
    let load_databases = if tools.iter().any(|(name, _)| *name == DATABASE_TOOL) {
        LOAD_DATABASE_TOOL
    } else {
        ""
    };
    let product = &brand::brand().name;
    Some(format!(
        "# More {product} Tools\n\
         These tools are available too, but their parameters are not loaded \
         yet. To use one, call `LoadTools` with its exact name (load several \
         at once if the task needs them), then call it on your next step. \
         When no name fits the job, `SearchTools` finds tools by what they \
         do. Once you have called a tool, it stays loaded for the rest of \
         the conversation.\n\
         {list}\n{load_databases}"
    ))
}
