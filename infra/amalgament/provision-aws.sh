#!/usr/bin/env bash
# Creates the AWS resources the Amalgament single-host deployment needs, in
# place of LocalStack (docs/amalgament-self-host.md). Idempotent: re-running
# creates only what is missing and changes nothing that exists, except where
# a section says otherwise.
#
#   AWS_PROFILE=amalgament ./infra/amalgament/provision-aws.sh [--yes]
#
# The backup protection at the end (KMS key, break-glass role, bucket
# encryption, Object Lock, bucket policy) prints each live setting against
# the wanted one and changes it only after a `y` at the prompt, or with
# --yes (pass it only after reading a run without it). It needs the host
# role from provision-host.sh, so run that first.
#
# Names: queues use the upstream production names (crates/macro_queues), so
# ENVIRONMENT=prod resolves them; buckets carry an amalgament- prefix because
# S3 names are global. Attributes follow infra/stacks/* (DLQ maxReceiveCount 5
# and 14-day retention unless noted).
set -euo pipefail

YES=0
while [ $# -gt 0 ]; do
  case "$1" in
    --yes) YES=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
REGION="${REGION:-us-east-2}"
APP_ORIGIN="${APP_ORIGIN:-https://console.amalgament.com}"
aws() { command aws --region "$REGION" "$@"; }
ACCOUNT="$(aws sts get-caller-identity --query Account --output text)"
say() { printf '%s\n' "$*"; }

# ── S3 ──────────────────────────────────────────────────────────────────────
BUCKETS=(doc-storage docx-upload static-file-storage email-attachments bulk-upload-staging call-recording agent-session-changes github-pull-request-patches)
CORS=$(cat <<JSON
{"CORSRules":[{"AllowedOrigins":["$APP_ORIGIN"],"AllowedMethods":["GET","PUT","POST","DELETE","HEAD"],"AllowedHeaders":["*"],"ExposeHeaders":["ETag"],"MaxAgeSeconds":3000}]}
JSON
)
for base in "${BUCKETS[@]}"; do
  b="amalgament-${base}-prod"
  if aws s3api head-bucket --bucket "$b" 2>/dev/null; then
    say "bucket $b exists"
  else
    aws s3api create-bucket --bucket "$b" --create-bucket-configuration "LocationConstraint=$REGION" >/dev/null
    say "bucket $b created"
  fi
  aws s3api put-public-access-block --bucket "$b" --public-access-block-configuration \
    BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true
  aws s3api put-bucket-encryption --bucket "$b" --server-side-encryption-configuration \
    '{"Rules":[{"ApplyServerSideEncryptionByDefault":{"SSEAlgorithm":"AES256"}}]}'
  aws s3api put-bucket-cors --bucket "$b" --cors-configuration "$CORS"
  # Versioned so a bad delete or overwrite can be undone; old versions expire.
  aws s3api put-bucket-versioning --bucket "$b" --versioning-configuration Status=Enabled
  if [ "$base" != doc-storage ]; then
    aws s3api put-bucket-lifecycle-configuration --bucket "$b" --lifecycle-configuration \
      '{"Rules":[{"ID":"old-versions","Status":"Enabled","Filter":{},"NoncurrentVersionExpiration":{"NoncurrentDays":30},"AbortIncompleteMultipartUpload":{"DaysAfterInitiation":7}}]}' >/dev/null
  fi
done
aws s3api put-bucket-lifecycle-configuration --bucket example-doc-storage --lifecycle-configuration \
  '{"Rules":[{"ID":"temp-files","Status":"Enabled","Filter":{"Prefix":"temp_files/"},"Expiration":{"Days":1}},{"ID":"old-versions","Status":"Enabled","Filter":{},"NoncurrentVersionExpiration":{"NoncurrentDays":30}}]}'

# ── Postgres backups (postgres/backup.sh, docs/amalgament-host-postgres.md) ──
# Hourly pg_dumps of the host database (postgres/hourly/, kept 2 days, so at
# least 48) and one a day (postgres/daily/, kept 30 days). S3 counts lifecycle
# days from the next midnight UTC, so objects live up to a day longer. The
# host role may only put objects under postgres/ (provision-host.sh). Must
# match settings database.backup_bucket. Encryption, Object Lock and the
# bucket policy are set at the end ("Backup protection").
BACKUP_BUCKET="${BACKUP_BUCKET:-example-db-backups}"
if aws s3api head-bucket --bucket "$BACKUP_BUCKET" 2>/dev/null; then
  say "bucket $BACKUP_BUCKET exists"
