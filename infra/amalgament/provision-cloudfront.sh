#!/usr/bin/env bash
# Creates the CloudFront pieces for signed document and email-attachment
# reads, as upstream's email-service and link-sharing stacks do: one public
# key and key group, an S3 origin access control, a response-headers policy
# (Cross-Origin-Resource-Policy: cross-origin), and one distribution per
# bucket that only signed URLs can read. Each bucket gets a policy letting
# only its distribution read it. Idempotent: existing pieces are found by
# name or comment and reused.
#
#   AWS_PROFILE=amalgament ./infra/amalgament/provision-cloudfront.sh PUBLIC_KEY_PEM
#
# PUBLIC_KEY_PEM is the public half of the cloudfront-signer-private-key
# secret. Prints the settings.cloudfront values.
set -euo pipefail

PEM="${1:?usage: provision-cloudfront.sh PUBLIC_KEY_PEM}"
grep -q "BEGIN PUBLIC KEY" "$PEM" || { echo "$PEM is not a public key" >&2; exit 1; }
if grep -q PRIVATE "$PEM"; then echo "$PEM contains a private key" >&2; exit 1; fi
REGION="${AWS_REGION:-us-east-2}"
ACCOUNT="$(aws sts get-caller-identity --query Account --output text)"
cf() { aws cloudfront "$@"; }
say() { echo "$*" >&2; }
WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT

# ── Public key and key group ────────────────────────────────────────────────
KEY_ID="$(cf list-public-keys --query "PublicKeyList.Items[?Name=='amalgament-signer'].Id | [0]" --output text)"
if [ "$KEY_ID" = None ] || [ -z "$KEY_ID" ]; then
  python3 -I -c 'import json,sys,time; print(json.dumps({"CallerReference":"amalgament-signer-%d"%time.time(),"Name":"amalgament-signer","EncodedKey":open(sys.argv[1]).read(),"Comment":"Amalgament workspace signed reads"}))' "$PEM" >"$WORK/key.json"
  KEY_ID="$(cf create-public-key --public-key-config "file://$WORK/key.json" --query PublicKey.Id --output text)"
  say "public key $KEY_ID created"
else say "public key $KEY_ID exists"; fi

GROUP_ID="$(cf list-key-groups --query "KeyGroupList.Items[?KeyGroup.KeyGroupConfig.Name=='amalgament-signer'].KeyGroup.Id | [0]" --output text)"
if [ "$GROUP_ID" = None ] || [ -z "$GROUP_ID" ]; then
  GROUP_ID="$(cf create-key-group --key-group-config "{\"Name\":\"amalgament-signer\",\"Items\":[\"$KEY_ID\"]}" --query KeyGroup.Id --output text)"
  say "key group $GROUP_ID created"
else say "key group $GROUP_ID exists"; fi

# ── Origin access control and response headers ─────────────────────────────
OAC_ID="$(cf list-origin-access-controls --query "OriginAccessControlList.Items[?Name=='amalgament-s3'].Id | [0]" --output text)"
if [ "$OAC_ID" = None ] || [ -z "$OAC_ID" ]; then
  OAC_ID="$(cf create-origin-access-control --origin-access-control-config \
    'Name=amalgament-s3,SigningProtocol=sigv4,SigningBehavior=always,OriginAccessControlOriginType=s3' \
    --query OriginAccessControl.Id --output text)"
  say "origin access control $OAC_ID created"
else say "origin access control $OAC_ID exists"; fi

RHP_ID="$(cf list-response-headers-policies --type custom --query "ResponseHeadersPolicyList.Items[?ResponseHeadersPolicy.ResponseHeadersPolicyConfig.Name=='amalgament-corp'].ResponseHeadersPolicy.Id | [0]" --output text)"
if [ "$RHP_ID" = None ] || [ -z "$RHP_ID" ]; then
  RHP_ID="$(cf create-response-headers-policy --response-headers-policy-config \
    '{"Name":"amalgament-corp","CustomHeadersConfig":{"Quantity":1,"Items":[{"Header":"Cross-Origin-Resource-Policy","Value":"cross-origin","Override":true}]}}' \
    --query ResponseHeadersPolicy.Id --output text)"
  say "response headers policy $RHP_ID created"
