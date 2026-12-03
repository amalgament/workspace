#!/usr/bin/env python3
"""Writes the production FusionAuth kickstart.json for the Amalgament host.

FusionAuth applies a kickstart once, against an empty database. This file is
the production counterpart of the local builder in
tooling/xtask/crates/xtask_local/src/local/kickstart.rs, with these
differences:

- No secret is written into the file. The API key, OAuth client secret, HS256
  signing secret, webhook header and Google client secret are read by
  FusionAuth at start as #{ENV.KICKSTART_*}, which generate.py puts in
  fusionauth.env as Secrets Manager references.
- No admin user with a known password, no Mailpit SMTP, and no passwordless
  email template. The identity bridge signs users in with FusionAuth's
  server-side passwordless pair, which sends nothing
  (docs/amalgament-identity-bridge.md).
- The Google identity providers are always created, because
  agent_harness_service and mcp_auth_proxy look up `google_gmail` by name at
  boot and exit without it. They are created disabled until settings carry a
  real Google OAuth client id, and with debug off.
- Redirect URLs are on the app origin from settings.
- A provider named `microsoft` is always created, disabled and without a
  secret. It is a name only: see microsoft_identity_provider.

The populate-JWT lambda is the unlicensed variant (populate_jwt_local.js).
The production variant calls authentication-service over HTTP, which needs a
FusionAuth license (Lambda HTTP Connect). Without it no token carries
root_macro_id or macro_organization_id, and FusionAuth never calls the
populate-JWT webhook, so the bridge's revocation check runs only on
/jwt/refresh. Set settings.fusionauth.licensed_lambda to true only with a
license.

    python3 infra/amalgament/env/kickstart.py --settings settings.json --out /opt/amalgament/kickstart/kickstart.json
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

REPO = pathlib.Path(__file__).resolve().parents[3]
TEMPLATES = REPO / "infra/stacks/fusionauth-instance/templates"

# Fixed, non-secret ids, shared with the local builder
# (tooling/xtask/crates/xtask_local/src/local/identity.rs) so the services'
# defaults agree. The application and IdP ids come from settings.
TENANT_ID = "11111111-1111-4111-8111-111111111111"
JWT_SIGNING_KEY_ID = "d7d09513-a3f5-401c-9685-34ab6c552453"
POPULATE_JWT_LAMBDA_ID = "a7f3e8d2-4b91-4c5a-9e6f-1a2b3c4d5e6f"
GOOGLE_IDP_ID = "44444444-4444-4444-8444-444444444444"
RECONCILE_LAMBDA_ID = "66666666-6666-4666-8666-666666666666"
FUSIONAUTH_ADMIN_APP_ID = "3c219e58-ed0e-4b18-ad48-f4f92793ae32"
MICROSOFT_IDP_ID = "77777777-7777-4777-8777-777777777777"
# Not an Entra application: FusionAuth never talks to Microsoft for us.
MICROSOFT_IDP_PLACEHOLDER_CLIENT_ID = "00000000-0000-4000-8000-000000000000"
AUTH_SERVICE = "http://authentication-service:8080"

# The google_gmail provider is the one MCP sign-in uses (mcp_auth_proxy looks
# it up by name). It asks for basic scopes only: Gmail, contacts and calendar
# reach Google through Composio here, and Google blocks unverified apps that
# ask for those restricted scopes at sign-in (2026-11-11).
GMAIL_SCOPE = "openid profile email"


def env_ref(name: str) -> str:
    return "#{ENV.%s}" % name


def lambda_body(name: str) -> str:
    body = (TEMPLATES / name).read_text()
    # Kickstart flattens a lambda body to one line, so a `//` comment would
    # swallow the code after it. The templates use block comments only.
    for line in body.splitlines():
        stripped = line.strip()
        if stripped.startswith("//"):
            raise SystemExit(f"{name}: line comment would break the flattened lambda: {stripped[:60]}")
    return body


def google_configured(client_id: str) -> bool:
    client_id = client_id.strip()
    return client_id.endswith(".apps.googleusercontent.com") and not client_id.startswith("placeholder")


def microsoft_identity_provider(app_id: str) -> dict:
    """The FusionAuth identity provider named `microsoft`.

    Outlook linking needs it to exist and nothing else. The authentication
    service looks the provider up by name and binds its id into the signed
    consent state and the pending attempt (outbound/microsoft.rs,
    domain/microsoft.rs start_link and complete_link). The consent page, the
    code exchange, the id token check and the token refresh all go straight
    to Microsoft with MICROSOFT_CLIENT_ID and MICROSOFT_CLIENT_SECRET from
    the service's own environment, and the grant is stored by the service,
    not as a FusionAuth link.

    So the provider holds no client secret and a placeholder client id, is
    disabled, and is off for the application with no registration: nobody
    can sign in to FusionAuth through it. The existing production FusionAuth
    gets the same object from the operator's own setup script.
    """
    return {
        "type": "OpenIDConnect",
        "name": "microsoft",
        "enabled": False,
        "debug": False,
        "buttonText": "Microsoft",
        "linkingStrategy": "LinkByEmailForExistingUser",
        "oauth2": {
            "authorization_endpoint": "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            "token_endpoint": "https://login.microsoftonline.com/common/oauth2/v2.0/token",
            "userinfo_endpoint": "https://graph.microsoft.com/oidc/userinfo",
            "client_id": MICROSOFT_IDP_PLACEHOLDER_CLIENT_ID,
            "clientAuthenticationMethod": "none",
            "scope": "openid",
            "uniqueIdClaim": "sub",
            "emailClaim": "email",
            "emailVerifiedClaim": "email_verified",
            "usernameClaim": "preferred_username",
        },
        "applicationConfiguration": {app_id: {"enabled": False, "createRegistration": False}},
    }


def build(st: dict) -> dict:
    fa = st["fusionauth"]
    app = st["app_origin"].rstrip("/")
    app_id = fa["application_id"]
    tenant_id = fa.get("tenant_id", TENANT_ID)
    licensed = bool(fa.get("licensed_lambda", False))
    google_client_id = st["third_party"]["google_client_id"]
    google_on = google_configured(google_client_id)

    redirect_urls = [
        app + "/app",
        app + "/auth/oauth/redirect",
        AUTH_SERVICE + "/oauth/redirect",
        app + "/cognition/mcp/servers/auth/callback",
        app + "/mcp/oauth/callback",
    ]

    requests: list[dict] = [
        {
            "method": "POST",
            "url": f"/api/key/import/{JWT_SIGNING_KEY_ID}",
            "body": {"key": {
                "id": JWT_SIGNING_KEY_ID,
                "algorithm": "HS256",
                "name": "Amalgament JWT Signing Key",
                "secret": env_ref("KICKSTART_JWT_SECRET"),
                "type": "HMAC",
            }},
        },
        {
            "method": "POST",
            "url": f"/api/lambda/{POPULATE_JWT_LAMBDA_ID}",
            "body": {"lambda": {
                "id": POPULATE_JWT_LAMBDA_ID,
                "name": "Populate JWT",
                "type": "JWTPopulate",
                "enabled": True,
                "body": lambda_body("populate_jwt.js" if licensed else "populate_jwt_local.js"),
            }},
        },
        {
            # PATCH the built-in default tenant, pinned to tenant_id by
            # variables.defaultTenantId, so the host stays single-tenant (the
            # identity-provider search returns nothing under a tenant header).
            "method": "PATCH",
            "url": f"/api/tenant/{tenant_id}",
            "body": {"tenant": {
                "name": "Amalgament",
                "issuer": fa["issuer"],
                "eventConfiguration": {"events": {
                    "user.create": {"enabled": True, "transactionType": "AbsoluteMajority"},
                    "user.create.complete": {"enabled": True, "transactionType": "None"},
                    "user.delete.complete": {"enabled": True, "transactionType": "None"},
                    "user.email.verified": {"enabled": True, "transactionType": "AbsoluteMajority"},
                }},
                "jwtConfiguration": {
                    "accessTokenKeyId": JWT_SIGNING_KEY_ID,
                    "idTokenKeyId": JWT_SIGNING_KEY_ID,
                    "refreshTokenTimeToLiveInMinutes": 43200,
                    "timeToLiveInSeconds": 3600,
                },
                "externalIdentifierConfiguration": {
                    "passwordlessLoginGenerator": {"length": 6, "type": "randomDigits"},
                },
            }},
        },
        {
            "method": "POST",
            "url": f"/api/application/{app_id}",
            "tenantId": tenant_id,
            "body": {"application": {
                "name": "Amalgament Workspace",
                "tenantId": tenant_id,
                "loginConfiguration": {
                    "allowTokenRefresh": True,
                    "requireAuthentication": True,
                    "generateRefreshTokens": True,
                },
                "oauthConfiguration": {
                    "clientId": app_id,
                    "clientSecret": env_ref("KICKSTART_CLIENT_SECRET"),
                    "enabledGrants": ["authorization_code", "refresh_token"],
                    "authorizedRedirectURLs": redirect_urls,
                    "authorizedURLValidationPolicy": "ExactMatch",
                    "logoutBehavior": "AllApplications",
                    "generateRefreshTokens": True,
                    "requireClientAuthentication": False,
                },
                "jwtConfiguration": {
                    "enabled": True,
                    "accessTokenKeyId": JWT_SIGNING_KEY_ID,
                    "idTokenKeyId": JWT_SIGNING_KEY_ID,
                    "timeToLiveInSeconds": 3600,
                    "refreshTokenTimeToLiveInMinutes": 43200,
                    "refreshTokenExpirationPolicy": "SlidingWindow",
                },
                "lambdaConfiguration": {"accessTokenPopulateId": POPULATE_JWT_LAMBDA_ID},
                "passwordlessConfiguration": {"enabled": True},
            }},
        },
    ]

    # Webhooks last among the core requests: the tenant marks user.create
    # AbsoluteMajority, so a user created after this point needs
    # authentication-service to answer 2xx.
    for description, path, events in (
        ("Create User Webhook", "/webhooks/user",
         {"user.create": True, "user.create.complete": True, "user.email.verified": True}),
        ("Delete User Webhook", "/webhooks/user/delete", {"user.delete.complete": True}),
    ):
        requests.append({
            "method": "POST",
            "url": "/api/webhook",
            "body": {"webhook": {
                "description": description,
                "connectTimeout": 1000,
                "readTimeout": 2000,
                "url": AUTH_SERVICE + path,
                "global": True,
                "eventsEnabled": events,
                "headers": {"x-internal-auth-key": env_ref("KICKSTART_INTERNAL_AUTH_KEY")},
            }},
        })

    oauth2 = lambda scope: {  # noqa: E731
        "authorization_endpoint": "https://accounts.google.com/o/oauth2/v2/auth?prompt=consent&access_type=offline",
        "token_endpoint": "https://oauth2.googleapis.com/token",
        "userinfo_endpoint": "https://openidconnect.googleapis.com/v1/userinfo",
        "client_id": google_client_id,
        "client_secret": env_ref("KICKSTART_GOOGLE_CLIENT_SECRET"),
        "clientAuthenticationMethod": "client_secret_basic",
        "scope": scope,
        "uniqueIdClaim": "sub",
        "emailClaim": "email",
        "emailVerifiedClaim": "email_verified",
        "usernameClaim": "preferred_username",
    }
    # Never register an account through Google: accounts come only from the
    # platform's identity bridge, which registers its own (and the user.create
    # webhook refuses any account the bridge did not announce).
    app_config = {app_id: {"enabled": google_on, "createRegistration": False}}
    requests += [
        {
            "method": "POST",
            "url": f"/api/lambda/{RECONCILE_LAMBDA_ID}",
            "body": {"lambda": {
                "id": RECONCILE_LAMBDA_ID,
                "name": "Reconcile Secondary IdP Link",
                "type": "OpenIDReconcile",
                "enabled": True,
                "body": lambda_body("reconcile_secondary_idp_link.js"),
            }},
        },
        {
            "method": "POST",
            "url": f"/api/identity-provider/{GOOGLE_IDP_ID}",
            "body": {"identityProvider": {
                "type": "OpenIDConnect",
                "name": "google",
                "enabled": google_on,
                "debug": False,
                "buttonText": "Google",
                "linkingStrategy": "LinkByEmail",
                "oauth2": oauth2("openid profile email"),
                "applicationConfiguration": app_config,
            }},
        },
        {
            "method": "POST",
            "url": f"/api/identity-provider/{fa['google_gmail_idp_id']}",
            "body": {"identityProvider": {
                "type": "OpenIDConnect",
                "name": "google_gmail",
                "enabled": google_on,
                "debug": False,
                "buttonText": "GoogleGmail",
                "linkingStrategy": "LinkByEmail",
                "lambdaConfiguration": {"reconcileId": RECONCILE_LAMBDA_ID},
                "oauth2": oauth2(GMAIL_SCOPE),
                "applicationConfiguration": app_config,
            }},
        },
        {
            "method": "POST",
            "url": f"/api/identity-provider/{MICROSOFT_IDP_ID}",
            "body": {"identityProvider": microsoft_identity_provider(app_id)},
        },
    ]

    return {
        "//": "GENERATED by infra/amalgament/env/kickstart.py. Secrets are #{ENV.*} references. Do not edit.",
        "apiKeys": [{"key": env_ref("KICKSTART_API_KEY"), "description": "Amalgament services API key"}],
        "variables": {"defaultTenantId": tenant_id},
        "requests": requests,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--settings", type=pathlib.Path, required=True)
    ap.add_argument("--out", type=pathlib.Path, required=True)
    args = ap.parse_args()
    st = json.loads(args.settings.read_text())
    doc = build(st)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(doc, indent=2) + "\n")
    google_on = google_configured(st["third_party"]["google_client_id"])
    print(f"wrote {args.out}: {len(doc['requests'])} requests; Google identity providers "
          + ("enabled" if google_on else "created DISABLED (no real Google OAuth client id in settings)"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