else
  aws s3api create-bucket --bucket "$BACKUP_BUCKET" --create-bucket-configuration "LocationConstraint=$REGION" >/dev/null
  say "bucket $BACKUP_BUCKET created"
fi
aws s3api put-public-access-block --bucket "$BACKUP_BUCKET" --public-access-block-configuration \
  BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true
aws s3api put-bucket-versioning --bucket "$BACKUP_BUCKET" --versioning-configuration Status=Enabled
aws s3api put-bucket-lifecycle-configuration --bucket "$BACKUP_BUCKET" --lifecycle-configuration \
  '{"Rules":[{"ID":"hourly-2-days","Status":"Enabled","Filter":{"Prefix":"postgres/hourly/"},"Expiration":{"Days":2},"NoncurrentVersionExpiration":{"NoncurrentDays":1}},{"ID":"daily-30-days","Status":"Enabled","Filter":{"Prefix":"postgres/daily/"},"Expiration":{"Days":30},"NoncurrentVersionExpiration":{"NoncurrentDays":30}},{"ID":"other-30-days","Status":"Enabled","Filter":{},"NoncurrentVersionExpiration":{"NoncurrentDays":30},"AbortIncompleteMultipartUpload":{"DaysAfterInitiation":7}}]}' >/dev/null

# ── SQS ─────────────────────────────────────────────────────────────────────
queue_url() { aws sqs get-queue-url --queue-name "$1" --query QueueUrl --output text 2>/dev/null || true; }
queue_arn() { aws sqs get-queue-attributes --queue-url "$(queue_url "$1")" --attribute-names QueueArn --query Attributes.QueueArn --output text; }

# make_queue NAME VISIBILITY MAX_RECEIVE [fifo]  (MAX_RECEIVE 0 = no DLQ)
make_queue() {
  local name="$1" vis="$2" max="$3" fifo="${4:-}"
  local attrs="{\"VisibilityTimeout\":\"$vis\",\"MessageRetentionPeriod\":\"345600\""
  if [ "$max" != 0 ]; then
    local dlq="${name%-prod*}-dlq-prod"; [ -n "$fifo" ] && dlq="${name%-prod.fifo}-dlq-prod.fifo"
    if [ -z "$(queue_url "$dlq")" ]; then
      local dattrs="{\"MessageRetentionPeriod\":\"1209600\"}"
      [ -n "$fifo" ] && dattrs="{\"MessageRetentionPeriod\":\"1209600\",\"FifoQueue\":\"true\"}"
      aws sqs create-queue --queue-name "$dlq" --attributes "$dattrs" >/dev/null
      say "queue $dlq created"
    fi
    local redrive; redrive=$(printf '{"deadLetterTargetArn":"%s","maxReceiveCount":"%s"}' "$(queue_arn "$dlq")" "$max")
    attrs="$attrs,\"RedrivePolicy\":$(python3 -I -c 'import json,sys; print(json.dumps(sys.argv[1]))' "$redrive")"
  fi
  [ -n "$fifo" ] && attrs="$attrs,\"FifoQueue\":\"true\",\"ContentBasedDeduplication\":\"true\""
  attrs="$attrs}"
  if [ -n "$(queue_url "$name")" ]; then
    say "queue $name exists"
  else
    aws sqs create-queue --queue-name "$name" --attributes "$attrs" >/dev/null
    say "queue $name created"
  fi
}

