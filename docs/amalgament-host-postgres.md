# Amalgament: Postgres on the host

Owner decision (2026-11-11): keep everything on AWS with no extra spend.
`macrodb` (the workspace) and `fusionauth` (sign-in) move from Neon to a
`postgres` service in the host's compose stack (`infra/amalgament/compose.yml`).
Neon stays usable until the cutover, and rollback is a settings flip.

## Shape

- **Service.** `pgvector/pgvector:0.8.7-pg18-bookworm`, pinned by digest
  (macrodb needs `vector`; PG 18 matches the local stack and is not older than
  Neon). Internal network only, no published port. Volume `postgres_data`.
  1 GB shared buffers, 3 GB effective cache, 500 connections (the services'
  prod pool maxima add up to about 390), 4 GB memory cap. Health check over
  TCP; every database user waits for it.
- **Roles.** `postgres/init.sh` creates `macrodb_owner` (owns `macrodb`) and
  `fusionauth_app` (owns `fusionauth`), each able to connect only to its own
  database, plus the two untrusted extensions (`vector` in public,
  `pg_stat_statements` in schema `monitoring`). It runs from the image's init
  directory on a new volume and from `setup-host.sh` on every run, which also
  resets both role passwords from Secrets Manager. FusionAuth gets no root
  credentials in host mode: its database and role exist, so silent mode only
  creates or upgrades its schema.
- **Switch.** `settings.json` `database.mode`: `neon` (default) or `host`.
  `env/generate.py` then points `DATABASE_URL`, `DATABASE_URL_READONLY` and
  `MACRO_DB_URL` at `macrodb-url` or `macrodb-host-url`, and FusionAuth at
  Neon or `postgres:5432`. The postgres service runs in both modes.
