# Uptime probe

`probe.py` is the AWS Lambda `amalgament-uptime-probe` (Python 3.12, arm64,
us-east-2). It runs off the host, so it still reports when the host is down.

- Every minute (EventBridge rule `amalgament-uptime-probe-every-minute`) it
  GETs each site once, 10-second timeout, redirects not followed:
  - `console`: `https://console.amalgament.com/auth/health`, expects 200
  - `login`: `https://login.amalgament.com/oauth2/authorize`, expects 200
- It writes CloudWatch metric `Amalgament/Uptime` `Up` (1 or 0), dimension
  `Site`, in one `PutMetricData` call.
- Alarms `amalgament-uptime-console` and `amalgament-uptime-login`: `Up`
  Minimum under 1 for 3 of 3 one-minute periods, missing data breaching (a
  stopped probe alerts too). Alarm and OK actions go to the
  `amalgament-prod-alerts` topic. The description is fixed text naming the
  site.
- Role `amalgament-uptime-probe`: write to its own log group, and
  `cloudwatch:PutMetricData` only for namespace `Amalgament/Uptime`.
- Everything is tagged `Purpose=uptime-probe`, `Owner=ops`.

Route53 health checks are not used: their alarms live only in us-east-1,
which an organization policy denies.

Cost: two custom metrics at $0.30 each, $0.60 a month at most; CloudWatch's
always-free 10 metrics and 10 alarms cover them while the organization stays
under those counts (2 custom metrics and 5 alarms on 2026-11-19). Lambda
(about 43,200 runs of about 340 ms at 128 MB, about 1,850 GB-seconds), the
EventBridge rule, 43,200 `PutMetricData` calls and about 20 MB of logs (14-day
retention) fit the free tiers.

Update the code:

```bash
cd infra/amalgament/uptime && zip -q /tmp/probe.zip probe.py
aws --profile amalgament --region us-east-2 lambda update-function-code \
  --function-name amalgament-uptime-probe --zip-file fileb:///tmp/probe.zip
```

The full create and delete commands are kept with the operations notes.