make_queue slack-import-queue-prod 900 5
make_queue document-text-extractor-lambda-queue-prod 300 1
make_queue delete-chat-handler-queue-prod 30 5
make_queue email-service-scheduled-queue-prod 30 5
make_queue email-service-gmail-ops-queue-prod 60 3
make_queue email-service-gmail-ops-retry-queue-prod 60 100
make_queue notification-queue-prod 30 5
make_queue notification-ingress-queue-prod 30 2
make_queue search-event-queue-prod 120 2
make_queue ai-projection-queue-prod 120 2
make_queue convert-service-queue-prod 30 2
make_queue delete-document-handler-queue-prod 30 5
make_queue email-sfs-delete-queue-prod 60 5
make_queue email-service-sfs-mapper-queue-prod 60 5
make_queue contacts-queue-prod 30 5
make_queue push-delivery-queue-prod 30 5
make_queue webhook-event-queue-prod.fifo 30 20 fifo
make_queue static-file-s3-event-notification-queue-prod 30 0
make_queue email-service-refresh-queue-prod 300 5
make_queue email-service-gmail-webhook-queue-prod 60 3
make_queue email-service-gmail-webhook-retry-queue-prod 60 100
make_queue email-service-backfill-queue-prod 60 20
make_queue email-service-crm-cleanup-queue-prod 60 5
make_queue bulk-upload-queue-prod 315 5
make_queue document-upload-finalizer-queue-prod 300 5
make_queue reminder-dispatch-queue-prod 60 5
make_queue calendar-reminder-dispatch-queue-prod 60 5
make_queue calendar-service-backfill-queue-prod 60 20
make_queue organization-retention-handler-queue-prod 300 5
# S3 upload events for the on-host search indexer (a Lambda upstream).
make_queue example-search-upload-s3-events 300 5

# ── SNS fan-out of doc-storage ObjectCreated (S3 allows one destination per
# event type; raw delivery keeps the S3 Records format the consumers parse) ──
TOPIC_ARN=$(aws sns create-topic --name example-doc-storage-object-created --query TopicArn --output text)
aws sns set-topic-attributes --topic-arn "$TOPIC_ARN" --attribute-name Policy --attribute-value "$(cat <<JSON
{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"s3.amazonaws.com"},"Action":"SNS:Publish","Resource":"$TOPIC_ARN","Condition":{"ArnLike":{"aws:SourceArn":"arn:aws:s3:::example-doc-storage"},"StringEquals":{"aws:SourceAccount":"$ACCOUNT"}}}]}
JSON
)"
allow_topic() {
  local q="$1" url arn; url=$(queue_url "$q"); arn=$(queue_arn "$q")
  local policy
  policy=$(printf '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"sns.amazonaws.com"},"Action":"sqs:SendMessage","Resource":"%s","Condition":{"ArnEquals":{"aws:SourceArn":"%s"}}}]}' "$arn" "$TOPIC_ARN")
  aws sqs set-queue-attributes --queue-url "$url" --attributes "$(python3 -I -c 'import json,sys; print(json.dumps({"Policy": sys.argv[1]}))' "$policy")"
  if ! aws sns list-subscriptions-by-topic --topic-arn "$TOPIC_ARN" --query 'Subscriptions[].Endpoint' --output text | tr '\t' '\n' | grep -qx "$arn"; then
    aws sns subscribe --topic-arn "$TOPIC_ARN" --protocol sqs --notification-endpoint "$arn" --attributes RawMessageDelivery=true >/dev/null
    say "subscribed $q"
  fi
}
allow_topic document-upload-finalizer-queue-prod
allow_topic example-search-upload-s3-events
aws s3api put-bucket-notification-configuration --bucket example-doc-storage --notification-configuration \
  "{\"TopicConfigurations\":[{\"TopicArn\":\"$TOPIC_ARN\",\"Events\":[\"s3:ObjectCreated:*\"]}]}"

# static-file-storage ObjectCreated -> its own queue (static-file-service.ts).
SF_ARN=$(queue_arn static-file-s3-event-notification-queue-prod)
SF_POLICY=$(printf '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"s3.amazonaws.com"},"Action":"sqs:SendMessage","Resource":"%s","Condition":{"ArnLike":{"aws:SourceArn":"arn:aws:s3:::example-static-file-storage"},"StringEquals":{"aws:SourceAccount":"%s"}}}]}' "$SF_ARN" "$ACCOUNT")
aws sqs set-queue-attributes --queue-url "$(queue_url static-file-s3-event-notification-queue-prod)" \
  --attributes "$(python3 -I -c 'import json,sys; print(json.dumps({"Policy": sys.argv[1]}))' "$SF_POLICY")"
aws s3api put-bucket-notification-configuration --bucket example-static-file-storage --notification-configuration \
  "{\"QueueConfigurations\":[{\"QueueArn\":\"$SF_ARN\",\"Events\":[\"s3:ObjectCreated:*\"]}]}"

