use super::*;

fn project(name: &str) -> CodeProjectChoice {
    CodeProjectChoice {
        id: uuid::Uuid::now_v7(),
        name: name.to_owned(),
    }
}

#[test]
fn a_code_project_note_names_the_project_and_how_to_save() {
    let project = project("Quote \"tool\"\nv2");
    let note = with_workspace_note(Some("Be brief.".to_owned()), Some(&project)).expect("a note");
    assert!(note.starts_with("Be brief.\n\n"), "{note}");
    assert!(note.contains(&project.id.to_string()), "{note}");
    assert!(
        note.contains("CreateDraft") && note.contains("WriteFiles"),
        "{note}"
    );
    // Merging is fine when the person asks to keep the change.
    assert!(note.contains("MergeDraft"), "{note}");
    assert!(note.contains("\"Quote  tool  v2\""), "{note}");
}

#[test]
fn an_empty_workspace_note_stands_alone() {
    let note = with_workspace_note(None, None).expect("a note");
    assert!(
        note.starts_with("Your working folder starts empty."),
        "{note}"
    );
    assert!(note.contains("CreateCodeProject"), "{note}");
}

/// The learning loop and the app rules live in the image's SYSTEM.md, not in
/// each session's first prompt, so the note says only what the folder holds.
#[test]
fn the_note_carries_no_learning_or_app_rules() {
    let project = project("Intake");
    for note in [
        with_workspace_note(None, Some(&project)),
        with_workspace_note(None, None),
    ] {
        let note = note.expect("a note");
        for rule in ["SearchSkills", "CreateSkill", "UpdateMemory", "CreateApp"] {
            assert!(!note.contains(rule), "{rule} in the note: {note}");
        }
    }
}

/// What the agent reads names no upstream product and keeps the house style.
#[test]
fn notes_name_no_upstream_brand_and_use_no_long_dashes() {
    let project = project("Intake");
    for note in [
        with_workspace_note(None, Some(&project)),
        with_workspace_note(None, None),
    ] {
        let note = note.expect("a note");
        assert!(!note.contains("Macro"), "{note}");
        assert!(
            !note.contains('\u{2014}') && !note.contains('\u{2013}'),
            "{note}"
        );
    }
}

/// The container's system instructions hold the learning loop and the app
/// rules for every session, and the owner's memory and sharing decisions.
#[test]
fn the_sandbox_system_instructions_cover_learning_and_native_apps() {
    let system = include_str!("../../../../container/SYSTEM.md");
    for needle in [
        "AGENTS.md",
        "SearchSkills",
        "CreateSkill",
        "UpdateMemory",
        "ProposeTeamMemory",
        "macro.SearchTools",
        "macro.CallTool",
        "CreateApp",
        "workspace.readRows",
        "workspace.formatDate",
        "{id, label, ids, labels}",
        "Check your app before you report it done",
        "CDATA",
        "amg-card",
        "ReadTeamMemory",
        ".amalgament/task.md",
        "<!-- Notes:",
        "RunWorker",
        "DescribeDatabase",
    ] {
        assert!(system.contains(needle), "{needle} missing from SYSTEM.md");
    }
    // Personal memory only on request; team facts wait for an admin; skills
    // are offered to the team, never shared on the agent's own.
    assert!(system.contains("only when they explicitly ask"));
    assert!(system.contains("A team admin accepts or dismisses it"));
    assert!(system.contains("Never share a skill on your own"));
    // Material it cannot see is asked for, never invented.
    assert!(system.contains("stop and ask the person for it"));
    assert!(system.contains("Never invent a brand"));
    assert!(system.contains("`macro.MergeDraft`"));
    // The coder works on direct tools; it has no code mode.
    assert!(!system.contains("ExecuteCode"));
    assert!(!system.contains("connectedApps"));
    assert!(
        !system.contains("Macro"),
        "SYSTEM.md names the upstream brand"
    );
    assert!(!system.contains('\u{2014}') && !system.contains('\u{2013}'));
}

/// opencode compacts a conversation only when it nears the context it
/// believes the model has. Left to its catalog (a million tokens for Sonnet
/// 5) it never compacted before the egress refused the prompt at the
/// prepaid ceiling, and the session died (production, 2026-11-19). The
/// image's config sets every offered model's limit so compaction starts with
/// room for a large step under the ceiling, and makes the summary keep the
/// task.
#[test]
fn opencode_compacts_under_the_prepaid_ceiling() {
    /// `ai_billing::outbound::prepaid_run::INPUT_TOKEN_CEILING`.
    const PREPAID_INPUT_CEILING: u64 = 200_000;
    /// The most one step (a tool result plus the reply) may add after the
    /// last check and still be sent.
    const LARGEST_STEP: u64 = 40_000;
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../../../container/opencode.json"))
            .expect("opencode.json is JSON");
    assert_ne!(config["compaction"]["auto"], false);
    let reserved = config["compaction"]["reserved"]
        .as_u64()
        .expect("compaction.reserved is set");
    let anthropic = &config["provider"]["anthropic"];
    let offered = anthropic["whitelist"].as_array().expect("a whitelist");
    assert!(!offered.is_empty());
    for model in offered {
        let model = model.as_str().expect("a model id");
        let limit = &anthropic["models"][model]["limit"];
        let input = limit["input"]
            .as_u64()
            .unwrap_or_else(|| panic!("{model} has no input limit"));
        assert!(limit["context"].as_u64().is_some(), "{model}");
        assert!(limit["output"].as_u64().is_some(), "{model}");
        // opencode compacts once a step's tokens reach input - reserved.
        let compacts_at = input - reserved;
        assert!(
            compacts_at + LARGEST_STEP <= PREPAID_INPUT_CEILING,
            "{model} compacts at {compacts_at} tokens, too close to the ceiling"
        );
    }
    let summary = config["agent"]["compaction"]["prompt"]
        .as_str()
        .expect("a compaction prompt");
    assert!(summary.contains(".amalgament/task.md"));
    assert!(summary.contains("ids"));
}
