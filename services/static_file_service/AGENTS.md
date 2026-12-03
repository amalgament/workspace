# static_file_service (sfs)

## What it is

Shared infrastructure for file attachments across the product (documents,
email, chat). A deployable service for uploading, storing, and serving file
attachments: DynamoDB holds file metadata, S3 holds bytes, presigned URLs
handle upload.

## Start here

- `src/api.rs` + `src/api/context.rs`: router setup (`app`) and shared `AppState`.
- `src/api/file/`: the HTTP surface — `put_presigned_url.rs` (upload),
  `get_file.rs`, `metadata.rs`, `delete_file.rs`, `bulk_delete_file.rs`, and
  `serve_file.rs`: the file link `GET`/`HEAD /file/{id}` at the root.
- `src/api/event/`: S3 event handling (`s3_create.rs`, `s3_message.rs`) that
  marks a file uploaded once S3 confirms the object exists.
- `src/service/dynamodb/`: the DynamoDB item operations (`put_item.rs`,
  `get_item.rs`, `mark_uploaded.rs`, `delete_item.rs`).
- `src/service/s3/client.rs`: the S3 client wrapper.

## Scope

- Owns: file metadata (DynamoDB), file bytes (S3), presigned upload URLs, and
  the S3-event-driven "mark uploaded" transition.
- Not here: what entity a file is attached to (document, chat, etc.) — callers
  pass `models_sfs` references; this service doesn't know its callers' domains.

## Upload size

- A presigned URL only limits size when the caller sets `content_length`, which
  signs that exact size into the URL. Without it, an upload can be any size.

## Checks

- `cargo test -p static_file_service` (`SQLX_OFFLINE` unset).

## Gotchas

- Clients are given `{StaticFilePublicUrl}/file/{id}`. Upstream a CDN serves
  that path from the bucket; the single host has none, so this service answers
  it (`serve_file.rs`): GET redirects to a one-hour signed read, HEAD answers
  the stored content type. Like the CDN path, the link is the capability.
- A file is "pending" in DynamoDB until the S3 create event
  (`src/api/event/s3_create.rs`) marks it uploaded — a client finishing a
  presigned PUT does not itself update file state.
- Every route runs behind `agent_correlation::inbound::enforce_signed_scope`:
  a code-mode or routine dry-run credential is refused (403) outside the
  scope it signs (`agent_scope`). This service has no database, so it checks the signed
  claim, not the stored correlation; keep new routes inside `app`.
- `tree_trace` and `dynamodb_client_test` are test-only Cargo features; don't
  enable them in a deployed build.

## Related

- Rules: `.agents/rules/rust/guardrails.md`, `.agents/rules/rust/security.md`
