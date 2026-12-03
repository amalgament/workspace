#!/usr/bin/env bash
# Creates the Amalgament workspace host (docs/amalgament-self-host.md): an IAM
# role scoped to the deployment's own resources, a security group open only on
# 80/443, and one encrypted EC2 instance with Docker and the compose plugin.
# Administration is through SSM; there is no SSH key and port 22 is closed.
# Idempotent: existing pieces are found by name and reused, and an existing
# host is reported rather than replaced.
#
#   AWS_PROFILE=amalgament ./infra/amalgament/provision-host.sh --settings settings.json [--type m7i.xlarge] [--yes]
#
# Changes to what exists (the role's inline policy, an existing instance's
# metadata options) are printed as live against wanted first, and made only
# after a `y` at the prompt, or with --yes (pass it only after reading a run
# without it).
#
# Secrets: the role may read exactly the secrets in secrets.json (both
# database modes, since the cutover reads both), by name with Secrets
# Manager's random suffix, not everything under the prefix.
# Metadata: IMDSv2 only, hop limit 2, no IPv6 endpoint, no tags in metadata.
# The hop limit stays 2 because the Rust services that call AWS run on the
# compose bridge network; imds-guard.sh (setup-host.sh) blocks every other
# container from the metadata address. See docs/amalgament-self-host.md,
# "Instance role and metadata".
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SETTINGS="$HERE/settings.json"
TYPE=m7i.xlarge
DISK_GB=100
YES=0
while [ $# -gt 0 ]; do
  case "$1" in
    --settings) SETTINGS="$2"; shift 2 ;;
    --type) TYPE="$2"; shift 2 ;;
    --yes) YES=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
get() { python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1]))
for k in sys.argv[2].split("."): d=d[k]
print(d if not isinstance(d,(dict,list)) else json.dumps(d))' "$SETTINGS" "$1"; }
REGION="$(get region)"; ACCOUNT="$(get account_id)"; PREFIX="$(get secret_prefix)"
export AWS_REGION="$REGION"
[ "$(aws sts get-caller-identity --query Account --output text)" = "$ACCOUNT" ] || { echo "wrong AWS account" >&2; exit 1; }
NAME=amalgament-workspace
BUILD_BUCKET="example-build-$ACCOUNT"
say() { echo "$*" >&2; }
WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
# confirm QUESTION: yes with --yes, else a `y` typed at the terminal.
confirm() {
  [ "$YES" = 1 ] && return 0
  local answer=""
  read -r -p "$1 [y/N] " answer </dev/tty || true
  [ "$answer" = y ] || [ "$answer" = Y ]
}

