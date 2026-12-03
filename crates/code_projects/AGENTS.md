# code_projects

## What it is

Code project storage in a Git repository. The domain service owns team scoping,
stale commit checks, deletion by owners or admins, and size limits. Artifacts REST handles reads,
repository control, and tokens; Git over HTTPS writes commits. Postgres stores metadata and audit rows.

## Boundaries

- `src/domain`: models, ports and use cases; no infrastructure dependencies.
- `src/outbound/artifacts_rest.rs`: Cloudflare Artifacts REST adapter. One client: 5 s connect, 30 s per call, 120 s for a file read (per-request override). The git writer (and so export) runs `git`, which `docker/Dockerfile.runtime` installs.
- `src/outbound/git_writer.rs`: bare Git cache and per-operation credential helper. Remotes are HTTPS only (`file://` is accepted only by this crate's tests). Every write measures the new commit's tree (sum of blob sizes) and refuses one over `MAX_REPO_BYTES` before it pushes.
- `src/outbound/secret_scanner.rs`: in-process secret scan of file paths, new file content and the version message before every commit (create and write, from routes and tools alike). Key formats extend `tooling/pii/scan.py`'s set. Also refused: a URL of any scheme with a password in it, a credential-named assignment with a random-looking value, and a credential-named key assigned a quoted value of 8 or more characters that is not a placeholder, a plain word or a dotted name. No external binary, so it cannot be skipped by a missing tool.
- `src/outbound/pg_code_repo.rs`: team-scoped Postgres queries and grants. `purge_due` takes only deleted rows past their window (a CHECK also ties `purge_after` to `deleted_at`), locks them, deletes their Cloudflare repository, then deletes metadata; a failed remote call records its attempt so untouched due rows get a turn before the next retry.
- `src/inbound/axum_router.rs`: authenticated `/code/projects` routes. Each call resolves the caller's team through entity access before passing its id to the service.
- `GET /code/projects/{id}/drafts` lists only open drafts in the caller's team.
- History starts at the current main head by default and follows commit ancestry, including commits promoted from a draft. `ref` starts at a draft branch head or exact commit before the 100-row limit; REST and `ProjectHistory` share this behavior. A commit written on a draft keeps the draft's name in `branch`; once that draft is merged its rows also carry `merged_into: "main"`, read from `code_drafts.state`. When and by whom a draft was merged is not stored.
- `src/inbound/toolset.rs`: project authoring tools for workspace agents and public MCP. No publish or approval tool exists. `ai_tools` registers them only in a process that wired the service.
- `services/agent_harness_service` mounts the router at the API root only when `CODE_PROJECTS_ENABLED` is true; the same service instance backs agent tools.

## Worker projects run

A project of kind `worker` runs as one worker (`worker_entities.project_id`). The service knows workers only through `WorkerRuntimePort`; the harness wires it when `WORKERS_ENABLED` is also on, and without it a worker project is files and history only.

- `src/domain/bundle.rs` builds the one ES module a run takes from `amalgament.json` (`kind`, `entry`, `manifest`; unknown fields refused) and the entry's relative imports. In process, deterministic, no network. The supported subset and what is refused are listed at the top of the file; anything outside it, and anything the tokenizer (`bundle/lexer.rs`) cannot read with certainty, is refused with a plain reason rather than built wrong. These are build checks so that what is built means what was written; they are not a security boundary. The sandbox a run executes in is the boundary. Recursion is bounded (template nesting 32, import depth 32) and the build runs on a blocking thread, never an async worker. The built module keeps the code runner's 64 KiB source limit. `deno bundle` is not used: in the pinned Deno it downloads a helper from a package registry on first use.
- Every commit that lands on main (create, write, restore, merge) is built from the tree `GitWriterPort::source_files` reads back from the cache, and handed to the runtime with the person who landed it. Only the files the entry reaches are read, one `git cat-file --batch` per round of imports. A merge names the draft head the person looked at (`merge_draft(.., expected_head)`, required by the route and `MergeDraft`); a draft that moved, in the database or only on the remote, is refused. The merged version is marked as a used draft: when it changes what the worker may reach, the workers side records no saver, so everyone allows it on the consent card first. A recovered commit has no known author and is not built; the next save builds its tree.
- A failed build never undoes the commit. The reason is stored in `code_projects.run_blocked_reason`, the worker keeps its version, and `run_state` (`GET /code/projects/{id}/run-state`, and the result of `WriteFiles`, `RestoreProject`, `MergeDraft` and `CreateCodeProject`) returns it. Reasons are shown to people: no Git words in them (a test checks).
- Builds of one project are serialized across hosts by `lock_builds` (a transaction-scoped advisory try-lock, retried without holding a connection while waiting), and a commit that is no longer main's head when it gets the lock is skipped, so an older version never lands on top of a newer one.
- Only the project's creator (until its worker exists) or someone who may edit that worker may change main: write, restore, merge. Others get `Forbidden`; any teammate may still read and write a draft.
- `write_worker_entry` replaces the entry file or the manifest as one commit; it is what `EditWorker` does for a project-built worker.

- Deleting a project stops its worker: the workers run path refuses new runs while the project is deleted, and runs again if it is restored.
- Project paths may not hold control characters or U+2028/U+2029.

## Writes and recovery

- A write, restore or merge pushes first and records second. Both run in one detached task, so a dropped request cannot split them.
- If the record is still lost (a crash, a database error), the remote head is ahead of the stored head. The next write gets the remote's lease refusal, `reconcile` adopts what the remote holds beyond the stored head (audit rows with `via = 'recovered'` and no author, since Git commits carry no person), and the caller gets the ordinary stale-edit conflict naming the true head. One conflict, then writes work again. A lost merge also closes its draft.
- `size_bytes` is the size of main's head tree, set on every main write, restore, merge and adoption. Rewriting a file does not add up. Each draft write is checked against the same cap but does not change the stored size.
- A draft branch takes writes only while its draft row is open; the service and the repository both check.

## Sandbox read access

`CodeProjectService::git_read_access(team, id)` hands a sandboxed coder's
egress the project's remote and a read-only token (`mint_read_token`, scope
`read`, two minutes) for that one repository, team-scoped like every read.
The token is not revoked by the caller: the proxy is still using it. Nothing
here lets a sandbox push; its changes come back through the tools.

## Support seats

Same rule as workers (`crates/workspace_workers/AGENTS.md`): a support seat is a member of the client's team, so it reads and edits that team's projects like any member, and deletion still needs a team owner or admin. A worker project's main is the exception above: a support seat changes it only with edit access to its worker. Nothing here runs or approves code: runs go through the workers run path, which refuses a support seat acting unattended. Any publish path added later must refuse one too.

## Checks

- `cargo test -p code_projects` for domain, REST and local Git tests. With Deno 2.9.6 on `PATH`, add `-- --include-ignored` to run built modules in the real sandbox.
- `cargo test -p code_projects --features postgres` with a migrated local Postgres for database tests.
- `cargo check -p code_projects`.
- `cargo test -p code_projects --features inbound,ai_tools` for HTTP status mapping and tool adapters.
