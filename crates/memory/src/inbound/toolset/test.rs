use super::*;

fn description<T: JsonSchema>() -> String {
    schemars::schema_for!(T)
        .get("description")
        .and_then(|d| d.as_str())
        .unwrap_or_default()
        .to_owned()
}

/// The model decides when to call these tools from their descriptions, so the
/// owner's rules live there: personal memory only on an explicit request, and
/// a fact the agent noticed goes to an admin, never straight into team memory.
#[test]
fn memory_tools_save_only_on_request_or_admin_acceptance() {
    let personal = description::<UpdateMemory>();
    assert!(
        personal.contains("only when you explicitly ask"),
        "{personal}"
    );
    assert!(personal.contains("Never save inferred"), "{personal}");

    let team = description::<UpdateTeamMemory>();
    assert!(
        team.contains("only when a person explicitly asks"),
        "{team}"
    );
    assert!(team.contains("use ProposeTeamMemory instead"), "{team}");

    let propose = description::<ProposeTeamMemory>();
    assert!(
        propose.contains("saved only when a team admin accepts it"),
        "{propose}"
    );

    let decide = description::<DecideTeamMemoryProposal>();
    assert!(decide.contains("team admin's explicit word"), "{decide}");
}

#[test]
fn the_memory_toolset_offers_the_team_memory_tools() {
    let tools = memory_toolset::<crate::outbound::pg_memory_repo::PgMemoryRepo>();
    for name in [
        "ReadTeamMemory",
        "UpdateTeamMemory",
        "ProposeTeamMemory",
        "DecideTeamMemoryProposal",
    ] {
        assert!(tools.tools.contains_key(name), "{name}");
    }
}