# ── DynamoDB (pay per request, point-in-time recovery on) ───────────────────
make_table() {
  local name="$1"; shift
  if aws dynamodb describe-table --table-name "$name" >/dev/null 2>&1; then
    say "table $name exists"
  else
    aws dynamodb create-table --table-name "$name" --billing-mode PAY_PER_REQUEST "$@" >/dev/null
    aws dynamodb wait table-exists --table-name "$name"
    say "table $name created"
  fi
  # A new table refuses this for a short while ("backups are being enabled").
  local tries=0
  until aws dynamodb update-continuous-backups --table-name "$name" \
    --point-in-time-recovery-specification PointInTimeRecoveryEnabled=true >/dev/null 2>&1; do
    tries=$((tries + 1)); [ "$tries" -ge 20 ] && { say "point-in-time recovery not enabled on $name"; return 1; }
    sleep 15
  done
}
make_table example-bulk-upload \
  --attribute-definitions AttributeName=PK,AttributeType=S AttributeName=SK,AttributeType=S \
  --key-schema AttributeName=PK,KeyType=HASH AttributeName=SK,KeyType=RANGE \
  --global-secondary-indexes '[{"IndexName":"DocumentPkIndex","KeySchema":[{"AttributeName":"SK","KeyType":"HASH"}],"Projection":{"ProjectionType":"ALL"}}]'
make_table example-connection-gateway \
  --attribute-definitions AttributeName=PK,AttributeType=S AttributeName=SK,AttributeType=S \
  --key-schema AttributeName=PK,KeyType=HASH AttributeName=SK,KeyType=RANGE \
  --global-secondary-indexes '[{"IndexName":"ConnectionPkIndex","KeySchema":[{"AttributeName":"SK","KeyType":"HASH"},{"AttributeName":"PK","KeyType":"RANGE"}],"Projection":{"ProjectionType":"ALL"}}]'
make_table example-static-file-metadata \
  --attribute-definitions AttributeName=file_id,AttributeType=S AttributeName=owner_id,AttributeType=S \
  --key-schema AttributeName=file_id,KeyType=HASH \
  --global-secondary-indexes '[{"IndexName":"owner-index","KeySchema":[{"AttributeName":"owner_id","KeyType":"HASH"}],"Projection":{"ProjectionType":"ALL"}}]'
make_table example-search-processing-backfill-jobs \
  --attribute-definitions AttributeName=id,AttributeType=S \
  --key-schema AttributeName=id,KeyType=HASH
aws dynamodb update-time-to-live --table-name example-search-processing-backfill-jobs \
  --time-to-live-specification Enabled=true,AttributeName=expires_at >/dev/null 2>&1 || true

# ── Backup protection (docs/amalgament-host-postgres.md, "Backups") ──────────
# The dumps hold the workspace and FusionAuth databases. A customer-managed
# KMS key encrypts them; its policy lets the host role encrypt but never
# decrypt, and only a break-glass role, assumed with MFA, decrypt. Daily
# dumps get a 30-day governance-mode Object Lock, set per object by
# backup.sh (no bucket default, so hourly dumps stay unlocked and expire).
HOST_ROLE="${HOST_ROLE:-amalgament-workspace}"
BREAKGLASS_ROLE="${BREAKGLASS_ROLE:-amalgament-backup-breakglass}"
# Who may assume the break-glass role (with MFA). The account root means any
# principal in this account whose own IAM policy allows sts:AssumeRole on it.
BREAKGLASS_TRUST_ARN="${BREAKGLASS_TRUST_ARN:-arn:aws:iam::$ACCOUNT:root}"
BACKUP_KEY_ALIAS="${BACKUP_KEY_ALIAS:-alias/example-db-backups}"
HOST_ROLE_ARN="arn:aws:iam::$ACCOUNT:role/$HOST_ROLE"
BREAKGLASS_ARN="arn:aws:iam::$ACCOUNT:role/$BREAKGLASS_ROLE"
PWORK="$(mktemp -d)"; trap 'rm -rf "$PWORK"' EXIT

