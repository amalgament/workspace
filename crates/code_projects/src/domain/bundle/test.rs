use super::*;

fn files(entries: &[(&str, &str)]) -> SourceFiles {
    entries
        .iter()
        .map(|(path, text)| ((*path).to_owned(), SourceContent::Text((*text).to_owned())))
        .collect()
}

const PROJECT: &str = r#"{"kind":"worker","entry":"src/main.js","manifest":{}}"#;

/// A project whose entry is `main` plus the given other files.
fn project(main: &str, others: &[(&str, &str)]) -> SourceFiles {
    let mut all = files(others);
    all.insert(PROJECT_FILE.into(), SourceContent::Text(PROJECT.into()));
    all.insert("src/main.js".into(), SourceContent::Text(main.into()));
    all
}

fn reason(main: &str, others: &[(&str, &str)]) -> String {
    build(&project(main, others))
        .expect_err("the build should be refused")
        .0
}

const MAIN: &str = "export async function main() { return 1; }\n";

#[test]
fn builds_the_entry_alone() {
    let bundle = build(&project(MAIN, &[])).unwrap();
    assert_eq!(bundle.entry, "src/main.js");
    assert!(
        bundle
            .source
            .contains("async function main() { return 1; }")
    );
    assert!(bundle.source.contains("export { __am_export_0 as main };"));
    assert!(!bundle.source.contains("export async function"));
    assert_eq!(bundle.sha256.len(), 64);
    assert_eq!(bundle.manifest, serde_json::json!({}));
}

#[test]
fn the_same_files_build_the_same_bytes() {
    let source = project(
        "import { add } from './lib/math.js';\nexport async function main() { return add(1, 2); }\n",
        &[("src/lib/math.js", "export const add = (a, b) => a + b;\n")],
    );
    let first = build(&source).unwrap();
    let second = build(&source).unwrap();
    assert_eq!(first, second);
}

#[test]
fn a_dependency_comes_before_the_file_that_imports_it() {
    let bundle = build(&project(
        "import { add } from './lib/math.js';\nexport async function main() { return add(1, 2); }\n",
        &[("src/lib/math.js", "export const add = (a, b) => a + b;\n")],
    ))
    .unwrap();
    let math = bundle.source.find("const add = (a, b) => a + b;").unwrap();
    let main = bundle.source.find("async function main()").unwrap();
    assert!(math < main);
    // No file path is written into what runs.
    assert!(!bundle.source.contains("math.js"));
    assert!(bundle.source.contains("const { add: add } = __am_0; "));
    assert!(
        bundle
            .source
            .contains("return Object.freeze({ __proto__: null, add: add });")
    );
    // The import statement is gone; an empty statement holds its place.
    assert!(!bundle.source.contains("from './lib/math.js'"));
}

#[test]
fn a_shared_file_is_built_once() {
    let bundle = build(&project(
        "import { a } from './a.js';\nimport { b } from './b.js';\nexport async function main() { return a + b; }\n",
        &[
            ("src/a.js", "import { base } from './base.js';\nexport const a = base + 1;\n"),
            ("src/b.js", "import { base } from './base.js';\nexport const b = base + 2;\n"),
            ("src/base.js", "export const base = 10;\n"),
        ],
    ))
    .unwrap();
    assert_eq!(bundle.source.matches("const base = 10;").count(), 1);
}