# ── IAM role ────────────────────────────────────────────────────────────────
python3 -I - "$SETTINGS" "$ACCOUNT" "$REGION" "$PREFIX" "$BUILD_BUCKET" "$HERE/secrets.json" >"$WORK/policy.json" <<'PY'
import json, sys
st = json.load(open(sys.argv[1])); account, region, prefix, build, secrets_json = sys.argv[2:]
buckets = sorted(st["buckets"].values())
tables = sorted(st["tables"].values())
aliases = sorted(st["kms"].values())
# Exactly the secrets the host reads: the services fetch some by name at run
# time, and `generate.py render` reads the rest at setup (secrets.json lists
# both, checked against the code by generate.py). `-??????` is the random
# suffix Secrets Manager appends to every secret ARN.
names = sorted(s["name"] for s in json.load(open(secrets_json))["secrets"])
statements = [
    {"Sid": "Secrets", "Effect": "Allow", "Action": ["secretsmanager:GetSecretValue", "secretsmanager:DescribeSecret"],
     "Resource": [f"arn:aws:secretsmanager:{region}:{account}:secret:{prefix}{n}-??????" for n in names]},
    {"Sid": "Buckets", "Effect": "Allow", "Action": ["s3:ListBucket", "s3:GetBucketLocation"],
     "Resource": [f"arn:aws:s3:::{b}" for b in buckets]},
    {"Sid": "Objects", "Effect": "Allow",
     "Action": ["s3:GetObject", "s3:PutObject", "s3:DeleteObject", "s3:GetObjectTagging", "s3:PutObjectTagging",
                "s3:AbortMultipartUpload", "s3:ListMultipartUploadParts"],
     "Resource": [f"arn:aws:s3:::{b}/*" for b in buckets]},
    {"Sid": "ReleaseArtifacts", "Effect": "Allow", "Action": ["s3:GetObject"],
     "Resource": f"arn:aws:s3:::{build}/release/*"},
    {"Sid": "Tables", "Effect": "Allow",
     "Action": ["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:UpdateItem", "dynamodb:DeleteItem",
                "dynamodb:Query", "dynamodb:Scan", "dynamodb:BatchGetItem", "dynamodb:BatchWriteItem",
                "dynamodb:DescribeTable", "dynamodb:ConditionCheckItem"],
     "Resource": [f"arn:aws:dynamodb:{region}:{account}:table/{t}" for t in tables]
                 + [f"arn:aws:dynamodb:{region}:{account}:table/{t}/index/*" for t in tables]},
    # Queues keep upstream's names (crates/macro_queues); this account holds
    # only this deployment's queues.
    {"Sid": "Queues", "Effect": "Allow",
     "Action": ["sqs:SendMessage", "sqs:ReceiveMessage", "sqs:DeleteMessage", "sqs:ChangeMessageVisibility",
                "sqs:GetQueueUrl", "sqs:GetQueueAttributes"],
     "Resource": f"arn:aws:sqs:{region}:{account}:*"},
    {"Sid": "Keys", "Effect": "Allow", "Action": ["kms:Encrypt", "kms:Decrypt", "kms:GenerateDataKey", "kms:DescribeKey"],
     "Resource": f"arn:aws:kms:{region}:{account}:key/*",
     "Condition": {"ForAnyValue:StringEquals": {"kms:ResourceAliases": aliases}}},
    {"Sid": "Mail", "Effect": "Allow", "Action": ["ses:SendEmail", "ses:SendRawEmail"],
     "Resource": f"arn:aws:ses:{region}:{account}:identity/{st['sender_base_address']}"},
]
# Hourly Postgres dumps (postgres/backup.sh): put only, so the host can
# neither read nor delete earlier backups. Daily dumps carry an Object Lock
# retention date, which needs PutObjectRetention (it can only lengthen a
# governance lock without BypassGovernanceRetention, which the host lacks).
# The backup KMS key's own policy lets this role encrypt, never decrypt
# (provision-aws.sh). Backup alerts go to one SNS topic.
db = st.get("database") or {}
if db.get("backup_bucket"):
    statements.append({"Sid": "DatabaseBackups", "Effect": "Allow", "Action": ["s3:PutObject"],
                       "Resource": f"arn:aws:s3:::{db['backup_bucket']}/postgres/*"})
    statements.append({"Sid": "DatabaseBackupsLock", "Effect": "Allow", "Action": ["s3:PutObjectRetention"],
                       "Resource": f"arn:aws:s3:::{db['backup_bucket']}/postgres/daily/*"})
if db.get("alert_topic_arn"):
    statements.append({"Sid": "BackupAlerts", "Effect": "Allow", "Action": ["sns:Publish"],
                       "Resource": db["alert_topic_arn"]})
# The AI Gateway balance metric (monitor/gateway-credits.sh). PutMetricData
# has no resource ARN; the condition holds it to that one namespace.
if st.get("anthropic_via") == "vercel":
    statements.append({"Sid": "GatewayBalanceMetric", "Effect": "Allow", "Action": ["cloudwatch:PutMetricData"],
                       "Resource": "*",
                       "Condition": {"StringEquals": {"cloudwatch:namespace": "Amalgament/AIGateway"}}})