# Canonical form for comparing policies: sorted keys, list order ignored, a
# one-element list equal to its element (AWS returns either).
canon() {
  python3 -I -c '
import json, sys
def c(v):
    if isinstance(v, dict): return {k: c(x) for k, x in v.items()}
    if isinstance(v, list):
        v = sorted((c(x) for x in v), key=lambda x: json.dumps(x, sort_keys=True))
        return v[0] if len(v) == 1 else v
    return v
raw = sys.stdin.read().strip()
print(json.dumps(c(json.loads(raw)) if raw else None, indent=2, sort_keys=True))'
}
confirm() {
  [ "$YES" = 1 ] && return 0
  local answer=""
  read -r -p "$1 [y/N] " answer </dev/tty || true
  [ "$answer" = y ] || [ "$answer" = Y ]
}
# changed WHAT LIVE_FILE WANT_FILE: 0 (and a diff) when they differ.
changed() {
  canon <"$2" >"$2.c"; canon <"$3" >"$3.c"
  if diff -q "$2.c" "$3.c" >/dev/null; then say "$1 is current"; return 1; fi
  say "$1: changes (- live, + this script)"
  diff -u "$2.c" "$3.c" | tail -n +3 || true
  return 0
}
stop() { say "$1 not changed; stopping"; exit 1; }

aws iam get-role --role-name "$HOST_ROLE" >/dev/null 2>&1 \
  || { say "role $HOST_ROLE does not exist; run provision-host.sh first, then this again"; exit 1; }

# Policies, built with no secrets in them: ARNs and names only.
python3 -I - "$PWORK" "$ACCOUNT" "$REGION" "$BACKUP_BUCKET" "$HOST_ROLE_ARN" "$BREAKGLASS_ARN" "$BREAKGLASS_TRUST_ARN" <<'PY'
import json, pathlib, sys
out, account, region, bucket, host, breakglass, trust = sys.argv[1:]
out = pathlib.Path(out)
b = f"arn:aws:s3:::{bucket}"
via_s3 = {"kms:ViaService": f"s3.{region}.amazonaws.com"}
# With an S3 Bucket Key the context is the bucket ARN; without, the object's.
s3_context = {"kms:EncryptionContext:aws:s3:arn": [b, f"{b}/*"]}
def write(name, doc):
    (out / name).write_text(json.dumps(doc, indent=2) + "\n")

write("breakglass-trust.json", {"Version": "2012-10-17", "Statement": [{
    "Sid": "AdminWithMfa", "Effect": "Allow", "Principal": {"AWS": trust}, "Action": "sts:AssumeRole",
    "Condition": {"Bool": {"aws:MultiFactorAuthPresent": "true"},
                  "NumericLessThan": {"aws:MultiFactorAuthAge": "3600"}}}]})
write("breakglass-policy.json", {"Version": "2012-10-17", "Statement": [
    {"Sid": "ListBackups", "Effect": "Allow", "Action": ["s3:ListBucket", "s3:ListBucketVersions"], "Resource": b},
    {"Sid": "ReadBackups", "Effect": "Allow",
     "Action": ["s3:GetObject", "s3:GetObjectVersion", "s3:GetObjectRetention"], "Resource": f"{b}/postgres/*"}]})
write("key-policy.json", {"Version": "2012-10-17", "Statement": [
    # Administration stays with the account (its admins, through IAM), but
    # not use: no Decrypt, Encrypt or CreateGrant here.
    {"Sid": "KeyAdministration", "Effect": "Allow", "Principal": {"AWS": f"arn:aws:iam::{account}:root"},
     "Action": ["kms:CreateAlias", "kms:DeleteAlias", "kms:UpdateAlias", "kms:DescribeKey", "kms:EnableKey",
                "kms:DisableKey", "kms:EnableKeyRotation", "kms:DisableKeyRotation", "kms:RotateKeyOnDemand",
                "kms:GetKeyPolicy", "kms:PutKeyPolicy", "kms:GetKeyRotationStatus", "kms:ListAliases",
                "kms:ListGrants", "kms:ListKeyPolicies", "kms:ListKeyRotations", "kms:ListResourceTags",
                "kms:RevokeGrant", "kms:RetireGrant", "kms:TagResource", "kms:UntagResource",
                "kms:UpdateKeyDescription", "kms:ScheduleKeyDeletion", "kms:CancelKeyDeletion"],
     "Resource": "*"},
    # backup.sh uploads single-part (put-object), which needs only
    # GenerateDataKey. Multipart SSE-KMS uploads would also need Decrypt.
    {"Sid": "HostEncryptOnly", "Effect": "Allow", "Principal": {"AWS": host},
     "Action": ["kms:GenerateDataKey", "kms:Encrypt"], "Resource": "*",
     "Condition": {"StringEquals": via_s3, "StringLike": s3_context}},
    {"Sid": "HostNeverDecrypts", "Effect": "Deny", "Principal": {"AWS": host},
     "Action": ["kms:Decrypt", "kms:ReEncryptFrom", "kms:ReEncryptTo", "kms:CreateGrant"], "Resource": "*"},
    {"Sid": "BreakGlassDecrypt", "Effect": "Allow", "Principal": {"AWS": breakglass},
     "Action": "kms:Decrypt", "Resource": "*",
     "Condition": {"StringEquals": via_s3, "StringLike": s3_context}}]})