#[test]
fn text_that_only_looks_like_an_import_is_left_alone() {
    let main = r#"const a = "import x from 'lodash'";
const b = `export * from "${a}" import('y')`;
// import z from 'left-pad'
/* export let q = 1 */
const c = /import\(['"]x['"]\)/.test(a);
const d = { import: 1, export: 2 };
const e = d.import + d.export;
export async function main() { return [a, b, c, e]; }
"#;
    let bundle = build(&project(main, &[])).unwrap();
    assert!(
        bundle
            .source
            .contains(r#"const a = "import x from 'lodash'";"#)
    );
    assert!(
        bundle
            .source
            .contains(r#"const b = `export * from "${a}" import('y')`;"#)
    );
    assert!(bundle.source.contains("// import z from 'left-pad'"));
    assert!(
        bundle
            .source
            .contains(r#"const c = /import\(['"]x['"]\)/.test(a);"#)
    );
}

#[test]
fn a_removed_import_cannot_join_the_lines_around_it() {
    // Without the empty statement, `value()` and `[1].length` would become
    // `value()[1].length`.
    let bundle = build(&project(
        "const value = () => 1\nvalue()\nimport { x } from './x.js'\n[1].length\nexport async function main() { return x; }\n",
        &[("src/x.js", "export const x = 1;\n")],
    ))
    .unwrap();
    assert!(bundle.source.contains("value()\n;\n[1].length"));
}

#[test]
fn default_exports_keep_their_declarations() {
    let bundle = build(&project(
        "import named from './named.js';\nimport anon from './anon.js';\nimport cls from './cls.js';\nimport value from './value.js';\nexport async function main() { return [named(), anon(), new cls().n, value]; }\n",
        &[
            ("src/named.js", "export default function named() { return 1; }\n"),
            ("src/anon.js", "export default async function* () { yield 1; }\n"),
            ("src/cls.js", "export default class extends Object { n = 3 }\n"),
            ("src/value.js", "export default 2 + 2;\n"),
        ],
    ))
    .unwrap();
    assert!(bundle.source.contains("\n function named() { return 1; }"));
    assert!(
        bundle
            .source
            .contains("async function* __am_default () { yield 1; }")
    );
    assert!(
        bundle
            .source
            .contains("class __am_default extends Object { n = 3 }")
    );
    assert!(bundle.source.contains("const __am_default = 2 + 2;"));
}

#[test]
fn a_json_file_is_a_default_import() {
    let bundle = build(&project(
        "import config from './config.json' with { type: 'json' };\nexport async function main() { return config.limit; }\n",
        &[("src/config.json", "{\"limit\": 5, \"note\": \"it's \\\"quoted\\\"\"}")],
    ))
    .unwrap();
    assert!(
        bundle
            .source
            .contains("default: JSON.parse(\"{\\\"limit\\\": 5")
    );
    assert!(!bundle.source.contains("with { type"));
    let named = reason(
        "import { limit } from './config.json';\nexport async function main() {}\n",
        &[("src/config.json", "{\"limit\": 5}")],
    );
    assert!(named.contains("does not export `limit`"), "{named}");
    let broken = reason(
        "import config from './config.json';\nexport async function main() {}\n",
        &[("src/config.json", "{limit: 5}")],
    );
    assert!(
        broken.contains("src/config.json is not valid JSON"),
        "{broken}"
    );
}

#[test]
fn import_forms_outside_the_project_are_refused() {
    for (specifier, expected) in [
        ("lodash", "not a file in this project"),
        ("npm:lodash", "not a file in this project"),
        ("node:fs", "not a file in this project"),
        ("https://example.com/x.js", "not a file in this project"),
        ("/etc/passwd.js", "not a file in this project"),
        ("../../outside.js", "points outside the project"),
        ("../../../etc/passwd.js", "points outside the project"),
        ("./a/../../../x.js", "points outside the project"),
        ("./.git/config.js", "points outside the project"),
        ("./x.ts", "only .js, .mjs and .json files"),
        ("./x", "only .js, .mjs and .json files"),
        ("./x.js?raw", "not a plain file path"),
        (
            "./missing.js",
            "src/missing.js does not exist in this project",
        ),
    ] {
        let found = reason(
            &format!("import x from '{specifier}';\nexport async function main() {{}}\n"),
            &[],
        );
        assert!(found.contains(expected), "{specifier}: {found}");
        assert!(found.starts_with("In src/main.js"), "{specifier}: {found}");
    }
}

#[test]
fn a_parent_import_inside_the_project_is_allowed() {
    let bundle = build(&project(
        "import { shared } from '../shared/util.mjs';\nexport async function main() { return shared; }\n",
        &[("shared/util.mjs", "export const shared = 7;\n")],
    ))
    .unwrap();
    assert!(bundle.source.contains("const shared = 7;"));
}

#[test]
fn a_re_export_and_a_side_effect_import_are_refused_the_same_way() {
    let re_export = reason(
        "export { x } from 'lodash';\nexport async function main() {}\n",
        &[],
    );
    assert!(
        re_export.contains("not a file in this project"),
        "{re_export}"
    );
    let side_effect = reason("import 'lodash';\nexport async function main() {}\n", &[]);
    assert!(
        side_effect.contains("not a file in this project"),
        "{side_effect}"
    );
}

#[test]
fn dynamic_import_is_refused_anywhere() {
    for main in [
        "export async function main() { return import('./x.js'); }\n",
        "export async function main() { const m = await import(`./${'x'}.js`); return m; }\n",
        "const load = () => import\n('./x.js');\nexport async function main() {}\n",
        "export async function main() { return `${await import('./x.js')}`; }\n",
    ] {
        let found = reason(main, &[("src/x.js", "export const x = 1;\n")]);
        assert!(
            found.contains("import() is not supported"),
            "{main}: {found}"
        );
    }
    // `import.meta` is not a dynamic import.
    build(&project(
        "export async function main() { return import.meta.url; }\n",
        &[],
    ))
    .unwrap();
}

#[test]
fn unsupported_exports_are_refused() {
    for (main, expected) in [
        (
            "export * from './x.js';\nexport async function main() {}\n",
            "`export *` is not supported",
        ),
        (
            "export let count = 0;\nexport async function main() {}\n",
            "`export let` and `export var`",
        ),
        (
            "export var count = 0;\nexport async function main() {}\n",
            "`export let` and `export var`",
        ),
        (
            "export const { a, b } = { a: 1, b: 2 };\nexport async function main() {}\n",
            "`export const { ... }` is not supported",
        ),
        (
            "export const a = 1, b = 2;\nexport async function main() {}\n",
            "several names in one statement",
        ),
        (
            "export const a = [1, 2]\n  .length, b = 2\nexport async function main() {}\n",
            "several names in one statement",
        ),
        (
            "let count = 0;\nexport { count };\nexport async function main() {}\n",
            "it exports `count`, which must be declared",
        ),
        (
            "export { nothing };\nexport async function main() {}\n",
            "it exports `nothing`, which must be declared",
        ),
        (
            "export async function main() {}\nexport { main };\n",
            "it exports `main` twice",
        ),
    ] {
        let found = reason(main, &[("src/x.js", "export const x = 1;\n")]);
        assert!(found.contains(expected), "{main}: {found}");
    }
}

#[test]
fn one_const_per_statement_is_not_confused_by_what_follows() {
    build(&project(
        "export const list = [1, 2, 3]\nexport const pair = { a: 1, b: 2 }\nconst other = 1, more = 2\nexport const fn = (a, b) => a + b\nlist.push(4), list.push(5)\nexport async function main() { return other + more; }\n",
        &[],
    ))
    .unwrap();
}

#[test]
fn a_name_the_imported_file_lacks_is_refused() {
    let found = reason(
        "import { missing } from './x.js';\nexport async function main() {}\n",
        &[("src/x.js", "export const x = 1;\n")],
    );
    assert!(found.contains("which does not export `missing`"), "{found}");
    let default = reason(
        "import x from './x.js';\nexport async function main() {}\n",
        &[("src/x.js", "export const x = 1;\n")],
    );
    assert!(default.contains("has no `export default`"), "{default}");
    let re_export = reason(
        "export { missing } from './x.js';\nexport async function main() {}\n",
        &[("src/x.js", "export const x = 1;\n")],
    );
    assert!(
        re_export.contains("which does not export `missing`"),
        "{re_export}"
    );
}

#[test]
fn circular_imports_are_refused() {
    let found = reason(
        "import { a } from './a.js';\nexport async function main() { return a; }\n",
        &[
            (
                "src/a.js",
                "import { b } from './b.js';\nexport const a = b;\n",
            ),
            (
                "src/b.js",
                "import { a } from './a.js';\nexport const b = a;\n",
            ),
        ],
    );
    assert!(found.contains("import each other in a loop"), "{found}");
    assert!(
        found.contains("src/a.js, then src/b.js, then src/a.js again"),
        "{found}"
    );
}

#[test]
fn the_entry_must_export_main() {
    let found = reason("export const helper = 1;\n", &[]);
    assert!(
        found.contains("src/main.js must export a function named main"),
        "{found}"
    );
}

#[test]
fn the_project_file_refuses_unknown_fields_and_bad_entries() {
    let with = |project: &str| {
        let mut all = files(&[("src/main.js", MAIN)]);
        all.insert(PROJECT_FILE.into(), SourceContent::Text(project.into()));
        build(&all)
    };
    let unknown = with(r#"{"kind":"worker","entry":"src/main.js","manifest":{},"secrets":{}}"#)
        .unwrap_err()
        .0;
    assert!(unknown.contains("unknown field `secrets`"), "{unknown}");
    let kind = with(r#"{"kind":"site"}"#).unwrap_err().0;
    assert!(kind.contains("not an app that runs on its own"), "{kind}");
    for entry in ["../main.js", "/src/main.js", "src/main.ts", "src/\nmain.js"] {
        let project = serde_json::json!({"entry": entry}).to_string();
        let found = with(&project).unwrap_err().0;
        assert!(
            found.contains("names an entry that is not"),
            "{entry}: {found}"
        );
    }
    // The first starter layout is still read.
    with(r#"{"kind":"worker","entry_points":{"main":"src/main.js"},"manifest":{}}"#).unwrap();
    let missing = build(&files(&[("src/main.js", MAIN)])).unwrap_err().0;
    assert!(missing.contains("has no amalgament.json"), "{missing}");
    let list = with(r#"["worker", "src/main.js"]"#).unwrap_err().0;
    assert!(list.contains("it must be an object"), "{list}");
    let invalid = with("{not json").unwrap_err().0;
    assert!(
        invalid.contains("amalgament.json is not valid"),
        "{invalid}"
    );
}

#[test]
fn a_build_over_the_limit_is_refused() {
    let filler = format!(
        "export const filler = \"{}\";\n",
        "x".repeat(MAX_BUNDLE_BYTES)
    );
    let found = reason(
        "import { filler } from './filler.js';\nexport async function main() { return filler.length; }\n",
        &[("src/filler.js", &filler)],
    );
    assert!(found.contains("the most that can run is 64 KB"), "{found}");
    let mut too_large = project(
        "import { big } from './big.js';\nexport async function main() { return big; }\n",
        &[],
    );
    too_large.insert("src/big.js".into(), SourceContent::TooLarge);
    let found = build(&too_large).unwrap_err().0;
    assert!(found.contains("src/big.js is too large to run"), "{found}");
}

#[test]
fn source_that_cannot_be_read_is_refused() {
    for (main, expected) in [
        (
            "export async function main() { return 'open; }\n",
            "a string is never closed",
        ),
        (
            "export async function main() { return `open; }\n",
            "a template string is never closed",
        ),
        (
            "/* open\nexport async function main() {}\n",
            "a comment is never closed",
        ),
        (
            "export async function main() { }}\n",
            "closed that was never opened",
        ),
    ] {
        let found = reason(main, &[]);
        assert!(found.contains(expected), "{main}: {found}");
    }
}

#[test]
fn no_reason_uses_a_storage_word() {
    let reasons = [
        reason(
            "import x from 'lodash';\nexport async function main() {}\n",
            &[],
        ),
        reason(
            "import x from '../../x.js';\nexport async function main() {}\n",
            &[],
        ),
        reason("export const helper = 1;\n", &[]),
        build(&files(&[("src/main.js", MAIN)])).unwrap_err().0,
    ];
    for reason in reasons {
        let lower = reason.to_lowercase();
        for word in ["git", "commit", "branch", "sha", "repository"] {
            assert!(
                !lower
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|part| part == word),
                "{reason}"
            );
        }
    }
}

#[test]
fn deeply_nested_templates_are_refused_without_deep_recursion() {
    // 64 KiB of "`${": unbounded, this recursed once per repeat and
    // overflowed the stack of whichever thread built it.
    let pathological = "`${".repeat(MAX_BUNDLE_BYTES / 3);
    let found = reason(&pathological, &[]);
    assert!(
        found.contains("template strings are nested more than 32 deep"),
        "{found}"
    );
    // On a small stack too: the depth is bounded, not just survivable here.
    let small = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || build(&project(&pathological, &[])).unwrap_err().0)
        .unwrap()
        .join()
        .unwrap();
    assert!(small.contains("nested more than 32 deep"), "{small}");
    // Thirty-two deep is still read.
    let mut nested = String::from("1");
    for _ in 0..32 {
        nested = format!("`${{{nested}}}`");
    }
    build(&project(
        &format!("export async function main() {{ return {nested}; }}\n"),
        &[],
    ))
    .unwrap();
    // Brackets do not recurse at all.
    let brackets = format!("{}{}", "(".repeat(20_000), ")".repeat(20_000));
    let found = reason(&format!("const x = {brackets};\n"), &[]);
    assert!(
        found.contains("must export a function named main"),
        "{found}"
    );
}

#[test]
fn a_long_chain_of_imports_is_refused() {
    let mut others: Vec<(String, String)> = (0..40)
        .map(|n| {
            (
                format!("src/f{n}.js"),
                format!("import {{ v }} from './f{}.js';\nexport {{ v }};\n", n + 1),
            )
        })
        .collect();
    others.push(("src/f40.js".into(), "export const v = 1;\n".into()));
    let borrowed: Vec<(&str, &str)> = others
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let found = reason(
        "import { v } from './f0.js';\nexport async function main() { return v; }\n",
        &borrowed,
    );
    assert!(found.contains("more than 32 deep"), "{found}");
}

#[test]
fn a_slash_is_read_as_javascript_reads_it_or_the_file_is_refused() {
    // The reviewer's case: after `if (...)` the `/` starts a regular
    // expression, so the quote inside it opens nothing and the import()
    // after it is code.
    let found = reason(
        "const s = 'x';\nif (1) /\"/.test(s), import(\"node:os\"), \"\";\nexport async function main() {}\n",
        &[],
    );
    assert!(found.contains("import() is not supported"), "{found}");
    for head in [
        "while (0)",
        "for (;0;)",
        "for await (const x of [])",
        "with (o)",
    ] {
        let found = reason(
            &format!(
                "{head} /\"/.test(''), import(\"node:os\"), \"\";\nexport async function main() {{}}\n"
            ),
            &[],
        );
        assert!(
            found.contains("import() is not supported"),
            "{head}: {found}"
        );
    }
    // After an ordinary `)` it divides, so a quote after it is a string.
    let bundle = build(&project(
        "const half = (4 + 4) / 2; const t = \"import('x')\" / 1;\nconst o = { if: (n) => n }; const q = o.if(8) / 2;\nexport async function main() { return [half, t, q]; }\n",
        &[],
    ))
    .unwrap();
    assert!(bundle.source.contains("(4 + 4) / 2"));
    // Where either reading is possible, the file is refused, not guessed.
    for (main, expected) in [
        (
            "function f() {}\n/x/.test('') ;\nexport async function main() {}\n",
            "right after `}`",
        ),
        (
            "for (const m of /a/g.exec('a') ?? []) {}\nexport async function main() {}\n",
            "right after the word `of`",
        ),
        (
            "const r = 1 + /never closed\nexport async function main() {}\n",
            "a regular expression is never closed",
        ),
    ] {
        let found = reason(main, &[]);
        assert!(found.contains(expected), "{main}: {found}");
    }
    // Keywords and values still read the usual way.
    build(&project(
        "const a = 4, b = 2; let i = 0;\nconst r = [a / b, i++ / 2, typeof /x/.source, a.of / b, a.return / b];\nexport async function main() { return /\\/[/]/.test('/') ? r : `${/q/.test('q')}`; }\n",
        &[],
    ))
    .unwrap();
}

#[test]
fn characters_outside_ascii_are_only_accepted_inside_text() {
    // U+2028 ends a `//` comment as it does when the file runs, so what
    // follows it is code and is checked as code.
    let hidden = reason(
        "// note\u{2028}import('node:os');\nexport async function main() {}\n",
        &[],
    );
    assert!(hidden.contains("import() is not supported"), "{hidden}");
    let hidden = reason(
        "// note\u{2029}export * from './x.js';\nexport async function main() {}\n",
        &[("src/x.js", "export const x = 1;\n")],
    );
    assert!(hidden.contains("`export *` is not supported"), "{hidden}");
    for main in [
        "const caf\u{e9} = 1;\nexport async function main() {}\n",
        "const a =\u{a0}1;\nexport async function main() {}\n",
        "const a = 1;\u{feff}\nexport async function main() {}\n",
        "export async function main() { return \u{ff07}x\u{ff07}; }\n",
    ] {
        let found = reason(main, &[]);
        assert!(found.contains("outside plain ASCII"), "{main:?}: {found}");
    }
    // Inside strings, templates, comments and regular expressions it is text.
    let bundle = build(&project(
        "// caf\u{e9}\n/* \u{2028} \u{65e5}\u{672c} */\nconst a = 'caf\u{e9}\u{2028}', b = `\u{65e5}${a}\u{672c}`, c = /\u{e9}+/;\nexport async function main() { return [a, b, c]; }\n",
        &[],
    ))
    .unwrap();
    assert!(bundle.source.contains("const a = 'caf\u{e9}\u{2028}'"));
}

#[test]
fn a_hashbang_line_is_refused() {
    let found = reason(
        "#!/usr/bin/env deno\nexport async function main() {}\n",
        &[],
    );
    assert!(found.contains("starts with a `#!` line"), "{found}");
}

#[test]
fn assigning_to_an_exported_function_or_class_is_refused() {
    for body in [
        "greet = () => 'changed';",
        "greet += 1;",
        "greet ||= null;",
        "greet++;",
        "--greet;",
        "function later() { greet = null; }",
    ] {
        let found = reason(
            &format!(
                "export function greet() {{ return 'hi'; }}\n{body}\nexport async function main() {{}}\n"
            ),
            &[],
        );
        assert!(
            found.contains("it assigns a new value to `greet`, which it exports"),
            "{body}: {found}"
        );
    }
    let found = reason(
        "class Counter {}\nCounter = null;\nexport { Counter };\nexport async function main() {}\n",
        &[],
    );
    assert!(found.contains("`Counter`"), "{found}");
    // Reading, comparing, calling and setting a property are not assignments.
    build(&project(
        "export function greet() { return 'hi'; }\ngreet.count = 0;\nconst same = greet == greet, less = greet <= greet, arrow = (greet) => greet;\nexport async function main() { return [same, less, arrow(greet)()]; }\n",
        &[],
    ))
    .unwrap();
}

mod sandbox {
    use super::*;
    use code_execution::domain::{
        EventKind, ExecuteRequest, ExecutionService, Limits, Outcome, RunEnvironment,
    };
    use code_execution::outbound::deno::DenoRunner;
    use std::sync::Arc;
    use std::time::Duration;

    /// Run a built module in code execution's real Deno sandbox.
    async fn run(source: String, input: serde_json::Value) -> Outcome {
        let root = tempfile::tempdir().unwrap();
        let binary = tokio::process::Command::new("which")
            .arg("deno")
            .output()
            .await
            .unwrap();
        assert!(binary.status.success(), "Deno 2.9.6 must be on PATH");
        let binary = std::path::PathBuf::from(String::from_utf8(binary.stdout).unwrap().trim());
        let runner = DenoRunner::new(binary, root.path().to_owned(), 128)
            .await
            .unwrap();
        let service = ExecutionService::new(Arc::new(runner), Limits::default()).unwrap();
        let mut handle = service
            .execute(
                ExecuteRequest {
                    source,
                    timeout_ms: 20_000,
                },
                RunEnvironment {
                    input: Some(input),
                    ..RunEnvironment::default()
                },
            )
            .unwrap();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(30), handle.events.recv())
                .await
                .unwrap()
                .unwrap();
            if let EventKind::Finished { outcome } = event.kind {
                return outcome;
            }
        }
    }

    fn value(outcome: Outcome) -> serde_json::Value {
        match outcome {
            Outcome::Succeeded { value } => value,
            other => panic!("the run did not succeed: {other:?}"),
        }
    }

    #[tokio::test]
    #[ignore = "requires pinned Deno runtime"]
    async fn a_value_computed_across_two_files_comes_back() {
        let bundle = build(&project(
            "import { total } from './lib/math.js';\nexport async function main({ input }) { return { total: total(input.numbers) }; }\n",
            &[(
                "src/lib/math.js",
                "const add = (a, b) => a + b;\nexport function total(numbers) { return numbers.reduce(add, 0); }\n",
            )],
        ))
        .unwrap();
        let result = value(run(bundle.source, serde_json::json!({"numbers": [1, 2, 39]})).await);
        assert_eq!(result, serde_json::json!({"total": 42}));
    }

    #[tokio::test]
    #[ignore = "requires pinned Deno runtime"]
    async fn every_supported_form_runs_as_a_module_would() {
        let main = r#"import config from './config.json' with { type: 'json' };
import greet, { PREFIX as prefix, Counter } from './lib/greet.js';
import * as math from './lib/math.js';
import { doubled } from './lib/re-export.js';
import { ready } from './lib/slow.js';
import './lib/side-effect.js';

// A call before the import it uses, textually, still sees the import.
const early = hoisted();
function hoisted() { return math.add(1, 1); }

export const version = 3;
export default 'entry default';
export async function main({ input }) {
  const counter = new Counter();
  counter.bump();
  counter.bump();
  return {
    greeting: greet(input.name),
    prefix,
    limit: config.limit,
    sum: math.add(2, 3),
    doubled: doubled(21),
    count: counter.count,
    ready,
    early,
    effect: globalThis.__effect,
    frozen: Object.isFrozen(math),
    text: "import x from 'lodash'",
  };
}
"#;
        let bundle = build(&project(
            main,
            &[
                ("src/config.json", "{\"limit\": 5}"),
                (
                    "src/lib/greet.js",
                    "import { add } from './math.js';\nexport const PREFIX = 'Hello';\nexport class Counter { count = 0; bump() { this.count = add(this.count, 1); } }\nexport default function greet(name) { return `${PREFIX}, ${name}`; }\n",
                ),
                (
                    "src/lib/math.js",
                    "export const add = (a, b) => a + b;\nconst twice = (n) => n * 2;\nexport { twice as double };\n",
                ),
                ("src/lib/re-export.js", "export { double as doubled } from './math.js';\n"),
                (
                    "src/lib/slow.js",
                    "export const ready = await new Promise((resolve) => setTimeout(() => resolve('waited'), 5));\n",
                ),
                ("src/lib/side-effect.js", "globalThis.__effect = 'ran';\n"),
            ],
        ))
        .unwrap();
        let result = value(run(bundle.source, serde_json::json!({"name": "Ada"})).await);
        assert_eq!(
            result,
            serde_json::json!({
                "greeting": "Hello, Ada",
                "prefix": "Hello",
                "limit": 5,
                "sum": 5,
                "doubled": 42,
                "count": 2,
                "ready": "waited",
                "early": 2,
                "effect": "ran",
                "frozen": true,
                "text": "import x from 'lodash'",
            })
        );
    }

    #[tokio::test]
    #[ignore = "requires pinned Deno runtime"]
    async fn a_thrown_error_in_an_imported_file_fails_the_run() {
        let bundle = build(&project(
            "import { fail } from './fail.js';\nexport async function main() { return fail(); }\n",
            &[(
                "src/fail.js",
                "export function fail() { throw new Error('from the other file'); }\n",
            )],
        ))
        .unwrap();
        match run(bundle.source, serde_json::Value::Null).await {
            Outcome::Failed { error } => {
                assert!(
                    error.message.contains("from the other file"),
                    "{}",
                    error.message
                );
            }
            other => panic!("expected a failed run: {other:?}"),
        }
    }
}