print(json.dumps({"Version": "2012-10-17", "Statement": statements}))
PY
if ! aws iam get-role --role-name "$NAME" >/dev/null 2>&1; then
  aws iam create-role --role-name "$NAME" --description "Amalgament workspace host" \
    --assume-role-policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"ec2.amazonaws.com"},"Action":"sts:AssumeRole"}]}' \
    --tags Key=app,Value=amalgament >/dev/null
  say "role $NAME created"
else say "role $NAME exists"; fi
# put-role-policy replaces the whole inline policy, so show what changes
# against the live one and ask before writing.
norm() { python3 -I -c 'import json,sys; print(json.dumps(json.load(sys.stdin), indent=2, sort_keys=True))'; }
aws iam get-role-policy --role-name "$NAME" --policy-name workspace --query PolicyDocument --output json 2>/dev/null \
  | norm >"$WORK/live.json" || echo '{}' >"$WORK/live.json"
norm <"$WORK/policy.json" >"$WORK/want.json"
if diff -q "$WORK/live.json" "$WORK/want.json" >/dev/null; then
  say "inline policy workspace is current"
else
  say "inline policy workspace: changes against the live policy (- live, + this script)"
  diff -u "$WORK/live.json" "$WORK/want.json" | tail -n +3 >&2 || true
  confirm "write this policy to role $NAME?" || { say "policy not written; stopping"; exit 1; }
  aws iam put-role-policy --role-name "$NAME" --policy-name workspace --policy-document "file://$WORK/policy.json"
  say "policy written"
fi
aws iam attach-role-policy --role-name "$NAME" --policy-arn arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore
if ! aws iam get-instance-profile --instance-profile-name "$NAME" >/dev/null 2>&1; then
  aws iam create-instance-profile --instance-profile-name "$NAME" >/dev/null
  aws iam add-role-to-instance-profile --instance-profile-name "$NAME" --role-name "$NAME"
  say "instance profile $NAME created; waiting for IAM to propagate"
  sleep 15
else say "instance profile $NAME exists"; fi

# ── Network ─────────────────────────────────────────────────────────────────
VPC="$(aws ec2 describe-vpcs --filters Name=is-default,Values=true --query 'Vpcs[0].VpcId' --output text)"
SUBNET="$(aws ec2 describe-subnets --filters Name=vpc-id,Values="$VPC" Name=default-for-az,Values=true \
  --query 'sort_by(Subnets,&AvailabilityZone)[0].SubnetId' --output text)"
SG="$(aws ec2 describe-security-groups --filters Name=group-name,Values="$NAME" Name=vpc-id,Values="$VPC" \
  --query 'SecurityGroups[0].GroupId' --output text)"
if [ "$SG" = None ] || [ -z "$SG" ]; then
  SG="$(aws ec2 create-security-group --group-name "$NAME" --vpc-id "$VPC" \
    --description "Amalgament workspace host: web only" --query GroupId --output text)"
  aws ec2 authorize-security-group-ingress --group-id "$SG" --ip-permissions \
    'IpProtocol=tcp,FromPort=80,ToPort=80,IpRanges=[{CidrIp=0.0.0.0/0}],Ipv6Ranges=[{CidrIpv6=::/0}]' \
    'IpProtocol=tcp,FromPort=443,ToPort=443,IpRanges=[{CidrIp=0.0.0.0/0}],Ipv6Ranges=[{CidrIpv6=::/0}]' \
    'IpProtocol=udp,FromPort=443,ToPort=443,IpRanges=[{CidrIp=0.0.0.0/0}],Ipv6Ranges=[{CidrIpv6=::/0}]' >/dev/null
  say "security group $SG created (80, 443 only)"
else say "security group $SG exists"; fi

# ── Instance ────────────────────────────────────────────────────────────────
EXISTING="$(aws ec2 describe-instances --filters Name=tag:Name,Values="$NAME" \
  Name=instance-state-name,Values=pending,running,stopping,stopped \
  --query 'Reservations[].Instances[].InstanceId' --output text)"