write("bucket-policy.json", {"Version": "2012-10-17", "Statement": [
    {"Sid": "TlsOnly", "Effect": "Deny", "Principal": "*", "Action": "s3:*", "Resource": [b, f"{b}/*"],
     "Condition": {"Bool": {"aws:SecureTransport": "false"}}},
    # Every daily dump is written with a retention date (backup.sh).
    {"Sid": "DailyDumpsLocked", "Effect": "Deny", "Principal": "*", "Action": "s3:PutObject",
     "Resource": f"{b}/postgres/daily/*", "Condition": {"Null": {"s3:object-lock-mode": "true"}}},
    # An upload that names an encryption must name KMS (none: the default applies).
    {"Sid": "KmsOnly", "Effect": "Deny", "Principal": "*", "Action": "s3:PutObject", "Resource": f"{b}/*",
     "Condition": {"StringNotEquals": {"s3:x-amz-server-side-encryption": "aws:kms"},
                   "Null": {"s3:x-amz-server-side-encryption": "false"}}}]})
PY

# Break-glass role.
if aws iam get-role --role-name "$BREAKGLASS_ROLE" >/dev/null 2>&1; then
  aws iam get-role --role-name "$BREAKGLASS_ROLE" --query Role.AssumeRolePolicyDocument --output json >"$PWORK/live-trust.json"
  if changed "role $BREAKGLASS_ROLE trust" "$PWORK/live-trust.json" "$PWORK/breakglass-trust.json"; then
    confirm "write this trust policy?" || stop "trust policy"
    aws iam update-assume-role-policy --role-name "$BREAKGLASS_ROLE" --policy-document "file://$PWORK/breakglass-trust.json"
  fi
else
  say "role $BREAKGLASS_ROLE does not exist; trust policy:"; cat "$PWORK/breakglass-trust.json"
  confirm "create role $BREAKGLASS_ROLE?" || stop "role $BREAKGLASS_ROLE"
  aws iam create-role --role-name "$BREAKGLASS_ROLE" --max-session-duration 3600 \
    --description "Amalgament: read and decrypt database backups (MFA)" \
    --assume-role-policy-document "file://$PWORK/breakglass-trust.json" --tags Key=app,Value=amalgament >/dev/null
  say "role $BREAKGLASS_ROLE created"
fi
aws iam get-role-policy --role-name "$BREAKGLASS_ROLE" --policy-name backups-read --query PolicyDocument --output json \
  >"$PWORK/live-bg.json" 2>/dev/null || : >"$PWORK/live-bg.json"
if changed "role $BREAKGLASS_ROLE policy backups-read" "$PWORK/live-bg.json" "$PWORK/breakglass-policy.json"; then
  confirm "write this policy?" || stop "policy backups-read"
  aws iam put-role-policy --role-name "$BREAKGLASS_ROLE" --policy-name backups-read \
    --policy-document "file://$PWORK/breakglass-policy.json"
fi

# KMS key. A just-created role can take a few seconds to be accepted as a
# key policy principal, so creation retries.
KEY_ARN="$(aws kms describe-key --key-id "$BACKUP_KEY_ALIAS" --query KeyMetadata.Arn --output text 2>/dev/null || true)"
if [ -z "$KEY_ARN" ] || [ "$KEY_ARN" = None ]; then
  say "no key $BACKUP_KEY_ALIAS; key policy:"; cat "$PWORK/key-policy.json"
  confirm "create the backup KMS key with this policy?" || stop "KMS key"
  for try in 1 2 3 4 5 6; do
    KEY_ARN="$(aws kms create-key --description "Amalgament database backups" --key-usage ENCRYPT_DECRYPT \
      --key-spec SYMMETRIC_DEFAULT --policy "file://$PWORK/key-policy.json" --tags TagKey=app,TagValue=amalgament \
      --query KeyMetadata.Arn --output text 2>"$PWORK/kms.err")" && break
    grep -q MalformedPolicyDocument "$PWORK/kms.err" && [ "$try" -lt 6 ] || { cat "$PWORK/kms.err" >&2; exit 1; }
    say "key policy principals not visible to KMS yet; retrying in 10s"; sleep 10
  done
  aws kms create-alias --alias-name "$BACKUP_KEY_ALIAS" --target-key-id "$KEY_ARN"
  say "key $KEY_ARN created as $BACKUP_KEY_ALIAS"
