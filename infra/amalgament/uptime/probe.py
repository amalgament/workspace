"""Amalgament uptime probe (AWS Lambda, Python 3.12, us-east-2).

Runs every minute from an EventBridge rule. GETs each site once with a
10-second timeout and records CloudWatch metric Amalgament/Uptime Up
(1 = answered with the expected status, 0 = anything else), one series per
Site dimension. CloudWatch alarms on that metric notify the prod alert topic.

Redirects are not followed: a site that starts redirecting has changed and
should be looked at. Only the status code is read; the body is discarded.
"""

import time
import urllib.error
import urllib.request

import boto3

NAMESPACE = "Amalgament/Uptime"
TIMEOUT_SECONDS = 10
SITES = (
    ("console", "https://console.amalgament.com/auth/health", 200),
    ("login", "https://login.amalgament.com/oauth2/authorize", 200),
)


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


_OPENER = urllib.request.build_opener(_NoRedirect)
_cloudwatch = None


def _status(url):
    request = urllib.request.Request(
        url, method="GET", headers={"User-Agent": "amalgament-uptime-probe"}
    )
    try:
        with _OPENER.open(request, timeout=TIMEOUT_SECONDS) as response:
            return response.status
    except urllib.error.HTTPError as error:
        return error.code
    except Exception:  # timeout, DNS, TLS, connection reset
        return None


def check(sites=SITES, status=_status):
    """Return [(site, up, status, millis)] for each site."""
    results = []
    for site, url, expected in sites:
        started = time.monotonic()
        code = status(url)
        millis = int((time.monotonic() - started) * 1000)
        results.append((site, code == expected, code, millis))
    return results


def handler(event=None, context=None):
    global _cloudwatch
    results = check()
    if _cloudwatch is None:
        _cloudwatch = boto3.client("cloudwatch")
    _cloudwatch.put_metric_data(
        Namespace=NAMESPACE,
        MetricData=[
            {
                "MetricName": "Up",
                "Dimensions": [{"Name": "Site", "Value": site}],
                "Value": 1.0 if up else 0.0,
                "Unit": "Count",
            }
            for site, up, _code, _millis in results
        ],
    )
    for site, up, code, millis in results:
        print(f"site={site} up={int(up)} status={code} ms={millis}")
    return {site: int(up) for site, up, _code, _millis in results}