- **Secrets** (`secrets.json`, made by `create-secrets.sh`):
  `postgres-superuser-password` (first start only; admin work uses the
  container's local socket), `postgres-macrodb-owner-password`,
  `macrodb-host-url` (derived from the owner password). FusionAuth's role keeps
  `fusionauth-app-db-password`. `macrodb-url` and `fusionauth-db-password` are
  read in neon mode only.

## Backups

- **Hourly dump.** `postgres/backup.sh` (systemd `amalgament-pg-backup.timer`,
  hourly, installed by `setup-host.sh`, enabled only in host mode) writes a
  compressed custom-format `pg_dump` of each database, checks it reads back,
  and copies it to
  `s3://example-db-backups/postgres/hourly/<db>/<db>-<UTC>.dump`. The
  first good run of each UTC day also goes to `postgres/daily/<db>/`. The
  newest two stay in `/var/lib/amalgament/pg-work/backup`.
- **Bucket** (`provision-aws.sh`): versioned, public access blocked, TLS
  only. Lifecycle by prefix: `hourly/` expires after 2 days (at least 48
  dumps), `daily/` after 30 days; S3 counts from the next midnight UTC, so
  objects live up to a day longer. The host role may only `s3:PutObject` under
  `postgres/` (`provision-host.sh`), so the host can neither read nor delete
  backups.
- **Encryption** (2026-11-12). Default SSE-KMS with the key
  `alias/example-db-backups` and a Bucket Key. The key policy:
  - the account (its admins, through IAM) administers the key but has no
    `kms:Decrypt`, `kms:Encrypt` or `kms:CreateGrant`;
  - the host role (`amalgament-workspace`) may `kms:GenerateDataKey` and
    `kms:Encrypt` through S3 for this bucket only, and is explicitly denied
    `kms:Decrypt`, `kms:ReEncrypt*` and `kms:CreateGrant`;
  - only `example-backup-breakglass` may `kms:Decrypt`, through S3, for
    this bucket. That role can list and read `postgres/` and nothing else.
    It is assumable by a principal in this account whose own IAM allows it,
    with MFA, signed in within the last hour, for at most an hour
    (`BREAKGLASS_TRUST_ARN` narrows it to one principal).

  An admin can still rewrite the key policy (`kms:PutKeyPolicy`); that is the
  recovery path if the break-glass role is lost, and it shows in CloudTrail.
- **Why uploads are single-part.** SSE-KMS multipart uploads need
  `kms:Decrypt` as well as `kms:GenerateDataKey` (AWS: "Using server-side
  encryption with AWS KMS keys"), and the host must not decrypt. `backup.sh`
  uses `s3api put-object`, one PUT per dump, which needs only
  `GenerateDataKey`. One PUT takes up to 5 GiB; a bigger dump fails and
  alerts. At that size, split the dump or give the upload its own path; do
  not give the host `kms:Decrypt`. `aws s3 cp` switches to multipart above
  8 MB, so it must not come back here.
- **Object Lock.** Enabled on the existing bucket with
  `put-object-lock-configuration` (allowed on existing buckets; needs
  versioning, which is on; cannot be turned off again). No default retention:
  a bucket default would lock the hourly dumps too. `backup.sh` sets
  governance mode with a retain-until date 30 days out on each daily object,
  which needs `s3:PutObjectRetention` (host role, `postgres/daily/*` only)
  and a checksum header (`--checksum-algorithm SHA256`). The bucket policy
  refuses a daily upload without a lock and any upload that names a
  non-KMS encryption. In governance mode a principal with
  `s3:BypassGovernanceRetention` (admins) can still delete early; the host
  cannot. A locked daily dump gets its delete marker at 30 days as before;
  the old version is removed 30 days later, once its lock has passed.
- **Alerts** (`settings.database.alert_topic_arn`, the existing
  `example-alerts` topic, which emails the owner). A failed backup run
  triggers `amalgament-pg-backup-alert.service` (`OnFailure`). The hourly
  `amalgament-pg-backup-check.timer` (at :30 UTC) alerts when the last good run
  is over two hours old (7200 s), and again each hour it stays that way, which also catches a timer that stopped running. The
  messages are fixed text (host, check, time). The host role may
  `sns:Publish` to that topic only.
- **With the EBS snapshots.** DLM policy `policy-0123456789abcdef0` snapshots
  the host volume daily (7 daily, 4 weekly). The data directory is on that
  volume, so each snapshot holds a crash-consistent copy Postgres recovers by
  WAL replay, plus the two newest local dumps. The S3 dumps are the copy that
  survives losing the volume or its snapshots, the one to use for a single
  database, and the finer one: the recovery point is up to an hour old from S3
  and up to a day old from a snapshot. Neon's point-in-time restore has no
  equivalent here.

Check the timers: `systemctl list-timers 'amalgament-pg-backup*'` and
`journalctl -u amalgament-pg-backup.service -n 20`.

### Restore (break-glass)

The host can neither read the bucket nor decrypt a dump. Only the
break-glass role can, with MFA. Its link is the only thing the host gets.

One-time, on the laptop, a profile for the role (no secret in it):

```
# ~/.aws/config
[profile example-breakglass]
source_profile = amalgament
role_arn = arn:aws:iam::123456789012:role/example-backup-breakglass
mfa_serial = <your MFA device ARN>
duration_seconds = 3600
```

The source session must carry MFA for the trust policy to accept it. The
first provision is not done until this passes (runbook step 3 below):
`aws sts get-caller-identity --profile example-breakglass` must print the
break-glass role. If it is refused while MFA was used, the sign-in method
does not pass MFA to role sessions (some single sign-on paths do not). Then
create an IAM user with an MFA device for this, set `BREAKGLASS_TRUST_ARN`
to its ARN, re-run `provision-aws.sh`, point the profile's `source_profile`
at that user, and test again.

Then for each restore:

```
# Laptop: pick a dump and presign it as the break-glass role. The link
# carries that role's right to decrypt this one object for 15 minutes (and
# never past the session's own expiry).
aws s3 ls --profile example-breakglass s3://example-db-backups/postgres/daily/macrodb/
aws s3 presign --profile example-breakglass s3://example-db-backups/postgres/daily/macrodb/<file> --expires-in 900

# Host (sudo -i): the link in a file, not on a command line
install -d -m 0700 /var/lib/amalgament/pg-work/restore
cat >/var/lib/amalgament/pg-work/restore/url        # paste, then Ctrl-D
```

Then, from the checkout on the host. `restore.sh` downloads the dump into
`pg-work/restore`, removes the link file, and restores:

```
# Side by side first (the services never read it):
infra/amalgament/postgres/restore.sh --db macrodb --from-url-file /var/lib/amalgament/pg-work/restore/url --into macrodb_check
# Replace the live one: stop its writers first. The dump is already downloaded.
docker compose -f infra/amalgament/compose.yml stop $(docker compose -f infra/amalgament/compose.yml ps --services | grep -vxE 'edge|kafka|redis|opensearch|postgres')
infra/amalgament/postgres/restore.sh --db macrodb --file /var/lib/amalgament/pg-work/restore/<file> --replace
sudo infra/amalgament/setup-host.sh --settings /opt/amalgament/settings.json --binaries /opt/amalgament/bin --web /opt/amalgament/web
```

A link presigned with any other profile (or expired) is refused, and
`restore.sh --from-s3` with the host's own role is refused; both stop with a
message naming the break-glass role. Remove the downloaded dump when done
(`restore.sh` prints its path): it holds customer data in the clear.

`restore.sh` refuses a target that holds tables unless `--replace`, checks
that the dump's owners and extensions exist here, restores in one
transaction, and analyzes. A local dump in `pg-work/backup` restores the same
way with `--file` and no break-glass step. Drop `*_check` databases afterwards.

### Backup hardening runbook (owner decision, 2026-11-12)

In order; each script prints live against wanted and asks first. The
metadata steps share these runs (`docs/amalgament-self-host.md`, "Hardening
runbook").

1. `AWS_PROFILE=amalgament ./infra/amalgament/provision-host.sh --settings <settings.json>`:
   accept the role policy change that adds `DatabaseBackupsLock`.
2. `AWS_PROFILE=amalgament ./infra/amalgament/provision-aws.sh`: accept, in
   order, the break-glass role and its policy, the key (check the key policy
   statements match "Encryption" above), the default encryption, Object Lock
   (permanent), and the bucket policy. Note the key ARN it prints.
3. Required, before anything else: the break-glass MFA test.
   `aws sts get-caller-identity --profile example-breakglass` must print
   `assumed-role/example-backup-breakglass/...`. If it is refused, the
   fallback is `BREAKGLASS_TRUST_ARN` pointing at an IAM user with an MFA
   device (see "Restore (break-glass)"); re-run step 2 and test again. Do not
   leave this for the first incident: until it passes, no one can decrypt a
   backup without rewriting the key policy.
4. Host settings: `"backup_kms_key": "alias/example-db-backups"` in
   `database`. Without it `backup.sh` fails in host mode (and alerts).
5. Check (host mode only; in neon mode the timers are off):
   - `systemctl start amalgament-pg-backup.service; journalctl -u amalgament-pg-backup.service -n 20`
     shows both databases backed up.
   - Laptop: `aws s3api head-object --bucket example-db-backups --key postgres/daily/macrodb/<file>`
     shows `ServerSideEncryption` `aws:kms`, the key ARN, `BucketKeyEnabled`
     true, `ObjectLockMode` `GOVERNANCE` and a retain-until date 30 days out.
     An hourly object shows no lock.
   - One restore through the break-glass link with `--into macrodb_check`.
   - The host cannot decrypt: on the host,
     `restore.sh --db macrodb --from-s3 s3://example-db-backups/postgres/daily/macrodb/<file> --into x`
     stops with the break-glass message.

## Cutover

`infra/amalgament/cutover-to-host-postgres.sh` (`preflight`, `rehearse`, `run`,
`rollback`). It reads Neon credentials from Secrets Manager with the instance
role, into private env files; nothing goes to argv and nothing is written to
Neon.

### Before the window (no downtime)

1. Merge and copy this branch to the host checkout, as for any release.
2. The owner, on the laptop, creates the three new secrets. `create-secrets.sh`
   generates values into a 0700 temp dir and passes them as `file://` paths;
   existing secrets are left alone:

   ```
   AWS_PROFILE=amalgament ./infra/amalgament/create-secrets.sh --settings infra/amalgament/settings.example.json
   ```

   It should print `created amalgament/prod/postgres-superuser-password`,
   `...postgres-macrodb-owner-password` and `...macrodb-host-url`, and
   `exists` for the rest.
3. The owner creates the bucket and the role grants (S3 put, SNS publish). Both
   scripts are idempotent. `provision-host.sh` replaces the role's whole
   inline policy, so it prints a diff against the live policy (`-` live, `+`
   the script) and writes only after a `y`. Answer no if any `-` line is
   something the role still needs:

   ```
   AWS_PROFILE=amalgament ./infra/amalgament/provision-host.sh --settings <settings.json with the database block below>
   AWS_PROFILE=amalgament ./infra/amalgament/provision-aws.sh
   ```

   `provision-aws.sh` needs the host role, so `provision-host.sh` runs first.

4. On the host, add to `/opt/amalgament/settings.json`:
   `"database": {"mode": "neon", "backup_bucket": "example-db-backups", "backup_kms_key": "alias/example-db-backups", "alert_topic_arn": "arn:aws:sns:us-east-2:123456789012:example-alerts"}`.
5. On the host run `setup-host.sh` as usual. Still on Neon; it now also starts
   `postgres` and runs `init.sh`. Check: `docker compose -f infra/amalgament/compose.yml ps postgres` is healthy.
6. `sudo infra/amalgament/cutover-to-host-postgres.sh rehearse --settings /opt/amalgament/settings.json`.
   It dumps Neon live, restores into `*_rehearsal`, compares, drops them and
   prints the timings. Small row differences from live writes are expected;
   a migrations mismatch fails it. A Neon "out of memory" here will happen in
   the window too: retry, or raise the Neon compute for the window.

### The window

```
sudo infra/amalgament/cutover-to-host-postgres.sh run --settings /opt/amalgament/settings.json \
  --binaries /opt/amalgament/bin --web /opt/amalgament/web
```

What it does: preflight; stops every running service except the edge,
Kafka, Redis, OpenSearch and postgres (downtime starts); waits until Neon has
no sessions from `macrodb_owner` or `fusionauth_app` and stops if another
client still holds one; dumps each database from Neon, restores it over the
empty host database, and compares exact row counts per table and a digest of
`_sqlx_migrations` (version, checksum, success) with Neon; on a match sets
`database.mode` to `host` (the old file is kept as
`settings.json.before-host-<time>`) and runs `setup-host.sh`, which renders
the env files, checks the host macrodb's migrations, starts the stack and
waits for every health check; then requires host sessions as both roles and
none on Neon. Any failure before the flip restarts the stopped services on
Neon. Dumps, counts and diffs stay in `/var/lib/amalgament/pg-work/cutover/<time>/`.

Expected downtime: about 5 to 10 minutes for 70 MB (stop under a minute, dump
and restore a minute or two, `setup-host.sh` a few minutes, FusionAuth's
start the longest). The rehearsal gives the dump and restore figures.

After: sign in at the console, open and save a document, and check
`systemctl list-timers 'amalgament-pg-backup*'`. Run one backup by hand
(`systemctl start amalgament-pg-backup.service`, then the journal) to prove the
bucket grant, and one alert (`systemctl start amalgament-pg-backup-alert.service`;
the email says the backup failed, which is the test) to prove the SNS grant. Leave Neon untouched for a few days as the fallback copy.

### Rollback

```
sudo infra/amalgament/cutover-to-host-postgres.sh rollback --settings /opt/amalgament/settings.json \
  --binaries /opt/amalgament/bin --web /opt/amalgament/web
```

Sets `database.mode` back to `neon` and runs `setup-host.sh`. The host
databases are left as they are. Anything written after the cutover exists only
on the host: right after the cutover that is nothing, later it is real data.
To carry it back, stop the writers, dump the host databases with `backup.sh`
(or `pg_dump` in the container), restore them into Neon with an operator
connection, then roll back. If `setup-host.sh` fails after the flip, the
services are partly down in host mode: fix and re-run it, or roll back.

## Tests

- `infra/amalgament/postgres/test-local.sh SCRATCH_DIR`: scratch server (local
  binaries with pgvector, TCP only), `init.sh` twice, every macrodb migration
  as `macrodb_owner`; `backup.sh` hourly and daily keys, local pruning, the
  freshness check, and (with a stub AWS CLI) the S3 keys, single-part
  SSE-KMS uploads, the lock on daily uploads only, both SNS alerts, and
  nothing in neon mode; `restore.sh --into` with exact counts and the
  migrations digest, refusal of a non-empty target, `--replace`. It does not
  cover `restore.sh --from-url-file` or `--from-s3`.
- `provision-host.sh`'s policy prompt, with a stub AWS CLI: a changed policy
  prints the diff and writes nothing without a `y` (or without a terminal),
  writes after a `y`, and an unchanged policy is not rewritten. The same
  prompt now also covers the metadata options, and `--yes` answers it.
  `provision-aws.sh`'s backup prompts and `imds-guard.sh` have no test; the
  KMS, Object Lock and iptables behavior needs AWS and a host to check.
- `infra/amalgament/postgres/test-cutover-local.sh SCRATCH_DIR`: a Neon stand-in
  and a host stand-in; `preflight`, `rehearse`, `run` (without `setup-host.sh`),
  `rollback`, and the refusals.
- Both need no Docker or AWS. The container path (entrypoint init, health
  check, `backup.sh` and `restore.sh` through `docker exec`, FusionAuth 1.62.1
  creating its schema on PG 18 without root credentials, and starting again
  after a `--replace` restore) was checked once in a throwaway Colima VM on
  2026-11-11.