# Wanted metadata options, in describe-instances' MetadataOptions form.
WANT_MD='{"HttpEndpoint":"enabled","HttpProtocolIpv6":"disabled","HttpPutResponseHopLimit":2,"HttpTokens":"required","InstanceMetadataTags":"disabled"}'
if [ -n "$EXISTING" ]; then
  [ "$(wc -w <<<"$EXISTING" | tr -d ' ')" = 1 ] || { say "more than one instance named $NAME: $EXISTING"; exit 1; }
  say "instance $EXISTING exists; not creating another"
  aws ec2 describe-instances --instance-ids "$EXISTING" --query 'Reservations[0].Instances[0].MetadataOptions' --output json \
    | python3 -I -c 'import json,sys; d=json.load(sys.stdin); w=json.loads(sys.argv[1])
print(json.dumps({k: d.get(k) for k in w}, indent=2, sort_keys=True))' "$WANT_MD" >"$WORK/md-live.json"
  python3 -I -c 'import json,sys; print(json.dumps(json.loads(sys.argv[1]), indent=2, sort_keys=True))' "$WANT_MD" >"$WORK/md-want.json"
  if diff -q "$WORK/md-live.json" "$WORK/md-want.json" >/dev/null; then
    say "instance metadata options are current"
  else
    say "instance metadata options: changes (- live, + this script)"
    diff -u "$WORK/md-live.json" "$WORK/md-want.json" | tail -n +3 >&2 || true
    confirm "apply these metadata options to $EXISTING (no restart)?" || { say "metadata options not changed; stopping"; exit 1; }
    aws ec2 modify-instance-metadata-options --instance-id "$EXISTING" --http-tokens required \
      --http-put-response-hop-limit 2 --http-endpoint enabled --http-protocol-ipv6 disabled \
      --instance-metadata-tags disabled >/dev/null
    say "metadata options applied"
  fi
  echo "$EXISTING"; exit 0
fi
AMI="$(aws ssm get-parameter --name /aws/service/ami-amazon-linux-latest/al2023-ami-kernel-default-x86_64 \
  --query Parameter.Value --output text)"
cat >"$WORK/user-data.sh" <<'EOF'
#!/bin/bash
# First boot: Docker, the compose plugin (pinned, checksum-verified) and git.
set -euxo pipefail
dnf install -y docker git python3.11
systemctl enable --now docker
V=v2.29.7
D=/usr/local/lib/docker/cli-plugins
mkdir -p "$D"
cd /tmp
curl -fsSLo docker-compose "https://github.com/docker/compose/releases/download/$V/docker-compose-linux-x86_64"
curl -fsSLo docker-compose.sha256 "https://github.com/docker/compose/releases/download/$V/docker-compose-linux-x86_64.sha256"
echo "$(cut -d' ' -f1 docker-compose.sha256)  docker-compose" | sha256sum -c -
install -m 0755 docker-compose "$D/docker-compose"
install -d -m 0700 /opt/amalgament
touch /var/lib/amalgament-bootstrap-done
EOF
ID="$(aws ec2 run-instances --image-id "$AMI" --instance-type "$TYPE" --subnet-id "$SUBNET" \
  --security-group-ids "$SG" --iam-instance-profile Name="$NAME" \
  --metadata-options HttpTokens=required,HttpPutResponseHopLimit=2,HttpEndpoint=enabled,HttpProtocolIpv6=disabled,InstanceMetadataTags=disabled \
  --block-device-mappings "[{\"DeviceName\":\"/dev/xvda\",\"Ebs\":{\"VolumeSize\":$DISK_GB,\"VolumeType\":\"gp3\",\"Encrypted\":true,\"DeleteOnTermination\":false}}]" \
  --user-data "file://$WORK/user-data.sh" \
  --tag-specifications "ResourceType=instance,Tags=[{Key=Name,Value=$NAME},{Key=app,Value=amalgament}]" \
    "ResourceType=volume,Tags=[{Key=Name,Value=$NAME},{Key=app,Value=amalgament}]" \
  --query 'Instances[0].InstanceId' --output text)"
say "instance $ID ($TYPE, $AMI) created"
aws ec2 wait instance-running --instance-ids "$ID"
echo "$ID"
