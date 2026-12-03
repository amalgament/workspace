# custom_connections

See `AGENTS.md` for how it works.

## Why a crate of its own

The vault (sealed logins, owner routes, the AI tool) and the outside call
(reqwest, the public-address resolver, OAuth token caching) are one feature
with one table, and neither belongs in `workspace_workers`: workers stay free
of reqwest and crypto and depend only on this crate's domain ports and types
(`ConnectionFetch`, `ConnectionTeams`, `FetchRequest`, `FetchResponse`). The
harness composes the adapters. A later caller (an app, a routine) can use the
same ports without depending on workers.

## Open work

- **No three-legged OAuth.** The recipes cover a pasted code, a username
  and password, and the OAuth password and client-credentials grants. An app
  whose only sign-in is "Sign in with <app>" (an authorization-code redirect)
  cannot be connected here yet. When such an app has a built-in (catalog)
  connection, the tool tells the AI to use `StartConnection` instead.
- Logins are sealed under a KMS envelope (repo rule CS-72,
  `outbound::kms_sealer`): a fresh AES-256 data key from KMS per seal, the
  encrypted data key stored beside the ciphertext (format version 2), the
  KMS encryption context and the AES-GCM associated data both bound to the
  team and connection, plaintext keys zeroized. The key is
  `CUSTOM_CONNECTIONS_KMS_KEY_ID` (Pulumi creates the key, its policy and
  the Doppler value in the harness stack). Without it the harness stores
  and opens no login. The same key seals worker webhook call bodies under
  their own purpose (`worker-webhook-delivery`); without the key the
  webhooks take no calls (503). The version 1 AES format (`aes_gcm_sealer`) is for
  tests and local runs only; production never wrote it, so no rows need
  re-sealing.

## Limits

- 60 calls a minute per connection, across every run of its team
  (`custom_connection_calls`, counted by one upsert that adds only under the
  cap, so parallel calls never pass it), on top of the run's call cap and
  the outside-action meter.
