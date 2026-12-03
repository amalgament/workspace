use uuid::Uuid;

use super::*;
use crate::domain::models::{CellShape, DeclaredDatabase};

fn source() -> AppSource {
    AppSource {
        html: "<h1>Loans</h1>\n<button id=\"add\">Add</button>".to_owned(),
        css: ".a { color: red; }".to_owned(),
        js: "const total = 1;\nrender(total);\nconst other = 2;\nrender(other);".to_owned(),
    }
}

fn edit(part: EditPart, old: &str, new: &str) -> AppEdit {
    AppEdit {
        part,
        old_text: old.to_owned(),
        new_text: new.to_owned(),
    }
}

#[test]
fn an_edit_replaces_its_one_block_and_leaves_other_parts_alone() {
    let edited = apply_edits(
        &[edit(EditPart::Js, "const total = 1;", "const total = 3;")],
        &source(),
        &AppManifest::default(),
    )
    .unwrap();
    assert_eq!(
        edited.js.as_deref(),
        Some("const total = 3;\nrender(total);\nconst other = 2;\nrender(other);")
    );
    assert_eq!(edited.html, None);
    assert_eq!(edited.css, None);
    assert_eq!(edited.manifest, None);
}

#[test]
fn edits_apply_in_order_each_on_the_last_result() {
    let edited = apply_edits(
        &[
            edit(EditPart::Html, "Add", "Add loan"),
            edit(
                EditPart::Html,
                "Add loan</button>",
                "Add loan</button><p>x</p>",
            ),
        ],
        &source(),
        &AppManifest::default(),
    )
    .unwrap();
    assert_eq!(
        edited.html.as_deref(),
        Some("<h1>Loans</h1>\n<button id=\"add\">Add loan</button><p>x</p>")
    );
}

#[test]
fn a_missing_or_repeated_block_saves_nothing_and_names_the_edit() {
    let missing = apply_edits(
        &[
            edit(EditPart::Js, "const total = 1;", "const total = 3;"),
            edit(EditPart::Js, "not there", "x"),
        ],
        &source(),
        &AppManifest::default(),
    )
    .unwrap_err();
    assert!(
        missing
            .0
            .starts_with("edits[1] (js): oldText was not found"),
        "{missing}"
    );
    let repeated = apply_edits(
        &[edit(EditPart::Js, "render(", "show(")],
        &source(),
        &AppManifest::default(),
    )
    .unwrap_err();
    assert!(repeated.0.contains("more than once"), "{repeated}");
    let empty = apply_edits(
        &[edit(EditPart::Css, "", "x")],
        &source(),
        &AppManifest::default(),
    )
    .unwrap_err();
    assert!(empty.0.contains("oldText is empty"), "{empty}");
}

#[test]
fn a_manifest_edit_matches_its_json_whatever_the_spacing() {
    let database = Uuid::now_v7();
    let table = Uuid::now_v7();
    let manifest = AppManifest {
        tasks: false,
        cells: Some(CellShape::Labeled),
        ..AppManifest::default()
    };
    // Copied from indented JSON, as a model might.
    let edited = apply_edits(
        &[edit(
            EditPart::Manifest,
            "\"reads\": [],",
            &format!(
                "\"reads\": [ {{ \"databaseId\": \"{database}\", \"tableIds\": [\"{table}\"] }} ],"
            ),
        )],
        &AppSource::default(),
        &manifest,
    )
    .unwrap();
    let manifest = edited.manifest.unwrap();
    assert_eq!(
        manifest.reads,
        vec![DeclaredDatabase {
            database_id: database,
            table_ids: vec![table],
            name: String::new(),
        }]
    );
    // The fields the edit did not touch stay, the cell shape included.
    assert_eq!(manifest.cells, Some(CellShape::Labeled));
}

#[test]
fn whitespace_inside_a_manifest_string_is_kept() {
    assert_eq!(
        minify_json("{ \"a b\" : [ 1, 2 ] }"),
        "{\"a b\":[1,2]}".to_owned()
    );
    assert_eq!(minify_json("\"x \\\" y\" , 1"), "\"x \\\" y\",1".to_owned());
}

#[test]
fn a_manifest_edit_that_breaks_its_json_saves_nothing() {
    let error = apply_edits(
        &[edit(EditPart::Manifest, "\"reads\":[]", "\"reads\":[")],
        &AppSource::default(),
        &AppManifest::default(),
    )
    .unwrap_err();
    assert!(error.0.contains("not a valid manifest"), "{error}");
}

#[test]
fn too_many_edits_are_refused() {
    let edits = vec![edit(EditPart::Css, "a", "a"); MAX_EDITS + 1];
    assert!(apply_edits(&edits, &source(), &AppManifest::default()).is_err());
}

#[test]
fn an_overlapping_second_match_counts() {
    let source = AppSource {
        js: "aaa".to_owned(),
        ..AppSource::default()
    };
    let error = apply_edits(
        &[edit(EditPart::Js, "aa", "b")],
        &source,
        &AppManifest::default(),
    )
    .unwrap_err();
    assert!(error.0.contains("more than once"), "{error}");
    let once = apply_edits(
        &[edit(EditPart::Js, "aaa", "b")],
        &source,
        &AppManifest::default(),
    )
    .unwrap();
    assert_eq!(once.js.as_deref(), Some("b"));
}