else say "response headers policy $RHP_ID exists"; fi

# ── One distribution per bucket ─────────────────────────────────────────────
# distribution BASE -> prints its domain name
distribution() {
  local base="$1" bucket="example-$1" comment="$1 signed reads"
  local id
  id="$(cf list-distributions --query "DistributionList.Items[?Comment=='$comment'].Id | [0]" --output text)"
  if [ "$id" = None ] || [ -z "$id" ]; then
    python3 -I - "$bucket" "$REGION" "$comment" "$OAC_ID" "$GROUP_ID" "$RHP_ID" >"$WORK/$base.json" <<'PY'
import json, sys, time
bucket, region, comment, oac, group, rhp = sys.argv[1:]
origin = bucket
print(json.dumps({
    "CallerReference": f"{bucket}-{int(time.time())}",
    "Comment": comment,
    "Enabled": True,
    "HttpVersion": "http2and3",
    "PriceClass": "PriceClass_100",
    "ViewerCertificate": {"CloudFrontDefaultCertificate": True},
    "Restrictions": {"GeoRestriction": {"RestrictionType": "none", "Quantity": 0}},
    "Origins": {"Quantity": 1, "Items": [{
        "Id": origin,
        "DomainName": f"{bucket}.s3.{region}.amazonaws.com",
        "OriginAccessControlId": oac,
        "S3OriginConfig": {"OriginAccessIdentity": ""},
    }]},
    "DefaultCacheBehavior": {
        "TargetOriginId": origin,
        "ViewerProtocolPolicy": "https-only",
        "AllowedMethods": {"Quantity": 3, "Items": ["GET", "HEAD", "OPTIONS"],
                           "CachedMethods": {"Quantity": 3, "Items": ["GET", "HEAD", "OPTIONS"]}},
        "Compress": True,
        "TrustedKeyGroups": {"Enabled": True, "Quantity": 1, "Items": [group]},
        "ResponseHeadersPolicyId": rhp,
        "ForwardedValues": {"QueryString": False, "Cookies": {"Forward": "none"}},
        "MinTTL": 0,
    },
}))
PY
    id="$(cf create-distribution --distribution-config "file://$WORK/$base.json" --query Distribution.Id --output text)"
    say "distribution $id for $bucket created"
  else say "distribution $id for $bucket exists"; fi

  # Only this distribution may read the bucket.
  local existing
  existing="$(aws s3api get-bucket-policy --bucket "$bucket" --query Policy --output text 2>/dev/null || true)"
  if [ -n "$existing" ] && ! echo "$existing" | grep -q "AllowCloudFrontSignedReads"; then
    echo "$bucket already has a different bucket policy; merge by hand" >&2; exit 1
  fi
  cat >"$WORK/$base-policy.json" <<JSON
{"Version":"2012-10-17","Statement":[{"Sid":"AllowCloudFrontSignedReads","Effect":"Allow",
"Principal":{"Service":"cloudfront.amazonaws.com"},"Action":"s3:GetObject",
"Resource":"arn:aws:s3:::$bucket/*",
"Condition":{"StringEquals":{"AWS:SourceArn":"arn:aws:cloudfront::$ACCOUNT:distribution/$id"}}}]}
JSON
  aws s3api put-bucket-policy --bucket "$bucket" --policy "file://$WORK/$base-policy.json"
  cf get-distribution --id "$id" --query Distribution.DomainName --output text
}

DOCS="$(distribution doc-storage)"
MAIL="$(distribution email-attachments)"
cat <<JSON
{"documents_url": "https://$DOCS", "email_attachments_url": "https://$MAIL", "public_key_id": "$KEY_ID"}
JSON