else
  aws kms get-key-policy --key-id "$KEY_ARN" --policy-name default --query Policy --output text >"$PWORK/live-key.json"
  if changed "key $BACKUP_KEY_ALIAS policy" "$PWORK/live-key.json" "$PWORK/key-policy.json"; then
    confirm "write this key policy?" || stop "key policy"
    aws kms put-key-policy --key-id "$KEY_ARN" --policy-name default --policy "file://$PWORK/key-policy.json"
  fi
fi
aws kms enable-key-rotation --key-id "$KEY_ARN"

# Default encryption: SSE-KMS with that key and a Bucket Key (fewer KMS calls).
# Keep S3's SSE-C block: customer-provided keys let anyone with write access
# re-encrypt objects under a key only they hold.
printf '{"Rules":[{"ApplyServerSideEncryptionByDefault":{"SSEAlgorithm":"aws:kms","KMSMasterKeyID":"%s"},"BucketKeyEnabled":true,"BlockedEncryptionTypes":{"EncryptionType":["SSE-C"]}}]}\n' \
  "$KEY_ARN" >"$PWORK/encryption.json"
aws s3api get-bucket-encryption --bucket "$BACKUP_BUCKET" --query ServerSideEncryptionConfiguration --output json \
  >"$PWORK/live-enc.json" 2>/dev/null || : >"$PWORK/live-enc.json"
if changed "bucket $BACKUP_BUCKET default encryption" "$PWORK/live-enc.json" "$PWORK/encryption.json"; then
  confirm "set this default encryption? (existing objects keep theirs)" || stop "default encryption"
  aws s3api put-bucket-encryption --bucket "$BACKUP_BUCKET" --server-side-encryption-configuration "file://$PWORK/encryption.json"
fi

# Object Lock, enabled on the existing bucket. Needs versioning (set above).
# It cannot be turned off again. No default retention: backup.sh sets one per
# daily object.
LOCK="$(aws s3api get-object-lock-configuration --bucket "$BACKUP_BUCKET" \
  --query ObjectLockConfiguration.ObjectLockEnabled --output text 2>/dev/null || true)"
if [ "$LOCK" = Enabled ]; then
  say "bucket $BACKUP_BUCKET Object Lock is enabled"
  RULE="$(aws s3api get-object-lock-configuration --bucket "$BACKUP_BUCKET" --query ObjectLockConfiguration.Rule --output json)"
  [ "$RULE" = null ] || say "note: the bucket has a default retention ($RULE); this script expects none"
else
  [ "$(aws s3api get-bucket-versioning --bucket "$BACKUP_BUCKET" --query Status --output text)" = Enabled ] \
    || { say "versioning is not enabled on $BACKUP_BUCKET"; exit 1; }
  say "bucket $BACKUP_BUCKET: Object Lock is off. Enabling it is permanent (it cannot be disabled, and versioning can no longer be suspended)."
  confirm "enable Object Lock on $BACKUP_BUCKET (no default retention)?" || stop "Object Lock"
  aws s3api put-object-lock-configuration --bucket "$BACKUP_BUCKET" --object-lock-configuration '{"ObjectLockEnabled":"Enabled"}'
  say "Object Lock enabled"
fi

# Bucket policy.
aws s3api get-bucket-policy --bucket "$BACKUP_BUCKET" --query Policy --output text >"$PWORK/live-bp.json" 2>/dev/null \
  || : >"$PWORK/live-bp.json"
if changed "bucket $BACKUP_BUCKET policy" "$PWORK/live-bp.json" "$PWORK/bucket-policy.json"; then
  confirm "write this bucket policy?" || stop "bucket policy"
  aws s3api put-bucket-policy --bucket "$BACKUP_BUCKET" --policy "file://$PWORK/bucket-policy.json"
fi
say "backup key $KEY_ARN ($BACKUP_KEY_ALIAS); set settings database.backup_kms_key to $BACKUP_KEY_ALIAS"

say "done in $REGION for account $ACCOUNT"
