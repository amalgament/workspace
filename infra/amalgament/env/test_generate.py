import contextlib
import io
import json
import pathlib
import re
import sys
import tempfile
import unittest
import unittest.mock

# Runnable from the repository root as well as from this directory.
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import generate  # noqa: E402


# A made-up account id of the right shape, never a real account.
ACCOUNT_ID = "0123456789abcdef" * 2


class WorkersSwitchTest(unittest.TestCase):
    def test_workers_follow_the_setting_and_default_off(self):
        host = generate.service_overrides({})["agent_harness_service"]
        self.assertEqual(host["WORKERS_ENABLED"], "false")
        host = generate.service_overrides({"workers_enabled": True})["agent_harness_service"]
        self.assertEqual(host["WORKERS_ENABLED"], "true")
        self.assertEqual(set(k for k, v in generate.service_overrides(
            {"workers_enabled": True}).items() if "WORKERS_ENABLED" in v), {"agent_harness_service"})

    def test_workers_setting_must_be_a_boolean(self):
        with self.assertRaises(ValueError):
            generate.service_overrides({"workers_enabled": "true"})


class AppTestRunsSwitchTest(unittest.TestCase):
    def test_app_test_runs_are_on_by_default_in_the_harness_only(self):
        overrides = generate.service_overrides({})
        self.assertEqual(overrides["agent_harness_service"]["APP_TEST_RUNS_ENABLED"], "true")
        self.assertEqual(
            {name for name, env in overrides.items() if "APP_TEST_RUNS_ENABLED" in env},
            {"agent_harness_service"},
        )

    def test_the_setting_turns_them_off(self):
        overrides = generate.service_overrides({"app_test_runs": False})
        self.assertEqual(overrides["agent_harness_service"]["APP_TEST_RUNS_ENABLED"], "false")

    def test_the_setting_must_be_a_boolean(self):
        with self.assertRaises(ValueError):
            generate.service_overrides({"app_test_runs": "true"})

    def test_the_runner_is_reached_in_network(self):
        harness = example_envs()["agent_harness_service.env"]
        self.assertEqual(harness["OVERRIDE_APP_TEST_RUNNER_URL"], "unix:/run/app-tests/runner.sock")


class EventRoutinesSwitchTest(unittest.TestCase):
    def test_event_routines_are_on_by_default_in_the_harness_only(self):
        overrides = generate.service_overrides({})
        self.assertEqual(overrides["agent_harness_service"]["EVENT_ROUTINES_ENABLED"], "true")
        self.assertEqual(
            {name for name, env in overrides.items() if "EVENT_ROUTINES_ENABLED" in env},
            {"agent_harness_service"},
        )

    def test_the_setting_turns_them_off(self):
        overrides = generate.service_overrides({"event_routines_enabled": False})
        self.assertEqual(overrides["agent_harness_service"]["EVENT_ROUTINES_ENABLED"], "false")

    def test_the_setting_must_be_a_boolean(self):
        with self.assertRaises(ValueError):
            generate.service_overrides({"event_routines_enabled": "false"})

    def test_the_harness_still_gets_no_posthog_key(self):
        env = generate.service_overrides({})["agent_harness_service"]
        self.assertNotIn("POSTHOG_API_KEY", env)


class SandboxModelProxySwitchTest(unittest.TestCase):
    def test_sandbox_model_proxy_is_off_unless_the_key_is_true(self):
        for settings in ({}, {"workers_enabled": True, "code_projects_enabled": False},
                         {"anthropic_via": "vercel"},
                         {"anthropic_via": "vercel", "sandbox_model_proxy_enabled": False}):
            overrides = generate.service_overrides(settings)
            self.assertEqual(overrides["agent_harness_service"]["SANDBOX_MODEL_PROXY_ENABLED"], "false")
            self.assertEqual(
                {name for name, env in overrides.items() if "SANDBOX_MODEL_PROXY_ENABLED" in env},
                {"agent_harness_service"},
            )

    def test_the_key_turns_it_on_in_the_harness_only(self):
        overrides = generate.service_overrides({"anthropic_via": "vercel", "sandbox_model_proxy_enabled": True})
        self.assertEqual(overrides["agent_harness_service"]["SANDBOX_MODEL_PROXY_ENABLED"], "true")
        self.assertEqual(
            {name for name, env in overrides.items() if "SANDBOX_MODEL_PROXY_ENABLED" in env},
            {"agent_harness_service"},
        )

    def test_the_key_needs_the_vercel_route(self):
        for settings in ({"sandbox_model_proxy_enabled": True},
                         {"anthropic_via": "", "sandbox_model_proxy_enabled": True}):
            with self.assertRaises((ValueError, SystemExit)):
                generate.service_overrides(settings)

    def test_the_key_must_be_a_boolean(self):
        for value in ("true", 1, "yes", None):
            with self.assertRaises(ValueError):
                generate.service_overrides({"anthropic_via": "vercel", "sandbox_model_proxy_enabled": value})


class CodeProjectsEnvironmentTest(unittest.TestCase):
    def test_artifacts_secret_is_absent_when_disabled(self):
        host = generate.service_overrides({"code_projects_enabled": False})[
            "agent_harness_service"
        ]
        self.assertEqual(host["CODE_PROJECTS_ENABLED"], "false")
        self.assertNotIn("CF_ARTIFACTS_TOKEN", host)
        self.assertNotIn("CODE_PROJECTS_ACCOUNT_ID", host)
        # Off, a leftover account id in settings is still not rendered.
        host = generate.service_overrides(
            {"code_projects_enabled": False, "code_projects_account_id": ACCOUNT_ID}
        )["agent_harness_service"]
        self.assertNotIn("CODE_PROJECTS_ACCOUNT_ID", host)

    def test_artifacts_secret_is_host_only_when_enabled(self):
        overrides = generate.service_overrides(
            {
                "code_projects_enabled": True,
                "code_projects_namespace": "amg-staging-us",
                "code_projects_account_id": ACCOUNT_ID,
            }
        )
        host = overrides["agent_harness_service"]
        self.assertEqual(host["CODE_PROJECTS_ENABLED"], "true")
        self.assertEqual(host["CODE_PROJECTS_NAMESPACE"], "amg-staging-us")
        self.assertEqual(host["CODE_PROJECTS_ACCOUNT_ID"], ACCOUNT_ID)
        self.assertEqual(host["CF_ARTIFACTS_TOKEN"].sid, "cf-artifacts-token")
        self.assertNotIn("CF_ARTIFACTS_TOKEN", overrides["lexical_service"])
        self.assertNotIn("CODE_PROJECTS_ACCOUNT_ID", overrides["lexical_service"])

    def test_enabled_projects_require_explicit_namespace(self):
        with self.assertRaisesRegex(ValueError, "code_projects_namespace"):
            generate.service_overrides({"code_projects_enabled": True})

    def test_enabled_projects_require_a_well_formed_account_id(self):
        for account in (None, "", "not-an-account", ACCOUNT_ID.upper(), ACCOUNT_ID + "0"):
            st = {"code_projects_enabled": True, "code_projects_namespace": "amg-staging-us"}
            if account is not None:
                st["code_projects_account_id"] = account
            with self.assertRaisesRegex(ValueError, "code_projects_account_id", msg=account):
                generate.service_overrides(st)

    def test_projects_and_ai_gateway_keep_both_host_secrets(self):
        host = generate.service_overrides(
            {
                "code_projects_enabled": True,
                "code_projects_namespace": "amg-staging-us",
                "code_projects_account_id": ACCOUNT_ID,
                "anthropic_via": "vercel",
            }
        )["agent_harness_service"]
        self.assertEqual(host["CODE_PROJECTS_ENABLED"], "true")
        self.assertEqual(host["CF_ARTIFACTS_TOKEN"].sid, "cf-artifacts-token")
        self.assertEqual(host["ANTHROPIC_VIA_VERCEL"], "1")
        self.assertEqual(host["AI_GATEWAY_API_KEY"].sid, "ai-gateway-api-key")

    def test_full_generate_passes_and_token_reaches_only_the_harness(self):
        settings = json.loads((generate.HERE.parent / "settings.example.json").read_text())
        for enabled in (False, True):
            st = dict(
                settings,
                code_projects_enabled=enabled,
                code_projects_namespace="amg-dev-us",
                code_projects_account_id=ACCOUNT_ID,
            )
            with tempfile.TemporaryDirectory() as out, contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(generate.generate(st, pathlib.Path(out)), 0, enabled)
                holders = sorted(
                    path.name
                    for path in pathlib.Path(out).glob("*.env")
                    if "CF_ARTIFACTS_TOKEN" in path.read_text()
                )
                account_holders = sorted(
                    path.name
                    for path in pathlib.Path(out).glob("*.env")
                    if "CODE_PROJECTS_ACCOUNT_ID" in path.read_text()
                )
            self.assertEqual(holders, ["agent_harness_service.env"] if enabled else [], enabled)
            self.assertEqual(account_holders, holders, enabled)



EXAMPLE = pathlib.Path(__file__).parent.parent / "settings.example.json"


def run(settings: dict, out: pathlib.Path) -> int:
    with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
        return generate.generate(settings, out)


class CustomConnectionsKmsKey(unittest.TestCase):
    def test_only_the_harness_gets_the_key_and_only_when_set(self):
        settings = json.loads(EXAMPLE.read_text())
        with tempfile.TemporaryDirectory() as tmp:
            with_key = pathlib.Path(tmp) / "with"
            self.assertEqual(run(settings, with_key), 0)
            holders = [p.name for p in with_key.glob("*.env") if "CUSTOM_CONNECTIONS_KMS_KEY_ID" in p.read_text()]
            self.assertEqual(holders, ["agent_harness_service.env"])
            self.assertIn(
                "CUSTOM_CONNECTIONS_KMS_KEY_ID=alias/example-custom-connections",
                (with_key / "agent_harness_service.env").read_text(),
            )

            del settings["kms"]["custom_connections"]
            without = pathlib.Path(tmp) / "without"
            self.assertEqual(run(settings, without), 0)
            self.assertFalse(
                any("CUSTOM_CONNECTIONS_KMS_KEY_ID" in p.read_text() for p in without.glob("*.env")),
                "unset, the key is left out so the harness fails closed",
            )


# ── The merged code, with upstream's new features off ───────────────────────
_EXAMPLE_ENVS: dict[str, dict[str, str]] | None = None


def example_envs() -> dict[str, dict[str, str]]:
    """Every generated env file for settings.example.json: file name -> vars."""
    global _EXAMPLE_ENVS
    if _EXAMPLE_ENVS is None:
        with tempfile.TemporaryDirectory() as tmp:
            out = pathlib.Path(tmp)
            assert run(json.loads(EXAMPLE.read_text()), out) == 0, "the example settings must generate"
            _EXAMPLE_ENVS = {
                path.name: dict(
                    line.split("=", 1) for line in path.read_text().splitlines() if line and not line.startswith("#")
                )
                for path in out.glob("*.env")
            }
    return _EXAMPLE_ENVS


class PostHogKeyOnlyWhereRequired(unittest.TestCase):
    def test_document_storage_alone_holds_a_placeholder_key_on_an_unresolvable_host(self):
        envs = example_envs()
        self.assertEqual(
            [name for name, env in envs.items() if "POSTHOG_API_KEY" in env], ["document_storage_service.env"])
        self.assertEqual(
            [name for name, env in envs.items() if "POSTHOG_HOST" in env], ["document_storage_service.env"])
        dss = envs["document_storage_service.env"]
        self.assertEqual(dss["POSTHOG_API_KEY"], generate.POSTHOG_PLACEHOLDER_KEY)
        self.assertEqual(dss["POSTHOG_HOST"], "https://posthog.invalid")
        self.assertFalse(dss["POSTHOG_API_KEY"].startswith("phc_"), "never shaped like a project key")

    def test_the_agent_harness_never_gets_a_key(self):
        harness = example_envs()["agent_harness_service.env"]
        self.assertNotIn("POSTHOG_API_KEY", harness)
        self.assertNotIn("POSTHOG_HOST", harness)
        self.assertNotIn("agent_harness_service", generate.POSTHOG_KEY_HOLDERS)
        for st in ({}, {"workers_enabled": True}, {"anthropic_via": "vercel"}):
            self.assertNotIn("POSTHOG_API_KEY", generate.service_overrides(st)["agent_harness_service"])

    def test_a_key_anywhere_else_or_a_real_key_or_host_fails_generation(self):
        key, host = generate.POSTHOG_PLACEHOLDER_KEY, generate.POSTHOG_INERT_HOST
        good = {"POSTHOG_API_KEY": key, "POSTHOG_HOST": host}
        self.assertEqual(generate.off_switch_failures("document_storage_service", good), [])
        for svc in ("agent_harness_service", "authentication-service", "email_service"):
            self.assertTrue(generate.off_switch_failures(svc, good), svc)
        self.assertTrue(generate.off_switch_failures(
            "document_storage_service", {"POSTHOG_API_KEY": "phc_looks_real", "POSTHOG_HOST": host}))
        self.assertTrue(generate.off_switch_failures(
            "document_storage_service", {"POSTHOG_API_KEY": key, "POSTHOG_HOST": "https://us.i.posthog.com"}))
        # Without a host the code falls back to PostHog's own.
        self.assertTrue(generate.off_switch_failures("document_storage_service", {"POSTHOG_API_KEY": key}))


class PostHogServerCapture(unittest.TestCase):
    def test_capture_reaches_only_the_harness_and_is_on_by_default(self):
        envs = example_envs()
        holders = [name for name, env in envs.items() if "POSTHOG_CAPTURE_API_KEY" in env]
        self.assertEqual(holders, ["agent_harness_service.env"])
        harness = envs["agent_harness_service.env"]
        self.assertEqual(harness["POSTHOG_CAPTURE_API_KEY"], generate.POSTHOG_CAPTURE_TOKEN)
        self.assertEqual(harness["POSTHOG_CAPTURE_HOST"], "https://us.i.posthog.com")
        # Capture never brings the flag key, which turns on flagged features.
        self.assertNotIn("POSTHOG_API_KEY", harness)

    def test_the_token_is_the_web_builds_public_project_token(self):
        build_web = (generate.HERE.parent / "build-web.sh").read_text()
        self.assertIn(f"VITE_POSTHOG_API_KEY={generate.POSTHOG_CAPTURE_TOKEN}", build_web)

    def test_settings_can_turn_capture_off(self):
        harness = generate.service_overrides({"posthog_server_analytics": False})["agent_harness_service"]
        self.assertNotIn("POSTHOG_CAPTURE_API_KEY", harness)
        self.assertNotIn("POSTHOG_CAPTURE_HOST", harness)
        with self.assertRaises(ValueError):
            generate.service_overrides({"posthog_server_analytics": "yes"})


class UpstreamFeaturesStayOff(unittest.TestCase):
    OFF = [
        "TAVILY_API_KEY", "MACRO_MEMORY_GENERATION", "CONNECT_CUSTOMER_KEY", "OPENBAO_ADDRESS",
        "PASSWORDS_JWT_ISSUER", "PASSWORDS_JWT_SIGNING_KEY", "COMPUTERS_FLEET", "FOCUS_ENABLED_EMAIL_DOMAINS",
        "ENABLE_AI_USAGE_BILLING", "STAFF_EMAIL_DOMAIN", "LIVEKIT_TRANSCRIPTION_AGENT_NAME",
        "STRIPE_COMPUTER_STANDARD_MONTHLY_PRICE_ID", "STRIPE_COMPUTER_LARGE_MONTHLY_PRICE_ID",
        "STRIPE_COMPUTER_XL_MONTHLY_PRICE_ID", "STRIPE_COMPUTER_STANDARD_YEARLY_PRICE_ID",
        "STRIPE_COMPUTER_LARGE_YEARLY_PRICE_ID", "STRIPE_COMPUTER_XL_YEARLY_PRICE_ID",
        "COMPUTERS_INCUS_URL", "COMPUTERS_IMAGE",
    ]

    def test_no_env_file_carries_a_switch_for_a_feature_kept_off(self):
        for name, env in example_envs().items():
            for var in env:
                self.assertNotIn(var, self.OFF, name)
                self.assertFalse(var.startswith(("COMPUTERS_", "STRIPE_COMPUTER_")), f"{name}: {var}")

    def test_each_switch_fails_generation_if_it_is_ever_written(self):
        for var in self.OFF:
            for svc in ("agent_harness_service", "authentication-service", "document_storage_service"):
                self.assertTrue(generate.off_switch_failures(svc, {var: "x"}), f"{svc}: {var}")
        self.assertEqual(generate.off_switch_failures("agent_harness_service", {"PORT": "8080"}), [])

    def test_writing_the_call_transcription_agent_fails_generation(self):
        # Upstream's production config names an agent (macro-transcriber);
        # the transcriber has no credit admission, so it must never be set.
        real = generate.service_overrides

        def with_transcriber(st):
            out = real(st)
            out.setdefault("document_storage_service", {})["LIVEKIT_TRANSCRIPTION_AGENT_NAME"] = "macro-transcriber"
            return out

        settings = json.loads(EXAMPLE.read_text())
        with tempfile.TemporaryDirectory() as tmp, \
                unittest.mock.patch.object(generate, "service_overrides", with_transcriber):
            self.assertEqual(run(settings, pathlib.Path(tmp)), 1)
        for env in example_envs().values():
            self.assertNotIn("LIVEKIT_TRANSCRIPTION_AGENT_NAME", env)

    def test_no_staff_domain_even_an_empty_or_our_own_one(self):
        source = generate.REPO / "crates/macro_user_id/src/staff.rs"
        if source.exists():  # the service change that reads it
            self.assertIn('"STAFF_EMAIL_DOMAIN"', source.read_text())
        for value in ("macro.com", "amalgament.com", ""):
            self.assertTrue(generate.off_switch_failures("authentication-service", {
                "STRIPE_ENABLED": "false", "STAFF_EMAIL_DOMAIN": value}), value)

    def test_account_managers_are_never_written_as_on(self):
        for name, env in example_envs().items():
            self.assertNotIn("ACCOUNT_MANAGERS_ENABLED", env, name)
        svc = "document_storage_service"
        self.assertEqual(generate.off_switch_failures(svc, {"ACCOUNT_MANAGERS_ENABLED": "false"}), [])
        for value in ("true", "1", "on", "", "False"):
            self.assertTrue(generate.off_switch_failures(svc, {"ACCOUNT_MANAGERS_ENABLED": value}), value)

    def test_livekit_points_nowhere(self):
        holders = {name: env["LIVEKIT_SERVER_URL"] for name, env in example_envs().items()
                   if "LIVEKIT_SERVER_URL" in env}
        self.assertIn("agent_harness_service.env", holders)
        self.assertEqual(set(holders.values()), {"https://livekit.invalid"})
        self.assertTrue(generate.off_switch_failures(
            "agent_harness_service", {"LIVEKIT_SERVER_URL": "wss://example.livekit.cloud"}))
        self.assertTrue(generate.off_switch_failures(
            "agent_harness_service", {"LIVEKIT_SERVER_URL": "https://livekit.invalid.example.com"}))
        settings = json.loads(EXAMPLE.read_text())
        settings["third_party"]["livekit_server_url"] = "wss://example.livekit.cloud"
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 1)

    def test_thread_due_dates_have_no_worker_and_every_feature_is_enforced(self):
        # The email focus worker exits under every_feature and is not deployed.
        self.assertFalse([svc for svc in generate.RUST_SERVICES if "focus" in svc])
        self.assertNotIn("focus", (generate.HERE.parent / "compose.yml").read_text().lower())
        for name, env in example_envs().items():
            if "ENABLE_AI_USAGE_ENFORCEMENT" in env:
                self.assertEqual(env["ENABLE_AI_USAGE_ENFORCEMENT"], "every_feature", name)
        self.assertEqual(
            example_envs()["agent_harness_service.env"]["ENABLE_AI_USAGE_ENFORCEMENT"], "every_feature")
        self.assertTrue(generate.off_switch_failures(
            "email_pubsub_workers", {"ENABLE_AI_USAGE_ENFORCEMENT": "true"}))

    def test_stripe_stays_off_beside_the_key(self):
        self.assertEqual(example_envs()["authentication-service.env"]["STRIPE_ENABLED"], "false")
        auth = "authentication-service"
        self.assertEqual(generate.off_switch_failures(auth, {"STRIPE_ENABLED": "false"}), [])
        # The code treats anything but false, off or 0 as on, so only the
        # exact word is accepted: unset, misspelled and true all fail.
        for env in ({}, {"STRIPE_ENABLE": "false"}, {"STRIPE_ENABLED": "true"}, {"STRIPE_ENABLED": "flase"},
                    {"STRIPE_ENABLED": ""}, {"STRIPE_ENABLED": "False"}, {"STRIPE_ENABLED": "off"},
                    {"STRIPE_ENABLED": " false"}):
            self.assertTrue(generate.off_switch_failures(auth, env), env)
        # Elsewhere it may be absent, but never on.
        self.assertEqual(generate.off_switch_failures("email_service", {}), [])
        self.assertTrue(generate.off_switch_failures("email_service", {"STRIPE_ENABLED": "true"}))

    def test_generation_fails_when_the_stripe_switch_is_unset_misspelled_or_on(self):
        base = generate.build_values
        settings = json.loads(EXAMPLE.read_text())

        def with_switch(change):
            def build(*args):
                values = base(*args)
                change(values)
                return values
            return build

        cases = {
            "unset": lambda v: v.pop("STRIPE_ENABLED"),
            "misspelled": lambda v: v.update(STRIPE_ENABLE=v.pop("STRIPE_ENABLED")),
            "true": lambda v: v.update(STRIPE_ENABLED="true"),
        }
        try:
            for label, change in cases.items():
                generate.build_values = with_switch(change)
                with tempfile.TemporaryDirectory() as tmp:
                    self.assertEqual(run(settings, pathlib.Path(tmp)), 1, label)
        finally:
            generate.build_values = base
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)


class StripePriceIdShape(unittest.TestCase):
    """The authentication service refuses a price id outside
    ^price_[A-Za-z0-9_]{1,64}$ at startup (config.rs configured_price_id)."""

    def test_the_code_still_uses_the_pattern_checked_here(self):
        config = (generate.REPO / "services/authentication_service/src/config.rs").read_text()
        self.assertIn(r'"^price_[A-Za-z0-9_]{1,64}$"', config)

    def test_every_emitted_price_id_would_be_accepted(self):
        seen = set()
        for name, env in example_envs().items():
            for var, value in env.items():
                if "PRICE_ID" in var:
                    seen.add(var)
                    self.assertRegex(value, r"^price_[A-Za-z0-9_]{1,64}$", f"{name}: {var}")
        self.assertEqual(seen, {"STRIPE_PRICE_ID"}, "a new price id needs the same check")
        self.assertEqual(example_envs()["authentication-service.env"]["STRIPE_PRICE_ID"], "price_placeholder")

    def test_a_malformed_price_id_fails_generation(self):
        for bad in ("", "placeholder", "prod_abc", "price_", "price_a-b", "price_" + "a" * 65, " price_abc"):
            self.assertTrue(generate.price_id_failures("authentication-service", {"STRIPE_PRICE_ID": bad}), bad)
            self.assertTrue(generate.price_id_failures("authentication-service", {"STRIPE_MAX_PRICE_ID": bad}), bad)
        for good in ("price_placeholder", "price_1QabcDEF234", "price_" + "a" * 64):
            self.assertEqual(generate.price_id_failures("authentication-service", {"STRIPE_PRICE_ID": good}), [])
        settings = json.loads(EXAMPLE.read_text())
        settings["third_party"]["stripe_price_id"] = "placeholder"
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 1)


class TeamComputersOff(unittest.TestCase):
    def test_fleet_settings_are_needed_only_once_a_fleet_is_chosen(self):
        scan = generate.ServiceScan("agent_harness_service", generate.RUST_SERVICES["agent_harness_service"])
        self.assertEqual(scan.gate_failures, [])
        for var in ("COMPUTERS_CONTROL_PLANE_ID", "COMPUTERS_INCUS_URL", "COMPUTERS_DOCKER_NETWORK"):
            self.assertEqual(scan.conditional.get(var), "COMPUTERS_FLEET", var)
            self.assertNotIn(var, scan.required)
        self.assertFalse([var for var in scan.required if var.startswith("COMPUTERS_")])
        # Fields of the always-loaded config stay required.
        self.assertIn("REPO_STORAGE_ROOT", scan.required)


class MergedServiceUrls(unittest.TestCase):
    def test_provider_addresses_are_left_to_the_code(self):
        self.assertEqual(len(generate.PROVIDER_URLS), 11)
        defaults = generate.scan_service_url_prod_defaults()
        for var, expected in generate.PROVIDER_URLS.items():
            self.assertEqual(defaults[var], expected, var)
            self.assertFalse([name for name, env in example_envs().items() if var in env], var)

    def test_upstream_defaults_are_overridden_with_our_own_or_an_unresolvable_host(self):
        app = json.loads(EXAMPLE.read_text())["app_origin"]
        want = {
            "OVERRIDE_AGENT_GIT_SERVICE_URL": "http://agent-harness-service:8080/agent-git",
            "OVERRIDE_API_GATEWAY_URL": app,
            "OVERRIDE_CONNECT_API_URL": "https://connect-api.invalid",
            "OVERRIDE_MCP_CHATGPT_SERVICE_URL": "https://mcp-chatgpt.invalid",
        }
        for svc in generate.RUST_SERVICES:
            env = example_envs()[f"{svc}.env"]
            for var, value in want.items():
                self.assertEqual(env[var], value, f"{svc}: {var}")

    def test_no_file_names_an_upstream_host(self):
        for name, env in example_envs().items():
            for var, value in env.items():
                self.assertFalse(generate.UPSTREAM_HOST.search(value), f"{name}: {var}")
                self.assertNotIn("macro.com", value, f"{name}: {var}")
                self.assertNotIn("macroverse", value, f"{name}: {var}")

    def test_every_code_default_left_in_place_is_not_an_upstream_host(self):
        defaults = generate.scan_service_url_prod_defaults()
        harness = example_envs()["agent_harness_service.env"]
        for var in generate.scan_service_urls():
            if var not in harness:
                self.assertIn(var, generate.PROVIDER_URLS, var)
                self.assertFalse(generate.UPSTREAM_HOST.search(defaults[var]), var)


class HarnessStartupValues(unittest.TestCase):
    def test_new_required_values_reach_only_the_harness(self):
        for var, value in {
            "REPO_STORAGE_ROOT": "/var/lib/amalgament/agent-git",
            "MAX_REPO_SIZE_BYTES": "524288000",
            "PUSHES_PER_MINUTE": "30",
            "OPENAI_DOMAIN_VERIFICATION_TOKEN": "not-configured",
        }.items():
            holders = {name: env[var] for name, env in example_envs().items() if var in env}
            self.assertEqual(holders, {"agent_harness_service.env": value}, var)

    def test_the_repo_directory_is_a_volume_of_the_harness(self):
        compose = (generate.HERE.parent / "compose.yml").read_text()
        harness = compose.split("\n  agent_harness_service:\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("- agent_git_repos:/var/lib/amalgament/agent-git", harness)
        self.assertIn(":/app/out:ro", harness, "the merge key replaces the x-rust volume list")
        self.assertIn("/nix/store:/nix/store:ro", harness)
        self.assertIn("\n  agent_git_repos:\n", compose.split("\nvolumes:\n", 1)[1])

    def test_livekit_values_are_placeholders_from_the_same_secret(self):
        harness = example_envs()["agent_harness_service.env"]
        self.assertEqual(harness["LIVEKIT_API_KEY"], "placeholder")
        self.assertEqual(harness["LIVEKIT_API_SECRET"], "sm:amalgament/prod/livekit-api-secret")


class DeadApolloKey(unittest.TestCase):
    def test_nothing_writes_or_declares_the_apollo_key(self):
        self.assertFalse([name for name, env in example_envs().items() if "APOLLO_API_KEY" in env])
        secrets = json.loads((generate.HERE.parent / "secrets.json").read_text())["secrets"]
        self.assertNotIn("apollo-api-key", [s["name"] for s in secrets])

    def test_changed_reader_lists(self):
        secrets = {s["name"]: s for s in json.loads((generate.HERE.parent / "secrets.json").read_text())["secrets"]}
        self.assertNotIn("document_upload_finalizer", secrets["composio-api-key"]["read_by"])
        self.assertEqual(
            secrets["livekit-api-secret"]["read_by"], ["agent_harness_service", "document_storage_service"])


# The shape of an Entra application id, never a real one.
CLIENT_ID = "01234567-89ab-4cde-8f01-23456789abcd"
MICROSOFT_VARS = (
    "MICROSOFT_CLIENT_ID", "MICROSOFT_CLIENT_SECRET", "MICROSOFT_TENANT_ID",
    "OUTLOOK_CONNECTIONS_ENABLED", "OUTLOOK_SYNC_ENABLED", "OUTLOOK_WRITES_ENABLED",
)


def env_files(out: pathlib.Path) -> dict[str, str]:
    return {p.name: p.read_text() for p in sorted(out.glob("*.env"))}


def holders(files: dict[str, str], var: str) -> list[str]:
    return [name for name, text in files.items() if f"\n{var}=" in text]


class MicrosoftSettings(unittest.TestCase):
    def generated(self, microsoft) -> dict[str, str]:
        settings = json.loads(EXAMPLE.read_text())
        self.assertNotIn("microsoft", settings, "the example leaves the block out")
        if microsoft is not None:
            settings["microsoft"] = microsoft
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)
            return env_files(pathlib.Path(tmp))

    def test_block_absent_writes_nothing_new(self):
        files = self.generated(None)
        for var in MICROSOFT_VARS:
            self.assertEqual(holders(files, var), [], var)
        # The key was already there and stays.
        self.assertIn("authentication-service.env", holders(files, "MICROSOFT_TOKEN_KMS_KEY_ID"))
        # A block with every switch off and no client id is the same as none.
        self.assertEqual(self.generated({"outlook_connections": False}), files)
        self.assertEqual(self.generated({}), files)

    def test_client_id_alone_wires_credentials_and_no_switch(self):
        absent = self.generated(None)
        files = self.generated({"client_id": CLIENT_ID})
        auth = files["authentication-service.env"]
        self.assertIn(f"\nMICROSOFT_CLIENT_ID={CLIENT_ID}\n", auth)
        self.assertIn("\nMICROSOFT_TENANT_ID=common\n", auth)
        # A reference `render` resolves on the host, never a literal or a bare name.
        self.assertIn("\nMICROSOFT_CLIENT_SECRET=sm:amalgament/prod/microsoft-client-secret\n", auth)
        for var in ("MICROSOFT_CLIENT_ID", "MICROSOFT_CLIENT_SECRET", "MICROSOFT_TENANT_ID"):
            self.assertEqual(holders(files, var), ["authentication-service.env"], var)
        for var in ("OUTLOOK_CONNECTIONS_ENABLED", "OUTLOOK_SYNC_ENABLED", "OUTLOOK_WRITES_ENABLED"):
            self.assertEqual(holders(files, var), [], var)
        changed = sorted(name for name in files if files[name] != absent[name])
        self.assertEqual(changed, ["authentication-service.env"])

    def test_connections_on_reaches_the_services_that_read_it(self):
        files = self.generated(
            {"client_id": CLIENT_ID, "tenant_id": "common", "outlook_connections": True})
        self.assertEqual(
            holders(files, "OUTLOOK_CONNECTIONS_ENABLED"),
            ["authentication-service.env", "email_pubsub_workers.env", "email_service.env"])
        for name in holders(files, "OUTLOOK_CONNECTIONS_ENABLED"):
            self.assertIn("\nOUTLOOK_CONNECTIONS_ENABLED=true\n", files[name])
        self.assertEqual(holders(files, "MICROSOFT_CLIENT_SECRET"), ["authentication-service.env"])
        self.assertEqual(holders(files, "OUTLOOK_SYNC_ENABLED"), [])
        self.assertEqual(holders(files, "OUTLOOK_WRITES_ENABLED"), [])

    def test_sync_and_writes_reach_mail_and_calendar_only(self):
        files = self.generated(
            {"client_id": CLIENT_ID, "outlook_connections": True, "outlook_sync": True, "outlook_writes": True})
        readers = ["calendar_service.env", "email_pubsub_workers.env", "email_service.env"]
        self.assertEqual(holders(files, "OUTLOOK_SYNC_ENABLED"), readers)
        self.assertEqual(holders(files, "OUTLOOK_WRITES_ENABLED"), readers)

    def test_push_gives_only_the_mail_workers_the_public_address(self):
        absent = self.generated(None)
        internal = "\nOVERRIDE_EMAIL_SERVICE_URL=http://email-service:8080\n"
        self.assertIn(internal, absent["email_pubsub_workers.env"])
        off = self.generated({"client_id": CLIENT_ID, "outlook_sync": True})
        self.assertIn(internal, off["email_pubsub_workers.env"], "polling unless push is asked for")

        files = self.generated({"client_id": CLIENT_ID, "outlook_sync": True, "outlook_push": True})
        public = "\nOVERRIDE_EMAIL_SERVICE_URL=https://console.amalgament.com/email\n"
        self.assertIn(public, files["email_pubsub_workers.env"])
        self.assertEqual(
            [name for name, text in files.items() if public in text], ["email_pubsub_workers.env"])
        # Every other service still calls the email service inside the network.
        self.assertIn(internal, files["email_service.env"])
        self.assertIn(internal, files["authentication-service.env"])

    def test_push_needs_an_https_origin(self):
        with self.assertRaisesRegex(ValueError, "outlook_push needs an https app_origin"):
            generate.service_overrides(
                {"app_origin": "http://localhost:3000", "microsoft": {"client_id": CLIENT_ID, "outlook_push": True}})
        with self.assertRaisesRegex(ValueError, "microsoft.outlook_push must be true or false"):
            generate.service_overrides({"microsoft": {"client_id": CLIENT_ID, "outlook_push": "on"}})

    def test_a_directory_tenant_is_passed_through(self):
        tenant = "89abcdef-0123-4567-89ab-cdef01234567"
        files = self.generated({"client_id": CLIENT_ID, "tenant_id": tenant})
        self.assertIn(f"\nMICROSOFT_TENANT_ID={tenant}\n", files["authentication-service.env"])

    def test_bad_types_and_shapes_are_refused(self):
        bad = [
            ("microsoft must be an object", "on"),
            ("microsoft must be an object", [CLIENT_ID]),
            ("unknown keys", {"client_id": CLIENT_ID, "outlook_connection": True}),
            ("microsoft.client_id", {"client_id": 5}),
            ("microsoft.client_id", {"client_id": "not-a-guid"}),
            ("microsoft.tenant_id", {"client_id": CLIENT_ID, "tenant_id": ""}),
            ("microsoft.tenant_id", {"client_id": CLIENT_ID, "tenant_id": "everyone"}),
            ("microsoft.tenant_id", {"client_id": CLIENT_ID, "tenant_id": None}),
            ("microsoft.outlook_connections", {"client_id": CLIENT_ID, "outlook_connections": "true"}),
            ("microsoft.outlook_connections", {"client_id": CLIENT_ID, "outlook_connections": 1}),
            ("microsoft.outlook_sync", {"client_id": CLIENT_ID, "outlook_sync": "on"}),
            ("microsoft.outlook_writes", {"client_id": CLIENT_ID, "outlook_writes": None}),
            ("client_id is required", {"outlook_connections": True}),
            ("client_id is required", {"client_id": "", "outlook_connections": True}),
        ]
        for message, block in bad:
            with self.assertRaisesRegex(ValueError, message, msg=repr(block)):
                generate.service_overrides({"microsoft": block})

    def test_the_secret_is_declared_for_the_host_role(self):
        # provision-host.sh grants the role exactly the names in secrets.json.
        secrets = {s["name"]: s for s in json.loads(generate.SECRETS_JSON.read_text())["secrets"]}
        self.assertEqual(secrets["microsoft-client-secret"]["read_by"], ["authentication-service"])
        self.assertEqual(secrets["microsoft-client-secret"]["unused_unless_setting"], "microsoft.client_id")


AGENT37 = {
    "template": "amalgament-agent@3",
    "deployment": "prod",
    "egress_addresses": ["203.0.113.10", "198.51.100.4"],
}
AGENT37_VARS = (
    "AGENT37_API_KEY", "AGENT37_TEMPLATE", "AGENT37_DEPLOYMENT", "AGENT37_EGRESS_ADDRESSES",
    "AGENT37_INSTANCE_TYPE", "AGENT37_REGION", "AGENT37_POOL_RUNNING", "AGENT37_POOL_STOPPED",
)


class SandboxProviderSettings(unittest.TestCase):
    """The harness's sandbox provider: Daytona unless settings select agent37,
    and agent37 only with an address-only egress list."""

    def generated(self, sandbox) -> dict[str, str]:
        settings = json.loads(EXAMPLE.read_text())
        self.assertNotIn("sandbox", settings, "the example leaves the block out")
        if sandbox is not None:
            settings["sandbox"] = sandbox
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)
            return env_files(pathlib.Path(tmp))

    def test_absent_is_daytona_and_writes_nothing_agent37(self):
        files = self.generated(None)
        self.assertEqual(holders(files, "SANDBOX_PROVIDER"), ["agent_harness_service.env"])
        self.assertIn("\nSANDBOX_PROVIDER=daytona\n", files["agent_harness_service.env"])
        for var in AGENT37_VARS:
            self.assertEqual(holders(files, var), [], var)
        self.assertEqual(self.generated({"provider": "daytona"}), files)
        self.assertEqual(self.generated({}), files)

    def test_agent37_reaches_only_the_harness_with_addresses_and_the_key_by_name(self):
        files = self.generated({"provider": "agent37", "agent37": AGENT37})
        for var in AGENT37_VARS + ("SANDBOX_PROVIDER",):
            self.assertEqual(holders(files, var), ["agent_harness_service.env"], var)
        harness = files["agent_harness_service.env"]
        self.assertIn("\nSANDBOX_PROVIDER=agent37\n", harness)
        self.assertIn("\nAGENT37_EGRESS_ADDRESSES=203.0.113.10,198.51.100.4\n", harness)
        self.assertIn("\nAGENT37_INSTANCE_TYPE=vm\n", harness)
        self.assertIn("\nAGENT37_REGION=us\n", harness)
        self.assertIn("\nAGENT37_API_KEY=sm:amalgament/prod/agent37-api-key\n", harness)

    def test_the_opencode_runner_is_off_unless_its_template_is_set(self):
        harness = self.generated({"provider": "agent37", "agent37": AGENT37})["agent_harness_service.env"]
        self.assertNotIn("AGENT37_RUNNER_TEMPLATE", harness)
        self.assertNotIn("AGENT37_RUNNER_IDLE_MINUTES", harness)
        block = {**AGENT37, "runner_template": " amalgament-ocrunner@1 ", "runner_idle_minutes": 15,
                 "runner_shape": "1x1"}
        files = self.generated({"provider": "agent37", "agent37": block})
        self.assertIn("\nAGENT37_RUNNER_SHAPE=1x1\n", files["agent_harness_service.env"])
        for var in ("AGENT37_RUNNER_TEMPLATE", "AGENT37_RUNNER_IDLE_MINUTES", "AGENT37_RUNNER_SHAPE"):
            self.assertEqual(holders(files, var), ["agent_harness_service.env"], var)
        harness = files["agent_harness_service.env"]
        self.assertIn("\nAGENT37_RUNNER_TEMPLATE=amalgament-ocrunner@1\n", harness)
        self.assertIn("\nAGENT37_RUNNER_IDLE_MINUTES=15\n", harness)
        for key, bad in (("runner_template", ""), ("runner_template", 3), ("runner_idle_minutes", 0),
                         ("runner_idle_minutes", 31), ("runner_idle_minutes", "10"),
                         ("runner_idle_minutes", True), ("runner_shape", "4x8"), ("runner_shape", 2)):
            with self.assertRaisesRegex(ValueError, f"sandbox.agent37.{key}", msg=(key, bad)):
                generate.service_overrides(
                    {"sandbox": {"provider": "agent37", "agent37": {**AGENT37, key: bad}}})

    def test_the_runtime_setting_names_who_runs_on_the_runner(self):
        runner = {**AGENT37, "runner_template": "amalgament-ocrunner@2"}
        harness = self.generated({"provider": "agent37", "agent37": runner})["agent_harness_service.env"]
        # A runner template with no default named puts every chat on opencode.
        self.assertIn("\nAI_RUNTIME_DEFAULT=opencode\n", harness)
        self.assertNotIn("AI_RUNTIME_OPENCODE_OWNERS", harness)
        no_runner = self.generated({"provider": "agent37", "agent37": AGENT37})["agent_harness_service.env"]
        self.assertNotIn("AI_RUNTIME_", no_runner)
        block = {**runner, "ai_runtime_default": "inmem", "opencode_owners": ["macro|a@example.com", "macro|b@example.com"]}
        files = self.generated({"provider": "agent37", "agent37": block})
        harness = files["agent_harness_service.env"]
        self.assertIn("\nAI_RUNTIME_DEFAULT=inmem\n", harness)
        self.assertIn('\nAI_RUNTIME_OPENCODE_OWNERS="macro|a@example.com,macro|b@example.com"\n', harness)
        for var in ("AI_RUNTIME_DEFAULT", "AI_RUNTIME_OPENCODE_OWNERS"):
            self.assertEqual(holders(files, var), ["agent_harness_service.env"], var)
        for key, bad in (("ai_runtime_default", "claude"), ("opencode_owners", "macro|a@example.com"),
                         ("opencode_owners", ["a@example.com"]), ("opencode_owners", ["macro|a,b"])):
            with self.assertRaisesRegex(ValueError, f"sandbox.agent37.{key}", msg=(key, bad)):
                generate.service_overrides({"sandbox": {"provider": "agent37", "agent37": {**runner, key: bad}}})
        with self.assertRaisesRegex(ValueError, "need runner_template"):
            generate.service_overrides(
                {"sandbox": {"provider": "agent37", "agent37": {**AGENT37, "ai_runtime_default": "opencode"}}})

    def test_skill_routing_and_the_workspace_map_are_on_for_the_harness(self):
        # The harness has no PostHog key, so these settings are what turns
        # the two per-turn features on.
        files = self.generated(None)
        harness = files["agent_harness_service.env"]
        for var in ("AI_SKILL_ROUTING", "AI_WORKSPACE_MAP"):
            self.assertIn(f"\n{var}=on\n", harness, var)
            self.assertEqual(holders(files, var), ["agent_harness_service.env"], var)
        self.assertNotIn("\nPOSTHOG_API_KEY=", harness)

    def test_the_warm_pool_defaults_off_and_writes_the_set_depths(self):
        harness = self.generated({"provider": "agent37", "agent37": AGENT37})["agent_harness_service.env"]
        self.assertIn("\nAGENT37_POOL_RUNNING=0\n", harness)
        self.assertIn("\nAGENT37_POOL_STOPPED=0\n", harness)
        block = {**AGENT37, "pool_running": 0, "pool_stopped": 3}
        harness = self.generated({"provider": "agent37", "agent37": block})["agent_harness_service.env"]
        self.assertIn("\nAGENT37_POOL_RUNNING=0\n", harness)
        self.assertIn("\nAGENT37_POOL_STOPPED=3\n", harness)
        for bad in (11, -1, 1.5, "3", True, None):
            for key in ("pool_running", "pool_stopped"):
                with self.assertRaisesRegex(ValueError, f"sandbox.agent37.{key}", msg=(key, bad)):
                    generate.service_overrides(
                        {"sandbox": {"provider": "agent37", "agent37": {**AGENT37, key: bad}}})

    def test_agent37_without_an_address_list_fails_generation(self):
        for addresses in (None, [], "203.0.113.10"):
            block = {k: v for k, v in AGENT37.items() if k != "egress_addresses"}
            if addresses is not None:
                block["egress_addresses"] = addresses
            with self.assertRaisesRegex(ValueError, "egress_addresses is required", msg=addresses):
                generate.service_overrides({"sandbox": {"provider": "agent37", "agent37": block}})
        with self.assertRaisesRegex(ValueError, "needs a sandbox.agent37 object"):
            generate.service_overrides({"sandbox": {"provider": "agent37"}})

    def test_a_name_range_or_unreachable_address_fails_generation(self):
        for bad in ("egress.example.com", "*.example.com", "203.0.113.0/24", "203.0.113.10:443",
                    "2001:db8::1", "10.0.0.5", "127.0.0.1", "169.254.169.254", "0.0.0.0", 7):
            block = {**AGENT37, "egress_addresses": ["203.0.113.10", bad]}
            with self.assertRaisesRegex(ValueError, "egress_addresses", msg=bad):
                generate.service_overrides({"sandbox": {"provider": "agent37", "agent37": block}})

    def test_other_bad_shapes_are_refused(self):
        for message, sandbox in (
            ("sandbox must be an object", "agent37"),
            ("sandbox.provider", {"provider": "local"}),
            ("sandbox.provider", {"provider": "Agent37"}),
            ("sandbox has unknown keys", {"provider": "daytona", "daytona": {}}),
            ("sandbox.agent37 is set but", {"agent37": AGENT37}),
            ("sandbox.agent37 has unknown keys", {"provider": "agent37", "agent37": {**AGENT37, "allow_hosts": []}}),
            ("sandbox.agent37.template", {"provider": "agent37", "agent37": {**AGENT37, "template": " "}}),
            ("sandbox.agent37.deployment", {"provider": "agent37", "agent37": {**AGENT37, "deployment": "Prod!"}}),
            ("sandbox.agent37.instance_type", {"provider": "agent37", "agent37": {**AGENT37, "instance_type": "big"}}),
        ):
            with self.assertRaisesRegex(ValueError, re.escape(message), msg=sandbox):
                generate.service_overrides({"sandbox": sandbox})

    def test_the_key_is_declared_for_the_harness_only_while_agent37_is_set(self):
        secrets = {s["name"]: s for s in json.loads(generate.SECRETS_JSON.read_text())["secrets"]}
        self.assertEqual(secrets["agent37-api-key"]["read_by"], ["agent_harness_service"])
        self.assertEqual(secrets["agent37-api-key"]["unused_unless_setting"], "sandbox.agent37")


class SandboxSwitchesNeedTheirSettingsKey(unittest.TestCase):
    """The three sandbox switches are refused unless the settings key that
    turns each on is present, as ACCOUNT_MANAGERS_ENABLED is refused."""

    SVC = "agent_harness_service"
    IN_NETWORK = "http://agent-harness-service:8102"
    EGRESS_ON = {"egress_host": "egress.example.test", "egress_private_address": "10.20.0.11",
                 "app_private_address": "10.20.0.10"}
    AGENT37_ON = {"sandbox": {"provider": "agent37", "agent37": AGENT37}}

    def test_the_model_proxy_is_refused_without_the_settings_key(self):
        fails = generate.settings_switch_failures
        for st in ({}, {"sandbox_model_proxy_enabled": False}, {"sandbox_model_proxy_enabled": "true"},
                   {"anthropic_via": "vercel"}):
            self.assertEqual(fails(st, self.SVC, {"SANDBOX_MODEL_PROXY_ENABLED": "false"}), [], st)
            self.assertEqual(fails(st, self.SVC, {}), [], st)
            for value in ("true", "1", "on", "", "False"):
                self.assertTrue(fails(st, self.SVC, {"SANDBOX_MODEL_PROXY_ENABLED": value}), (st, value))
        on = {"anthropic_via": "vercel", "sandbox_model_proxy_enabled": True}
        self.assertEqual(fails(on, self.SVC, {"SANDBOX_MODEL_PROXY_ENABLED": "true"}), [])
        self.assertTrue(fails(on, "document_storage_service", {"SANDBOX_MODEL_PROXY_ENABLED": "true"}))
        self.assertEqual(generate.off_switch_failures(self.SVC, {"SANDBOX_MODEL_PROXY_ENABLED": "true"}), [])

    def test_agent37_is_refused_without_the_settings_key(self):
        for st in ({}, {"sandbox": {"provider": "daytona"}}, {"sandbox": {}}):
            fails = generate.settings_switch_failures
            self.assertEqual(fails(st, self.SVC, {"SANDBOX_PROVIDER": "daytona"}), [], st)
            self.assertEqual(fails(st, self.SVC, {}), [], st)
            for env in ({"SANDBOX_PROVIDER": "agent37"}, {"SANDBOX_PROVIDER": "local"},
                        {"SANDBOX_PROVIDER": ""}, {"AGENT37_EGRESS_ADDRESSES": "203.0.113.10"},
                        {"AGENT37_API_KEY": "sm:x"}):
                self.assertTrue(fails(st, self.SVC, env), (st, env))
        on = dict(self.AGENT37_ON)
        self.assertEqual(generate.settings_switch_failures(
            on, self.SVC, {"SANDBOX_PROVIDER": "agent37", "AGENT37_TEMPLATE": "t@1"}), [])

    def test_a_public_egress_origin_is_refused_without_egress_host(self):
        fails = generate.settings_switch_failures
        for st in ({}, {"egress_host": ""}):
            self.assertEqual(fails(st, self.SVC, {"EXTERNAL_EGRESS_BASE_URL": self.IN_NETWORK}), [])
            self.assertTrue(fails(st, self.SVC, {"EXTERNAL_EGRESS_BASE_URL": "https://egress.example.test"}))
        self.assertEqual(fails(self.EGRESS_ON, self.SVC,
                               {"EXTERNAL_EGRESS_BASE_URL": "https://egress.example.test"}), [])
        for st in ({}, self.EGRESS_ON):
            self.assertTrue(fails(st, self.SVC, {"AMALGAMENT_EGRESS_SITE": "egress.example.test"}))

    def test_generation_runs_the_check_on_every_service(self):
        source = (generate.HERE / "generate.py").read_text()
        self.assertEqual(source.count("failures += settings_switch_failures(st, svc, env)"), 2)
        for name, env in example_envs().items():
            self.assertEqual(generate.settings_switch_failures(json.loads(EXAMPLE.read_text()), name, env), [],
                             name)

    def test_with_every_key_absent_nothing_new_is_on(self):
        for name, env in example_envs().items():
            self.assertNotIn("AGENT37_API_KEY", env, name)
            self.assertIn(env.get("SANDBOX_PROVIDER", "daytona"), ("daytona",), name)
            self.assertEqual(env.get("SANDBOX_MODEL_PROXY_ENABLED", "false"), "false", name)
            self.assertEqual(env.get("EXTERNAL_EGRESS_BASE_URL", self.IN_NETWORK), self.IN_NETWORK, name)


class CalendarSwitches(unittest.TestCase):
    def generated(self, **keys) -> dict[str, str]:
        settings = json.loads(EXAMPLE.read_text())
        for key in ("calendar_sync_enabled", "calendar_scope_enabled"):
            self.assertNotIn(key, settings, "the example leaves the switches out")
        settings.update(keys)
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)
            return env_files(pathlib.Path(tmp))

    def test_absent_or_false_writes_neither(self):
        absent = self.generated()
        for var in ("CALENDAR_SYNC_ENABLED", "CALENDAR_SCOPE_ENABLED"):
            self.assertEqual(holders(absent, var), [], var)
        self.assertEqual(self.generated(calendar_sync_enabled=False, calendar_scope_enabled=False), absent)

    def test_sync_reaches_only_the_calendar_service(self):
        absent = self.generated()
        files = self.generated(calendar_sync_enabled=True)
        self.assertEqual(holders(files, "CALENDAR_SYNC_ENABLED"), ["calendar_service.env"])
        self.assertIn("\nCALENDAR_SYNC_ENABLED=true\n", files["calendar_service.env"])
        self.assertEqual(holders(files, "CALENDAR_SCOPE_ENABLED"), [])
        self.assertEqual(sorted(n for n in files if files[n] != absent[n]), ["calendar_service.env"])

    def test_scope_reaches_only_the_authentication_service(self):
        absent = self.generated()
        files = self.generated(calendar_scope_enabled=True)
        self.assertEqual(holders(files, "CALENDAR_SCOPE_ENABLED"), ["authentication-service.env"])
        self.assertIn("\nCALENDAR_SCOPE_ENABLED=true\n", files["authentication-service.env"])
        self.assertEqual(holders(files, "CALENDAR_SYNC_ENABLED"), [])
        self.assertEqual(sorted(n for n in files if files[n] != absent[n]), ["authentication-service.env"])

    def test_a_switch_must_be_a_boolean(self):
        for key in ("calendar_sync_enabled", "calendar_scope_enabled"):
            for bad in ("true", 1, None):
                with self.assertRaisesRegex(ValueError, f"{key} must be true or false", msg=repr(bad)):
                    generate.service_overrides({key: bad})


class KickstartMicrosoftProvider(unittest.TestCase):
    """Outlook linking looks the provider up by name; it must be no sign-in path."""

    def setUp(self):
        import kickstart
        self.kickstart = kickstart
        self.settings = json.loads(EXAMPLE.read_text())
        self.app_id = self.settings["fusionauth"]["application_id"]

    def provider_requests(self) -> list[dict]:
        doc = self.kickstart.build(self.settings)
        return [r for r in doc["requests"] if r["url"].startswith("/api/identity-provider/")]

    def test_a_fresh_install_gets_exactly_one_provider_named_microsoft(self):
        named = [r for r in self.provider_requests() if r["body"]["identityProvider"]["name"] == "microsoft"]
        self.assertEqual(len(named), 1)
        self.assertEqual(named[0]["method"], "POST")
        self.assertEqual(named[0]["url"], f"/api/identity-provider/{self.kickstart.MICROSOFT_IDP_ID}")
        names = [r["body"]["identityProvider"]["name"] for r in self.provider_requests()]
        self.assertEqual(sorted(names), ["google", "google_gmail", "microsoft"])
        ids = [r["url"].rsplit("/", 1)[1] for r in self.provider_requests()]
        self.assertEqual(len(set(ids)), 3, "each provider has its own id")

    def test_it_cannot_sign_anyone_in_and_holds_no_secret(self):
        provider = self.kickstart.microsoft_identity_provider(self.app_id)
        self.assertIs(provider["enabled"], False)
        self.assertEqual(
            provider["applicationConfiguration"], {self.app_id: {"enabled": False, "createRegistration": False}})
        self.assertNotIn("client_secret", provider["oauth2"])
        self.assertEqual(provider["oauth2"]["clientAuthenticationMethod"], "none")
        self.assertNotIn("lambdaConfiguration", provider)
        self.assertNotIn("ENV.", json.dumps(provider), "no secret reference either")

    def test_it_does_not_depend_on_the_microsoft_settings(self):
        before = self.kickstart.build(self.settings)
        self.settings["microsoft"] = {"client_id": CLIENT_ID, "outlook_connections": True}
        self.assertEqual(self.kickstart.build(self.settings), before)
        self.assertNotIn(CLIENT_ID, json.dumps(before))


class AiEditingStates(unittest.TestCase):
    """settings `ai_editing`: off (default), mechanical, full."""

    PROVIDER_KEYS = ("OPENAI_API_KEY", "ANTHROPIC_API_KEY")

    def generated(self, tmp: str, state):
        settings = json.loads(EXAMPLE.read_text())
        if state is None:
            settings.pop("ai_editing", None)
        else:
            settings["ai_editing"] = state
        out = pathlib.Path(tmp) / str(state)
        self.assertEqual(run(settings, out), 0, state)
        return out

    @staticmethod
    def env(path: pathlib.Path) -> dict[str, str]:
        pairs = (line.partition("=") for line in path.read_text().splitlines() if not line.startswith("#"))
        return {key: value for key, _, value in pairs}

    def test_the_example_settings_and_the_default_are_off(self):
        self.assertEqual(json.loads(EXAMPLE.read_text())["ai_editing"], "off")
        self.assertEqual(generate.ai_editing_mode({}), "off")

    def test_the_setting_names_one_of_three_states(self):
        for state in generate.AI_EDITING_MODES:
            self.assertEqual(generate.ai_editing_mode({"ai_editing": state}), state)
        for bad in ("on", "true", True, False, None, "", "Mechanical", "mechanical,full"):
            with self.assertRaisesRegex(ValueError, "ai_editing", msg=repr(bad)):
                generate.ai_editing_mode({"ai_editing": bad})
            with self.assertRaisesRegex(ValueError, "ai_editing", msg=repr(bad)):
                generate.service_overrides({"ai_editing": bad})

    def test_every_tool_host_reads_the_state(self):
        with tempfile.TemporaryDirectory() as tmp:
            for state, expected in ((None, "off"), ("off", "off"), ("mechanical", "mechanical"), ("full", "full")):
                out = self.generated(tmp, state)
                # The two services that assemble AI tools (ai_tools::tools_for).
                for svc in ("agent_harness_service", "document_storage_service"):
                    self.assertEqual(self.env(out / f"{svc}.env")["AI_EDITING_MODE"], expected, (state, svc))

    def test_the_worker_serves_model_routes_only_in_full(self):
        with tempfile.TemporaryDirectory() as tmp:
            for state, routes in ((None, "off"), ("off", "off"), ("mechanical", "off"), ("full", "on")):
                worker = self.env(self.generated(tmp, state) / "ai_editing_worker.env")
                self.assertEqual(worker["AI_EDITING_LLM_ROUTES"], routes, state)

    def test_the_worker_env_holds_provider_keys_only_in_full(self):
        with tempfile.TemporaryDirectory() as tmp:
            for state in (None, "off", "mechanical"):
                out = self.generated(tmp, state)
                worker = self.env(out / "ai_editing_worker.env")
                self.assertEqual(sorted(worker), ["AI_EDITING_LLM_ROUTES", "SYNC_WS_BASE"], state)
                text = (out / "ai_editing_worker.env").read_text()
                self.assertNotIn("API_KEY", text, state)
                self.assertNotIn("sm:", text.split("\n", 2)[2], state)
                coverage = json.loads((out / "coverage.json").read_text())["services"]["ai_editing_worker"]
                self.assertEqual(coverage["secret_refs"], [], state)
            worker = self.env(self.generated(tmp, "full") / "ai_editing_worker.env")
            for key in self.PROVIDER_KEYS:
                self.assertTrue(worker[key].startswith("sm:"), key)

    def test_no_key_is_required_of_the_worker_outside_full(self):
        for state in ("off", "mechanical"):
            wanted = generate.node_service_vars("ai_editing_worker", {"ai_editing": state})
            self.assertEqual(wanted, ["AI_EDITING_LLM_ROUTES", "SYNC_WS_BASE"], state)
        self.assertEqual(
            generate.node_service_vars("ai_editing_worker", {"ai_editing": "full"}),
            ["AI_EDITING_LLM_ROUTES", "SYNC_WS_BASE", *self.PROVIDER_KEYS],
        )
        # Other containers are untouched by the setting.
        self.assertEqual(
            generate.node_service_vars("sync_service", {"ai_editing": "full"}),
            generate.NODE_SERVICES["sync_service"],
        )

    def test_the_worker_joins_the_sync_service_the_settings_name(self):
        local = generate.service_overrides({})["ai_editing_worker"]
        self.assertEqual(local["SYNC_WS_BASE"], "ws://sync-service:8787")
        deployed = generate.service_overrides({"sync_service_url": "https://sync.example.test"})["ai_editing_worker"]
        self.assertEqual(deployed["SYNC_WS_BASE"], "wss://sync.example.test")

    def test_the_other_services_keep_their_provider_keys_in_every_state(self):
        # The setting moves no key but the worker's.
        with tempfile.TemporaryDirectory() as tmp:
            holders = {}
            for state in ("off", "mechanical", "full"):
                out = self.generated(tmp, state)
                holders[state] = sorted(
                    path.name for path in out.glob("*.env") if "ANTHROPIC_API_KEY=" in path.read_text()
                )
            self.assertEqual(holders["off"], holders["mechanical"])
            self.assertNotIn("ai_editing_worker.env", holders["off"])
            self.assertEqual(sorted(holders["off"] + ["ai_editing_worker.env"]), holders["full"])


class WorkerIsNeverPublic(unittest.TestCase):
    """In every state only the harness reaches the worker, on the internal network."""

    INFRA = pathlib.Path(__file__).parent.parent

    def test_the_edge_answers_404_for_the_worker_path_and_names_no_worker_upstream(self):
        caddy = (self.INFRA / "Caddyfile").read_text()
        rules = [line.strip() for line in caddy.splitlines() if not line.strip().startswith("#")]
        self.assertIn("@ai_editing path /ai-editing /ai-editing/*", rules)
        self.assertIn("rewrite @ai_editing /__blocked", rules)
        blocked = rules.index("handle /__blocked {")
        self.assertEqual(rules[blocked + 1], "respond 404")
        # No rule proxies to the worker under any name or its port.
        for rule in rules:
            for name in ("ai-editing-worker", "ai_editing_worker", "AI_EDITING", ":8933"):
                self.assertNotIn(name, rule)

    def test_the_worker_publishes_no_port_and_runs_only_under_its_profile(self):
        compose = (self.INFRA / "compose.yml").read_text().splitlines()
        start = compose.index("  ai_editing_worker:")
        end = next(i for i in range(start + 1, len(compose)) if compose[i].strip() and not compose[i].startswith("    "))
        service = [line.strip() for line in compose[start + 1 : end] if not line.strip().startswith("#")]
        self.assertIn("profiles: [ai-editing]", service)
        self.assertFalse([line for line in service if line.startswith(("ports:", "expose:"))], service)
        self.assertIn("internal: { aliases: [ai-editing-worker] }", service)

    def test_setup_host_allows_the_profile_only_in_the_mechanical_state(self):
        script = (self.INFRA / "setup-host.sh").read_text()
        self.assertIn(
            'full) die "settings ai_editing must not be full: the worker\'s model routes spend provider keys with no credit check" ;;',
            script,
        )
        self.assertIn('[ "$AI_EDITING" = mechanical ] \\\n      || die "COMPOSE_PROFILES must not enable ai-editing unless', script)
        self.assertIn("*,\\**) die \"COMPOSE_PROFILES must not enable ai-editing\" ;;", script)
        self.assertIn("grep -qx 'AI_EDITING_LLM_ROUTES=off' \"$WORKER_ENV\"", script)
        self.assertIn("! grep -q 'API_KEY' \"$WORKER_ENV\"", script)


PUBLISHED = {
    "enabled": True,
    "email_from": "apps@amalgament.com",
    "deployment": "pa-test-1",
    "account_id": ACCOUNT_ID,
    "zone_id": "fedcba9876543210" * 2,
    "routes_namespace_id": "00112233445566778899aabbccddeeff",
    "turnstile_site_key": "0x4AAAAAAAtestkey",
    "cname_target": "sites.amalgament.com",
    "protected_suffixes": ["amalgament.com"],
}
DOMAIN_VARS = (
    "CUSTOMER_DOMAINS_CLOUDFLARE_TOKEN", "CUSTOMER_DOMAINS_ACCOUNT_ID", "CUSTOMER_DOMAINS_ZONE_ID",
    "CUSTOMER_DOMAINS_ROUTES_NAMESPACE_ID", "CUSTOMER_DOMAINS_TURNSTILE_SITE_KEY",
    "CUSTOMER_DOMAINS_CNAME_TARGET", "CUSTOMER_DOMAINS_PROTECTED_SUFFIXES", "PUBLISHED_APPS_DEPLOYMENT",
)
PUBLISHING_VARS = DOMAIN_VARS + (
    "PUBLISHED_APPS_BRIDGE_SECRET", "PUBLISHED_APPS_EMAIL_FROM", "PUBLISHED_APPS_ENABLED",
)


class SiteCaptureSettings(unittest.TestCase):
    def generated(self, block) -> dict[str, str]:
        settings = json.loads(EXAMPLE.read_text())
        self.assertNotIn("site_capture", settings, "the example leaves the block out")
        if block is not None:
            settings["site_capture"] = block
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)
            return env_files(pathlib.Path(tmp))

    def test_off_by_default_writes_nothing(self):
        files = self.generated(None)
        for var in ("BROWSER_RUN_ACCOUNT_ID", "BROWSER_RUN_API_TOKEN"):
            self.assertEqual(holders(files, var), [], var)
        self.assertEqual(self.generated({"enabled": False}), files)

    def test_on_reaches_the_harness_only_with_the_token_as_a_reference(self):
        absent = self.generated(None)
        files = self.generated({"enabled": True, "account_id": ACCOUNT_ID})
        for var in ("BROWSER_RUN_ACCOUNT_ID", "BROWSER_RUN_API_TOKEN"):
            self.assertEqual(holders(files, var), ["agent_harness_service.env"], var)
        harness = files["agent_harness_service.env"]
        self.assertIn("\nBROWSER_RUN_API_TOKEN=sm:amalgament/prod/browser-run-api-token\n", harness)
        self.assertIn(f"\nBROWSER_RUN_ACCOUNT_ID={ACCOUNT_ID}\n", harness)
        changed = sorted(name for name in files if files[name] != absent[name])
        self.assertEqual(changed, ["agent_harness_service.env"])

    def test_a_bad_block_fails_generation(self):
        for block in ({"enabled": True}, {"enabled": True, "account_id": "nope"}, {"enabled": "yes"},
                      {"enabled": True, "account_id": ACCOUNT_ID, "token": "x"}):
            with self.subTest(block=block), self.assertRaises(ValueError):
                generate.site_capture_settings({"site_capture": block})


class PublishedAppsSettings(unittest.TestCase):
    def generated(self, published) -> dict[str, str]:
        settings = json.loads(EXAMPLE.read_text())
        self.assertNotIn("published_apps", settings, "the example leaves the block out")
        if published is not None:
            settings["published_apps"] = published
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)
            return env_files(pathlib.Path(tmp))

    def test_off_by_default_writes_nothing(self):
        files = self.generated(None)
        for var in PUBLISHING_VARS:
            self.assertEqual(holders(files, var), [], var)
        # Off is the same as absent, whatever else the block holds.
        self.assertEqual(self.generated({"enabled": False}), files)
        self.assertEqual(self.generated({**PUBLISHED, "enabled": False}), files)

    def test_on_reaches_document_storage_and_the_harness_only(self):
        absent = self.generated(None)
        files = self.generated(PUBLISHED)
        for var in DOMAIN_VARS:
            self.assertEqual(
                holders(files, var), ["agent_harness_service.env", "document_storage_service.env"], var)
        for var in ("PUBLISHED_APPS_BRIDGE_SECRET", "PUBLISHED_APPS_EMAIL_FROM"):
            self.assertEqual(holders(files, var), ["document_storage_service.env"], var)
        self.assertEqual(holders(files, "PUBLISHED_APPS_ENABLED"), ["agent_harness_service.env"])
        dss = files["document_storage_service.env"]
        harness = files["agent_harness_service.env"]
        # Secrets are references `render` resolves on the host, never literals.
        self.assertIn("\nPUBLISHED_APPS_BRIDGE_SECRET=sm:amalgament/prod/published-apps-bridge-secret\n", dss)
        for text in (dss, harness):
            self.assertIn(
                "\nCUSTOMER_DOMAINS_CLOUDFLARE_TOKEN=sm:amalgament/prod/customer-domains-cloudflare-token\n", text)
            self.assertIn("\nCUSTOMER_DOMAINS_PROTECTED_SUFFIXES=amalgament.com\n", text)
            self.assertIn("\nCUSTOMER_DOMAINS_TURNSTILE_SITE_KEY=0x4AAAAAAAtestkey\n", text)
        self.assertIn("\nPUBLISHED_APPS_EMAIL_FROM=apps@amalgament.com\n", dss)
        self.assertIn("\nPUBLISHED_APPS_ENABLED=true\n", harness)
        changed = sorted(name for name in files if files[name] != absent[name])
        self.assertEqual(changed, ["agent_harness_service.env", "document_storage_service.env"])

    def test_both_secrets_are_declared_off_until_the_setting(self):
        secrets = {s["name"]: s for s in json.loads(generate.SECRETS_JSON.read_text())["secrets"]}
        for sid, readers in (
            ("published-apps-bridge-secret", ["document_storage_service"]),
            ("customer-domains-cloudflare-token", ["agent_harness_service", "document_storage_service"]),
        ):
            self.assertEqual(sorted(secrets[sid]["read_by"]), readers, sid)
            self.assertEqual(secrets[sid]["unused_unless_setting"], "published_apps.enabled", sid)

    def test_a_variable_without_the_setting_fails_generation(self):
        env = {"PUBLISHED_APPS_ENABLED": "true"}
        self.assertTrue(generate.settings_switch_failures({}, "agent_harness_service", env))
        self.assertFalse(generate.settings_switch_failures(
            {"app_origin": "https://console.amalgament.com", "sender_base_address": "amalgament.com",
             "published_apps": PUBLISHED}, "agent_harness_service", env))

    def test_bad_blocks_are_refused(self):
        base = {"app_origin": "https://console.amalgament.com", "sender_base_address": "amalgament.com"}
        for message, block in (
            ("published_apps must be an object", "on"),
            ("unknown keys", {**PUBLISHED, "domain": "x"}),
            ("published_apps.enabled", {"enabled": "true"}),
            ("published_apps.zone_id is required", {k: v for k, v in PUBLISHED.items() if k != "zone_id"}),
            ("published_apps.email_from", {**PUBLISHED, "email_from": "apps@elsewhere.com"}),
            ("published_apps.deployment", {**PUBLISHED, "deployment": "Has Spaces"}),
            ("published_apps.account_id", {**PUBLISHED, "account_id": "short"}),
            ("published_apps.routes_namespace_id", {**PUBLISHED, "routes_namespace_id": "Z" * 32}),
            ("published_apps.turnstile_site_key", {**PUBLISHED, "turnstile_site_key": "secret"}),
            ("published_apps.cname_target", {**PUBLISHED, "cname_target": "https://sites.amalgament.com"}),
            ("published_apps.protected_suffixes", {**PUBLISHED, "protected_suffixes": []}),
            ("cover the app origin", {**PUBLISHED, "protected_suffixes": ["example.com"]}),
        ):
            with self.assertRaisesRegex(ValueError, message):
                generate.service_overrides({**base, "published_apps": block})


class PublishedAppsBridgeAtTheEdge(unittest.TestCase):
    def test_the_bridge_path_reaches_document_storage_unprefixed(self):
        site = CADDYFILE.read_text()
        self.assertIn(
            "\thandle /published-apps/v1/bridge {\n\t\treverse_proxy document_storage_service:8080\n\t}\n", site)
        self.assertFalse(blocked_at_the_edge("/published-apps/v1/bridge"))


# ── The edge ────────────────────────────────────────────────────────────────
CADDYFILE = generate.HERE.parent / "Caddyfile"


def blocked_at_the_edge(path: str) -> bool:
    """Whether the Caddyfile rewrites `path` to /__blocked.

    A reading of the file, not Caddy. It knows `@name path ...` on one line,
    and a `@name { path ...; not path ...; not path_regexp ... }` block. A
    pattern is exact, ends in `*` (a prefix), starts with `*` (a suffix) or
    both (contained), compared without case as Caddy compares them.
    edge_check.py asks a real Caddy the same questions.
    """
    text = CADDYFILE.read_text()
    blocked = set(re.findall(r"^\s*rewrite (@\w+) /__blocked$", text, re.M))
    matchers = {name: [("path", patterns)] for name, patterns in re.findall(r"^\s*(@\w+) path (.+)$", text, re.M)}
    for name, body in re.findall(r"^\t(@\w+) \{\n(.*?)^\t\}", text, re.M | re.S):
        matchers[name] = [tuple(line.strip().split(" ", 1)) for line in body.splitlines() if line.strip()]

    def path_matches(patterns: str) -> bool:
        got = path.lower()
        for pattern in patterns.split():
            want = pattern.lower()
            assert "*" not in want[1:-1], f"unsupported pattern {pattern}"
            if want.startswith("*") and want.endswith("*"):
                hit = want[1:-1] in got
            elif want.startswith("*"):
                hit = got.endswith(want[1:])
            elif want.endswith("*"):
                hit = got.startswith(want[:-1])
            else:
                hit = got == want
            if hit:
                return True
        return False

    for name in blocked:
        verdict = True
        for kind, argument in matchers[name]:
            if kind == "path":
                verdict &= path_matches(argument)
            elif kind == "not" and argument.startswith("path "):
                verdict &= not path_matches(argument[len("path "):])
            elif kind == "not" and argument.startswith("path_regexp "):
                verdict &= re.search(argument[len("path_regexp "):], path) is None
            else:
                raise AssertionError(f"{name}: unsupported matcher line {kind} {argument}")
        if verdict:
            return True
    return False


def public_forms(route: str) -> list[str]:
    """The public paths that reach one authentication service route: the edge
    strips one /auth, and the service mounts every route at / and at /auth."""
    return ["/auth" + route, "/auth/auth" + route]


class UpstreamBillingRoutesNotServed(unittest.TestCase):
    KEPT = {"/ai-billing/summary", "/ai-billing/plans"}

    def billing_routes(self) -> set[str]:
        source = (generate.REPO / "crates/ai_billing/src/inbound/axum_router.rs").read_text()
        routes = set(re.findall(r'"(/ai-billing/[^"]*)"', source))
        self.assertIn("/ai-billing/credits/purchase", routes)
        return routes

    def test_every_upstream_billing_route_is_blocked_or_kept_on_purpose(self):
        blocked = self.billing_routes() - self.KEPT
        self.assertEqual(blocked, {
            "/ai-billing/credits/checkout", "/ai-billing/credits/purchase",
            "/ai-billing/auto-reload", "/ai-billing/overage",
        }, "a new upstream billing route must be blocked at the edge or added to KEPT")
        for route in blocked:
            for path in public_forms(route) + public_forms(route + "/"):
                self.assertTrue(blocked_at_the_edge(path), path)

    def test_referral_routes_are_blocked(self):
        api = (generate.REPO / "services/authentication_service/src/api.rs").read_text()
        self.assertIn('"/referral"', api)
        for route in ("/referral/send", "/referral/code", "/referral"):
            for path in public_forms(route):
                self.assertTrue(blocked_at_the_edge(path), path)

    def test_team_computer_routes_are_blocked(self):
        router = (generate.REPO / "crates/hosted_runtimes/src/inbound/axum_router.rs").read_text()
        routes = set(re.findall(r'"(/team/[^"]*)"', router))
        self.assertIn("/team/computers", routes)
        self.assertIn("/team/computers/offers", routes)
        self.assertGreaterEqual(len(routes), 8)
        for route in routes:
            self.assertTrue(route.startswith("/team/computers"), "a team computer route outside the blocked prefix")
            for path in public_forms(route.replace("{computer_id}", "0b1c")):
                self.assertTrue(blocked_at_the_edge(path), path)
        for path in ("/auth/team/computer", "/auth/team/computers-x", "/auth/team/0b1c/members", "/auth/team"):
            self.assertFalse(blocked_at_the_edge(path), path)

    def test_our_own_routes_are_still_served(self):
        for path in [
            *public_forms("/ai-billing/summary"), *public_forms("/ai-billing/plans"),
            "/auth/ai/skipped", "/auth/amalgament/launch", "/auth/amalgament/mcp/start",
            "/amalgament/launch", "/amalgament/session", "/amalgament/teams/t/summary",
            *public_forms("/webhooks/user"), *public_forms("/webhooks/user/delete"),
            *public_forms("/webhooks/user/jwt"), *public_forms("/webhooks/user/name"),
            "/auth/webhooks/user/stripes",
            "/auth/user/me", "/auth/team/invite", "/auth/referrals", "/auth/ai-billing/credits-summary",
            "/app/referral/x",
        ]:
            self.assertFalse(blocked_at_the_edge(path), path)

    def test_the_system_status_broadcast_is_not_served(self):
        router = (generate.REPO / "crates/system_status/src/inbound/axum_router.rs").read_text()
        api = (generate.REPO / "services/authentication_service/src/api.rs").read_text()
        self.assertIn('"/system-status"', api)
        self.assertIn('"/history"', router)
        for route in ("/system-status", "/system-status/", "/system-status/history"):
            for path in public_forms(route):
                self.assertTrue(blocked_at_the_edge(path), path)
        self.assertFalse(blocked_at_the_edge("/auth/system-statuses"))

    def test_staff_invite_links_are_blocked_and_the_public_invite_routes_are_not(self):
        router = (generate.REPO / "crates/gtm_invite/src/inbound/axum_router.rs").read_text()
        routes = set(re.findall(r'"(/[a-z]+(?:/\{[a-z]+\})?)",?\s', router))
        self.assertEqual(routes, {"/public/{token}", "/links", "/links/{id}", "/redeem", "/offer"},
                         "a new invite route must be classed as staff or public")
        for route in ("/gtm-invite/links", "/gtm-invite/links/", "/gtm-invite/links/0b1c"):
            for path in public_forms(route):
                self.assertTrue(blocked_at_the_edge(path), path)
        for route in ("/gtm-invite/public/tok", "/gtm-invite/redeem", "/gtm-invite/offer", "/gtm-invite/linksx"):
            for path in public_forms(route):
                self.assertFalse(blocked_at_the_edge(path), path)

    def test_account_managers_are_blocked_behind_every_prefix(self):
        api = (generate.REPO / "services/document_storage_service/src/api.rs").read_text()
        self.assertIn('"/account-managers"', api)
        for path in [
            "/dss/account-managers", "/dss/account-managers/", "/dss/account-managers/0b1c",
            "/dss/account-managers/0b1c/response", "/dss/account-managers/0b1c/token",
            "/dss/dss/account-managers", "/dss/v1/account-managers/0b1c", "/dss/dss/v2/account-managers",
            "/account-managers", "/account-managers/0b1c", "/auth/account-managers", "/DSS/Account-Managers/x",
        ]:
            self.assertTrue(blocked_at_the_edge(path), path)
        for path in ["/dss/account-managersx", "/dss/account-manager", "/dss/documents/0b1c",
                     "/app/settings/account-managers", "/app/account-managers/x"]:
            self.assertFalse(blocked_at_the_edge(path), path)

    def test_staff_ai_cost_pages_are_blocked_behind_every_prefix(self):
        router = (generate.REPO / "crates/ai_usage/src/inbound/axum_router.rs").read_text()
        routes = set(re.findall(r'route\("(/ai-cost/[a-z]+)"', router))
        self.assertEqual(routes, {"/ai-cost/usage", "/ai-cost/pricing"})
        for route in sorted(routes) + ["/ai-cost", "/ai-cost/"]:
            for prefix in ("/cognition", "/agent-harness", "/agent-harness/cognition", "", "/auth"):
                self.assertTrue(blocked_at_the_edge(prefix + route), prefix + route)
        for path in ["/cognition/ai-costs/usage", "/cognition/chat", "/app/ai-cost/usage"]:
            self.assertFalse(blocked_at_the_edge(path), path)

    def test_the_reader_knows_the_internal_block_too(self):
        self.assertTrue(blocked_at_the_edge("/auth/internal/amalgament/credits/check"))
        self.assertTrue(blocked_at_the_edge("/dss/internal/documents/0b1c/other"))
        self.assertFalse(blocked_at_the_edge("/dss/internal/documents/0b1c/snapshot"))

    def test_the_stripe_webhook_is_not_served(self):
        webhooks = (generate.REPO / "services/authentication_service/src/api/webhooks/user.rs").read_text()
        api = (generate.REPO / "services/authentication_service/src/api.rs").read_text()
        # The path is /webhooks + /user + /stripe; if the route is renamed
        # the edge rule has to follow.
        self.assertIn('"/webhooks"', api)
        self.assertIn('"/stripe"', webhooks)
        for path in public_forms("/webhooks/user/stripe") + public_forms("/webhooks/user/stripe/"):
            self.assertTrue(blocked_at_the_edge(path), path)

    def test_the_reader_agrees_with_rules_already_in_production(self):
        self.assertTrue(blocked_at_the_edge("/auth/login/password"))
        self.assertTrue(blocked_at_the_edge("/ai-editing/x"))
        self.assertFalse(blocked_at_the_edge("/auth/login/sso"))

    def test_direct_sign_in_is_blocked_in_both_public_forms(self):
        for route in ("/login/password", "/login/passwordless", "/login/passwordless/code", "/login/apple"):
            for path in public_forms(route):
                self.assertTrue(blocked_at_the_edge(path), path)
        self.assertFalse(blocked_at_the_edge("/auth/auth/login/sso"))


class SignatureSecretsMustBeRandom(unittest.TestCase):
    """setup-host.sh stops when a secret marked placeholder random holds a
    known word (generate.py check-random)."""

    RANDOM_32_BYTES = "9f2c4e7a1b3d5f60718293a4b5c6d7e8f9a0b1c2d3e4f5061728394a5b6c7d8e"

    def test_the_stripe_webhook_secret_is_on_the_list_read_from_secrets_json(self):
        self.assertEqual(generate.random_secret_names(), ["stripe-webhook-secret"])

    def test_the_placeholder_word_fails_and_a_32_byte_value_passes(self):
        names = generate.random_secret_names()
        self.assertEqual(generate.weak_random_secrets(names, lambda name: "disabled"), names)
        self.assertEqual(generate.weak_random_secrets(names, lambda name: self.RANDOM_32_BYTES), [])

    def test_empty_short_todo_and_unreadable_values_fail(self):
        names = ["stripe-webhook-secret"]
        for value in ("", "TODO", " disabled\n", "disabled ", "short", "a" * 23, None):
            self.assertEqual(generate.weak_random_secrets(names, lambda name: value), names, repr(value))
        self.assertEqual(generate.weak_random_secrets(names, lambda name: "a" * 24), [])
        self.assertEqual(generate.weak_random_secrets(names, lambda name: "whsec_" + "A1b2" * 8), [])

    def test_the_rendered_file_holds_only_the_name_so_the_secret_itself_is_read(self):
        auth = example_envs()["authentication-service.env"]
        self.assertEqual(auth["STRIPE_WEBHOOK_SECRET_KEY"], "amalgament/prod/stripe-webhook-secret")
        # A check on the rendered value would pass on the name alone.
        self.assertFalse(generate.weak_secret_value(auth["STRIPE_WEBHOOK_SECRET_KEY"]))

    def test_setup_stops_on_a_weak_secret_before_anything_starts(self):
        setup = (generate.HERE.parent / "setup-host.sh").read_text()
        check = setup.index("check-random --settings")
        self.assertLess(setup.index("render --in"), check)
        self.assertLess(check, setup.index('"${COMPOSE[@]}" up -d postgres'))
        self.assertRegex(setup[check:check + 200], r"\|\| die ")

    def test_names_only_are_printed(self):
        err, out = io.StringIO(), io.StringIO()
        original = generate.subprocess.run

        class Result:
            returncode, stdout = 0, "disabled\n"

        generate.subprocess.run = lambda *a, **k: Result()
        try:
            with contextlib.redirect_stderr(err), contextlib.redirect_stdout(out):
                self.assertEqual(generate.check_random({"secret_prefix": "p/"}, "us-east-2"), 1)
            Result.stdout = self.RANDOM_32_BYTES + "\n"
            with contextlib.redirect_stderr(err), contextlib.redirect_stdout(out):
                self.assertEqual(generate.check_random({"secret_prefix": "p/"}, "us-east-2"), 0)
        finally:
            generate.subprocess.run = original
        self.assertIn("p/stripe-webhook-secret", err.getvalue())
        self.assertNotIn("disabled", err.getvalue() + out.getvalue())
        self.assertNotIn(self.RANDOM_32_BYTES, err.getvalue() + out.getvalue())


def caddy_sites() -> list[str]:
    """The Caddyfile's site blocks (not the global options block), as text."""
    text = CADDYFILE.read_text()
    sites = re.findall(r"^\{\$AMALGAMENT_\w+:[^}]+\} \{\n(.*?)^\}", text, re.M | re.S)
    assert len(sites) == 2, "the console site and the login site"
    return sites


def edge_keeps_header(site: str, header: str, path: str) -> bool:
    """Whether a site block forwards `header` on `path`, reading its top-level
    `request_header [@matcher] -name` lines. A matcher is understood only as
    one line of `not path <exact>` or `not path_regexp <pattern>`. A reading of
    the file, not Caddy."""
    lines = re.findall(r"^\trequest_header (?:(@\w+) )?-(\S+)$", site, re.M)
    for matcher, name in lines:
        if name.lower() != header.lower():
            continue
        if not matcher:
            return False
        kind, pattern = re.search(rf"^\t{matcher} not (path|path_regexp) (\S+)$", site, re.M).groups()
        exempt = re.search(pattern, path) is not None if kind == "path_regexp" else path.lower() == pattern.lower()
        if not exempt:
            return False
    return True


class InternalHeadersStopAtTheEdge(unittest.TestCase):
    KEY_HEADERS = ["x-internal-auth-key", "x-document-storage-service-auth-key"]
    ACTING_HEADERS = [
        "x-internal-macro-user-id", "x-internal-macro-organization-id",
        "x-internal-fusionauth-user-id", "x-document-storage-service-user-id",
    ]
    SYNC_TO_STORAGE = [
        "/dss/internal/documents/0b1c/sync-content-updated",
        "/dss/internal/documents/0b1c/snapshot",
        "/dss/internal/documents/0b1c/interaction",
    ]
    SYNC_TO_LEXICAL = "/lexical/comment-only-change"
    PUBLIC = [
        "/auth/jwt/macro_api_token", "/auth/user/agent_setup", "/auth/auth/jwt/macro_api_token",
        "/auth/webhooks/user", "/dss/documents/0b1c", "/dss/internal/documents/0b1c/other",
        "/dss/internal/documents/a/b/snapshot", "/dss/internal/documents/0b1c/snapshot/x",
        "/x/dss/internal/documents/0b1c/snapshot", "/lexical/comment-only-change/x", "/lexical/other",
        "/agent-harness/sessions", "/cognition/x", "/scheduled-action/x", "/mcp", "/preview/x",
        "/email/x", "/calendar/x", "/contacts/x", "/notification/x", "/connection-gateway/x",
        "/sync/x", "/websocket", "/static-file/x", "/image-proxy/x", "/unfurl/x", "/amalgament/launch",
        "/app/", "/__blocked", "/",
    ]

    def test_the_header_names_are_the_ones_the_services_read(self):
        source = (generate.REPO / "crates/macro_authorization/src/inbound/axum/internal.rs").read_text()
        names = set(re.findall(r'_HEADER: &str = "([^"]+)"', source))
        self.assertEqual(names, set(self.KEY_HEADERS + self.ACTING_HEADERS),
                         "a new internal header must be removed at the edge too")

    def test_every_internal_header_is_removed_on_public_routes_of_both_sites(self):
        for site in caddy_sites():
            for header in self.KEY_HEADERS + self.ACTING_HEADERS:
                self.assertRegex(site, rf"(?m)^\trequest_header (@\w+ )?-{header}$")
                for path in self.PUBLIC:
                    self.assertFalse(edge_keeps_header(site, header, path), f"{header} on {path}")

    def test_the_sync_worker_keeps_exactly_the_key_header_it_sends(self):
        console, login = caddy_sites()
        for path in self.SYNC_TO_STORAGE:
            self.assertTrue(edge_keeps_header(console, "x-document-storage-service-auth-key", path), path)
            self.assertFalse(edge_keeps_header(console, "x-internal-auth-key", path), path)
        self.assertTrue(edge_keeps_header(console, "x-internal-auth-key", self.SYNC_TO_LEXICAL))
        self.assertFalse(edge_keeps_header(console, "x-document-storage-service-auth-key", self.SYNC_TO_LEXICAL))
        # No route keeps a header that names the user to act as.
        for header in self.ACTING_HEADERS:
            for path in self.SYNC_TO_STORAGE + [self.SYNC_TO_LEXICAL]:
                self.assertFalse(edge_keeps_header(console, header, path), f"{header} on {path}")
        # The login site keeps nothing.
        for header in self.KEY_HEADERS:
            for path in self.SYNC_TO_STORAGE + [self.SYNC_TO_LEXICAL]:
                self.assertFalse(edge_keeps_header(login, header, path))

    def test_the_exceptions_are_the_routes_the_sync_worker_calls(self):
        worker = generate.REPO / "services/sync-service/src/outbound"
        storage = (worker / "dss_internal.rs").read_text()
        self.assertEqual(
            sorted(re.findall(r'"\{\}/internal/documents/\{[^}]*\}/([a-z-]+)"', storage)),
            ["interaction", "snapshot", "sync-content-updated"])
        self.assertEqual(set(re.findall(r"\.set\(\s*(\w+_HEADER_KEY)", storage)),
                         {"MACRO_DOCUMENT_STORAGE_SERVICE_AUTH_HEADER_KEY"})
        lexical = (worker / "lexical_service.rs").read_text()
        self.assertEqual(re.findall(r'"\{\}(/[a-z-]+)"', lexical), ["/comment-only-change"])
        self.assertIn("MACRO_INTERNAL_AUTH_KEY_HEADER_KEY", lexical)
        # The same three routes are the only /internal/ paths the edge serves.
        console = caddy_sites()[0]
        self.assertEqual(len(set(re.findall(r"path_regexp (\S+)", console))), 1)

    def test_the_deletions_sit_at_the_top_of_the_site_not_inside_a_handle(self):
        for site in caddy_sites():
            for header in self.KEY_HEADERS + self.ACTING_HEADERS:
                self.assertEqual(len(re.findall(rf"request_header .*-{header}$", site, re.M)),
                                 len(re.findall(rf"^\trequest_header .*-{header}$", site, re.M)))


class SandboxEgressSite(unittest.TestCase):
    """settings `egress_host`: off by default; on, a site of its own on an
    address of its own that routes only the egress paths."""

    INFRA = pathlib.Path(__file__).parent.parent
    ON = {
        "egress_host": "egress.example.test",
        "egress_private_address": "10.20.0.11",
        "app_private_address": "10.20.0.10",
    }
    # The egress listener's routes that take a session token
    # (crates/agent_egress/src/inbound/axum_router.rs, internal_mcp.rs).
    EGRESS_MATCHER = "@egress {"
    EGRESS_PATHS = "path /mcp/* /mcp-custom/* /mcp-macro /mcp-preview /git/*"
    UNCLEAN = "not vars_regexp {http.request.uri} `^[^?]*(\\.\\.|//|%(?i:2f|2e|5c))`"

    def settings(self, **extra) -> dict:
        return dict(json.loads(EXAMPLE.read_text()), **extra)

    def harness_env(self, st: dict) -> str:
        with tempfile.TemporaryDirectory() as out:
            self.assertEqual(run(st, pathlib.Path(out)), 0)
            return (pathlib.Path(out) / "agent_harness_service.env").read_text()

    def test_off_by_default_and_in_the_example(self):
        self.assertIsNone(generate.egress_settings({}))
        self.assertIsNone(generate.egress_settings({"egress_host": ""}))
        self.assertEqual(json.loads(EXAMPLE.read_text())["egress_host"], "")
        self.assertIsNone(generate.egress_settings(self.settings()))
        # Leftover addresses alone turn nothing on.
        self.assertIsNone(generate.egress_settings(self.settings(egress_private_address="10.20.0.11")))
        self.assertIn("\nEXTERNAL_EGRESS_BASE_URL=http://agent-harness-service:8102\n", self.harness_env(self.settings()))

    def test_on_gives_compose_its_values_and_runtimes_the_public_origin(self):
        st = self.settings(**self.ON)
        self.assertEqual(generate.egress_settings(st), {
            "AMALGAMENT_EGRESS_SITE": "egress.example.test",
            "AMALGAMENT_EGRESS_ADDRESS": "10.20.0.11",
            "AMALGAMENT_APP_ADDRESS": "10.20.0.10",
        })
        env = self.harness_env(st)
        self.assertIn("\nEXTERNAL_EGRESS_BASE_URL=https://egress.example.test\n", env)
        # The in-network egress address the harness itself dials is unchanged.
        self.assertIn("\nOVERRIDE_AGENT_HARNESS_EGRESS_URL=http://agent-harness-service:8102\n", env)

    def test_refuses_a_name_the_workspace_or_platform_serves(self):
        base = self.settings(**self.ON)
        for host in ("console.amalgament.com", "login.amalgament.com", "account.amalgament.com",
                     "x.preview.amalgament.invalid", "preview.amalgament.invalid"):
            with self.assertRaises(ValueError, msg=host):
                generate.egress_settings(dict(base, egress_host=host))
        st = dict(base, app_origin="https://app.example.test", egress_host="app.example.test")
        with self.assertRaisesRegex(ValueError, "already serves"):
            generate.egress_settings(st)
        with tempfile.TemporaryDirectory() as out, self.assertRaises(ValueError):
            run(st, pathlib.Path(out))

    def test_refuses_a_malformed_name(self):
        for host in ("Egress.example.test", "https://egress.example.test", "egress.example.test:443",
                     "*.example.test", "egress", "egress.example.test.", " egress.example.test", 7, None, True):
            with self.assertRaises(ValueError, msg=repr(host)):
                generate.egress_settings(dict(self.settings(**self.ON), egress_host=host))

    def test_refuses_missing_shared_or_public_addresses(self):
        cases = [
            {"egress_private_address": ""},
            {"app_private_address": None},
            {"egress_private_address": "10.20.0.10"},
            {"egress_private_address": "3.14.15.92"},
            {"app_private_address": "127.0.0.1"},
            {"egress_private_address": "0.0.0.0"},
            {"egress_private_address": "169.254.169.254"},
            {"egress_private_address": "10.20.0.11/32"},
            {"egress_private_address": "fd00::1"},
        ]
        for change in cases:
            with self.assertRaises(ValueError, msg=change):
                generate.egress_settings(self.settings(**dict(self.ON, **change)))

    def test_the_cli_prints_nothing_when_off_and_fails_on_a_bad_setting(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "settings.json"
            for st, code, lines in (
                (self.settings(), 0, []),
                (self.settings(**self.ON), 0, ["AMALGAMENT_EGRESS_SITE=egress.example.test",
                                                "AMALGAMENT_EGRESS_ADDRESS=10.20.0.11",
                                                "AMALGAMENT_APP_ADDRESS=10.20.0.10"]),
                (self.settings(**dict(self.ON, egress_host="console.amalgament.com")), 1, []),
            ):
                path.write_text(json.dumps(st))
                res = generate.subprocess.run([sys.executable, "-I", str(generate.HERE / "generate.py"), "egress",
                                               "--settings", str(path)], capture_output=True, text=True)
                self.assertEqual((res.returncode, res.stdout.splitlines()), (code, lines), res.stderr)

    def test_the_site_exists_only_through_the_override(self):
        caddy = (self.INFRA / "Caddyfile").read_text()
        self.assertIn("\nimport /etc/caddy/sites/*.Caddyfile\n", caddy)
        self.assertNotIn("8102", caddy)
        self.assertNotIn("/etc/caddy/sites", (self.INFRA / "compose.yml").read_text())
        override = (self.INFRA / "compose.egress.yml").read_text()
        self.assertIn("- ./egress.Caddyfile:/etc/caddy/sites/egress.Caddyfile:ro", override)
        script = (self.INFRA / "setup-host.sh").read_text()
        self.assertIn('[ -z "$AMALGAMENT_EGRESS_SITE" ] || COMPOSE+=(-f "$HERE/compose.egress.yml")', script)

    def test_the_override_publishes_every_port_on_a_named_address(self):
        override = (self.INFRA / "compose.egress.yml").read_text()
        self.assertIn("ports: !override", override)
        ports = re.findall(r'^      - "([^"]+)"$', override, re.M)
        self.assertEqual(ports, [
            "${AMALGAMENT_APP_ADDRESS:?}:80:80",
            "${AMALGAMENT_APP_ADDRESS:?}:443:443",
            "${AMALGAMENT_APP_ADDRESS:?}:443:443/udp",
            "${AMALGAMENT_EGRESS_ADDRESS:?}:443:8443",
        ])

    def test_the_egress_site_routes_only_the_egress_paths_to_the_listener(self):
        site = (self.INFRA / "egress.Caddyfile").read_text()
        rules = [line.strip() for line in site.splitlines() if line.strip() and not line.strip().startswith("#")]
        self.assertEqual(rules[0], "https://{$AMALGAMENT_EGRESS_SITE}:8443 {")
        self.assertEqual(re.findall(r"reverse_proxy (\S+)", site), ["agent-harness-service:8102"] * 2)
        self.assertEqual([r for r in rules if r.startswith("@")], [self.EGRESS_MATCHER, "@model {"])
        # The metered model route, exactly: POST /model/v1/messages and nothing else.
        model = rules[rules.index("@model {") + 1:rules.index("@model {") + 5]
        self.assertEqual(model, ["method POST", "path /model/v1/messages", self.UNCLEAN, "}"])
        egress = rules[rules.index("@egress {") + 1:rules.index("@egress {") + 4]
        self.assertEqual(egress, [self.EGRESS_PATHS, self.UNCLEAN, "}"])
        # The refusal pattern rejects exactly the unclean raw paths.
        pattern = re.compile(re.search(r"`([^`]+)`", self.UNCLEAN).group(1))
        for raw in ("/a/../b", "/mcp//x", "/mcp/%2Fx", "/mcp/%2e", "/mcp/%5c", "/mcp/%5C", "/x/%2E%2E"):
            self.assertTrue(pattern.search(raw), raw)
        for clean in ("/mcp/github", "/git/info/refs?service=git-upload-pack", "/model/v1/messages",
                      "/git/info/refs?x=a/../b//c%2f"):
            self.assertFalse(pattern.search(clean), clean)
        check = (generate.HERE / "edge_check.py").read_text()
        for probe in ("/anthropic/v1/x/../../../mcp/foo", "/git/info%2frefs", "/model/v1/x/../messages",
                      "/mcp/a%5Cb"):
            self.assertIn(f'"{probe}"', check, probe)
        self.assertEqual([r for r in rules if r.startswith("handle")],
                         ["handle @model {", "handle @egress {", "handle {"])
        self.assertEqual(rules[rules.index("handle {") + 1], "respond 404")
        for word in ("rewrite", "redir", "file_server", "root", "header_down", "trusted_proxies"):
            self.assertFalse([r for r in rules if r.startswith(word)], word)

    def test_the_egress_paths_are_the_listener_routes_that_take_a_token(self):
        router = (generate.REPO / "crates/agent_egress/src/inbound/axum_router.rs").read_text()
        routes = set(re.findall(r'\.route\(\s*"([^"]+)"', router))
        # Routes named by a constant, such as MODEL_MESSAGES_PATH.
        consts = dict(re.findall(r'pub const ([A-Z_]+): &str = "([^"]+)";', router))
        for name in re.findall(r'\.route\(\s*([A-Z_]+)\s*,', router):
            self.assertIn(name, consts, name)
            routes.add(consts[name])
        self.assertEqual(routes, {"/health", "/mcp/{slug}", "/mcp-custom/{key}", "/mcp-macro", "/mcp-preview",
                                  "/git/{*path}", "/model/v1/messages"},
                         "a new egress route needs a decision at the edge: add it to egress.Caddyfile and "
                         "edge_check.py, and keep /anthropic and /brain unrouted")
        check = (generate.HERE / "edge_check.py").read_text()
        self.assertIn('("POST", "/model/v1/messages")', check)
        self.assertIn('for method in ("GET", "PUT", "DELETE", "PATCH")', check)
        self.assertIn('"/agent-harness-egress/model/v1/messages"', check)
        internal = (generate.REPO / "services/agent_harness_service/src/internal_mcp.rs").read_text()
        self.assertIn('.nest_service("/mcp/internal", server)', internal)
        # /health answers without a token, so it is not in the matcher.
        self.assertNotIn("/health", self.EGRESS_PATHS)

    def test_the_unmetered_model_routes_are_never_routed(self):
        # The listener still serves an unmetered model gateway at /anthropic/*
        # and /brain/anthropic/*; the egress site must answer 404 for both.
        site = (self.INFRA / "egress.Caddyfile").read_text()
        rules = [line for line in site.splitlines() if not line.strip().startswith("#")]
        for rule in rules:
            for name in ("/anthropic", "/brain", "anthropic", "brain"):
                self.assertNotIn(name, rule)
        self.assertNotIn("anthropic", self.EGRESS_PATHS)
        self.assertNotIn("brain", self.EGRESS_PATHS)
        check = (generate.HERE / "edge_check.py").read_text()
        for path in ("/anthropic/v1/messages", "/brain/anthropic/v1/messages",
                     "/agent-harness-egress/anthropic/v1/messages"):
            self.assertIn(f'"{path}"', check, path)

    def test_the_egress_site_removes_every_internal_header_the_app_site_does(self):
        site = (self.INFRA / "egress.Caddyfile").read_text()
        removed = re.findall(r"^\trequest_header -(\S+)$", site, re.M)
        # Unconditional and at the top of the site, never under a matcher.
        self.assertEqual(len(removed), len(re.findall(r"request_header", site)))
        console = caddy_sites()[0]
        app_list = {name for _, name in re.findall(r"^\trequest_header (?:(@\w+) )?-(\S+)$", console, re.M)}
        self.assertTrue(app_list <= set(removed), app_list - set(removed))
        self.assertTrue(set(InternalHeadersStopAtTheEdge.KEY_HEADERS + InternalHeadersStopAtTheEdge.ACTING_HEADERS)
                        <= set(removed))
        for header in ("x-macro-user-api-key", "forwarded", "x-forwarded-*", "x-forwarded-for", "x-forwarded-host",
                       "x-forwarded-proto", "x-real-ip", "via", "x-client-ip", "x-cluster-client-ip",
                       "true-client-ip", "cf-connecting-ip", "cf-connecting-ipv6", "fastly-client-ip",
                       "x-original-forwarded-for", "x-proxyuser-ip"):
            self.assertIn(header, removed)
        # The edge check sends every one of them (and more of the X-Forwarded
        # family) and asserts none reaches the listener.
        check = (generate.HERE / "edge_check.py").read_text()
        for header in removed:
            if header not in ("x-forwarded-*",) and not header.startswith("x-internal") \
                    and not header.startswith("x-document-storage"):
                self.assertIn(f'"{header}"', check, header)
        for header in ("x-forwarded-port", "x-forwarded-server", "x-forwarded-prefix", "x-forwarded-ssl",
                       "x-forwarded-uri", "x-forwarded-client-ip"):
            self.assertIn(f'"{header}"', check, header)


class OtelExportOff(unittest.TestCase):
    """No collector runs on the host: every Rust service gets an empty OTLP
    endpoint (export off in macro_entrypoint) and an off trace filter."""

    def test_every_service_with_a_log_level_has_export_off(self):
        settings = json.loads(EXAMPLE.read_text())
        with tempfile.TemporaryDirectory() as tmp:
            out = pathlib.Path(tmp)
            self.assertEqual(run(settings, out), 0)
            checked = 0
            for path in sorted(out.glob("*.env")):
                lines = path.read_text().splitlines()
                if not any(line.startswith("RUST_LOG=") for line in lines):
                    continue
                checked += 1
                self.assertIn("OTEL_EXPORTER_OTLP_ENDPOINT=", lines, path.name)
                self.assertIn("OTEL_TRACE_FILTER=off", lines, path.name)
            self.assertGreater(checked, 5)

    def test_the_empty_endpoint_survives_quoting(self):
        self.assertEqual(generate.quote(""), "")
        self.assertEqual(generate.unquote(""), "")



class CustomConnectionsForAll(unittest.TestCase):
    """custom_connections.for_all lives in settings, so an install keeps it."""

    def generated(self, block) -> dict[str, str]:
        settings = json.loads(EXAMPLE.read_text())
        self.assertNotIn("custom_connections", settings, "the example leaves the block out")
        if block is not None:
            settings["custom_connections"] = block
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)
            return env_files(pathlib.Path(tmp))

    def test_off_by_default_writes_nothing(self):
        files = self.generated(None)
        self.assertEqual(holders(files, "CUSTOM_CONNECTIONS_FOR_ALL"), [])
        self.assertEqual(self.generated({"for_all": False}), files)

    def test_on_reaches_the_harness_only(self):
        absent = self.generated(None)
        files = self.generated({"for_all": True})
        self.assertEqual(holders(files, "CUSTOM_CONNECTIONS_FOR_ALL"), ["agent_harness_service.env"])
        self.assertIn("\nCUSTOM_CONNECTIONS_FOR_ALL=true\n", files["agent_harness_service.env"])
        changed = sorted(name for name in files if files[name] != absent[name])
        self.assertEqual(changed, ["agent_harness_service.env"])

    def test_a_bad_block_fails_generation(self):
        kms = {"kms": {"custom_connections": "alias/key"}}
        for st in ({**kms, "custom_connections": {"for_all": "yes"}},
                   {**kms, "custom_connections": {"for_all": True, "everyone": True}},
                   {**kms, "custom_connections": True},
                   # Without the sealing key the switch would do nothing.
                   {"custom_connections": {"for_all": True}}):
            with self.subTest(st=st), self.assertRaises(ValueError):
                generate.custom_connections_settings(st)

    def test_a_hand_set_switch_without_the_setting_fails(self):
        st = json.loads(EXAMPLE.read_text())
        env = {"CUSTOM_CONNECTIONS_FOR_ALL": "true"}
        self.assertTrue(generate.settings_switch_failures(st, "agent_harness_service", env))
        on = {**st, "custom_connections": {"for_all": True}}
        self.assertEqual(generate.settings_switch_failures(on, "agent_harness_service", env), [])
        self.assertTrue(generate.settings_switch_failures(on, "email_service", env))


class CheckSwitches(unittest.TestCase):
    """check-switches: what setup-host.sh runs after render."""

    def setUp(self):
        self.settings = json.loads(EXAMPLE.read_text())
        self.settings["custom_connections"] = {"for_all": True}
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = pathlib.Path(self.tmp.name)
        # The switch is a plain value, so the generated files stand in for
        # the rendered ones here.
        self.assertEqual(run(self.settings, self.dir), 0)

    def tearDown(self):
        self.tmp.cleanup()

    def failures(self):
        return generate.switch_check_failures(self.settings, generate.read_rendered(self.dir))

    def cli(self) -> int:
        settings = self.dir / "settings.json"
        settings.write_text(json.dumps(self.settings))
        argv = ["generate.py", "check-switches", "--settings", str(settings), "--in", str(self.dir)]
        with unittest.mock.patch.object(sys, "argv", argv), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as err:
            code = generate.main()
        self.stderr = err.getvalue()
        return code

    def test_a_complete_render_passes(self):
        self.assertEqual(self.failures(), [])
        self.assertEqual(self.cli(), 0)

    def test_unsubscribe_links_point_at_the_public_harness_route(self):
        # A prod-like render: the link base is the site's /agent-harness
        # route, which the edge strips before the harness, never the
        # in-network address.
        site = self.settings["app_origin"].rstrip("/")
        self.assertTrue(site.startswith("https://"))
        rendered = generate.read_rendered(self.dir)
        for svc in generate.UNSUBSCRIBE_LINK_SERVICES:
            base = rendered[svc]["AGENT_HARNESS_PUBLIC_URL"]
            self.assertEqual(base, site + "/agent-harness")
            self.assertNotEqual(base, rendered[svc]["OVERRIDE_AGENT_HARNESS_SERVICE_URL"])
            # What crm's issue() builds from it.
            self.assertTrue((base + "/unsubscribe/mun_x").startswith(site + "/agent-harness/unsubscribe/"))
        caddy = (pathlib.Path(generate.__file__).resolve().parent.parent / "Caddyfile").read_text()
        self.assertIn("handle_path /agent-harness/* {\n\t\treverse_proxy agent_harness_service:8080", caddy)

    def test_a_missing_or_plain_http_link_base_fails_the_install(self):
        for svc in generate.UNSUBSCRIBE_LINK_SERVICES:
            path = self.dir / f"{svc}.env"
            original = path.read_text()
            kept = [line for line in original.splitlines()
                    if not line.startswith("AGENT_HARNESS_PUBLIC_URL=")]
            path.write_text("\n".join(kept) + "\n")
            self.assertEqual(self.cli(), 1)
            self.assertIn(f"{svc}: AGENT_HARNESS_PUBLIC_URL must be an https address", self.stderr)
            path.write_text("\n".join(kept + ["AGENT_HARNESS_PUBLIC_URL=http://agent-harness-service:8080"]) + "\n")
            self.assertEqual(self.cli(), 1)
            self.assertIn("must be an https address", self.stderr)
            path.write_text(original)
        self.assertEqual(self.cli(), 0)

    def test_a_dropped_switch_fails_the_install(self):
        harness = self.dir / "agent_harness_service.env"
        kept = [line for line in harness.read_text().splitlines()
                if not line.startswith("CUSTOM_CONNECTIONS_FOR_ALL=")]
        harness.write_text("\n".join(kept) + "\n")
        self.assertEqual(len(self.failures()), 1)
        self.assertEqual(self.cli(), 1)
        self.assertIn("CUSTOM_CONNECTIONS_FOR_ALL=true", self.stderr)

    def test_a_wrong_value_or_a_missing_file_fails(self):
        harness = self.dir / "agent_harness_service.env"
        harness.write_text(harness.read_text().replace(
            "CUSTOM_CONNECTIONS_FOR_ALL=true", "CUSTOM_CONNECTIONS_FOR_ALL=false"))
        self.assertEqual(len(self.failures()), 1)
        harness.unlink()
        self.assertEqual(len(self.failures()), 1)
        self.assertEqual(self.cli(), 1)

    def test_nothing_is_expected_when_settings_ask_for_nothing(self):
        del self.settings["custom_connections"]
        (self.dir / "agent_harness_service.env").unlink()
        self.assertEqual(self.failures(), [])


if __name__ == "__main__":
    unittest.main()


class CloudflareWorkersAi(unittest.TestCase):
    def generated(self, cloudflare) -> dict[str, str]:
        settings = json.loads(EXAMPLE.read_text())
        self.assertNotIn("cloudflare", settings, "the example leaves the block out")
        if cloudflare is not None:
            settings["cloudflare"] = cloudflare
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)
            return env_files(pathlib.Path(tmp))

    def test_absent_writes_nothing(self):
        files = self.generated(None)
        for var in ("CLOUDFLARE_ACCOUNT_ID", "CLOUDFLARE_API_TOKEN"):
            self.assertEqual(holders(files, var), [], var)
        self.assertEqual(self.generated({}), files)

    def test_account_id_gives_only_the_harness_the_account_and_token(self):
        absent = self.generated(None)
        files = self.generated({"account_id": ACCOUNT_ID})
        harness = files["agent_harness_service.env"]
        self.assertIn(f"\nCLOUDFLARE_ACCOUNT_ID={ACCOUNT_ID}\n", harness)
        self.assertIn("\nCLOUDFLARE_API_TOKEN=sm:amalgament/prod/cloudflare-workers-ai-token\n", harness)
        for var in ("CLOUDFLARE_ACCOUNT_ID", "CLOUDFLARE_API_TOKEN"):
            self.assertEqual(holders(files, var), ["agent_harness_service.env"], var)
        changed = sorted(name for name in files if files[name] != absent[name])
        self.assertEqual(changed, ["agent_harness_service.env"])

    def test_bad_blocks_are_refused(self):
        for block in ("acct", {"account_id": "not-an-account"}, {"account_id": ACCOUNT_ID.upper()},
                      {"account_id": ACCOUNT_ID, "token": "x"}):
            with self.assertRaises(ValueError, msg=block):
                generate.service_overrides({"cloudflare": block})

    def test_secret_is_declared_for_the_harness_behind_the_setting(self):
        secrets = {s["name"]: s for s in json.loads(
            (generate.HERE.parent / "secrets.json").read_text())["secrets"]}
        token = secrets["cloudflare-workers-ai-token"]
        self.assertEqual(token["read_by"], ["agent_harness_service"])
        self.assertEqual(token["unused_unless_setting"], "cloudflare.account_id")


class TregForProspecting(unittest.TestCase):
    """Prospecting's treg key: only the harness, only with treg_enabled."""

    def generated(self, enabled) -> dict[str, str]:
        settings = json.loads(EXAMPLE.read_text())
        self.assertIs(settings["treg_enabled"], False, "the example keeps treg off")
        if enabled is None:
            del settings["treg_enabled"]
        else:
            settings["treg_enabled"] = enabled
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run(settings, pathlib.Path(tmp)), 0)
            return env_files(pathlib.Path(tmp))

    def test_off_or_absent_writes_no_key(self):
        off = self.generated(False)
        self.assertEqual(holders(off, "TREG_API_KEY"), [])
        self.assertEqual(self.generated(None), off)

    def test_on_gives_only_the_harness_the_key_by_name(self):
        off = self.generated(False)
        files = self.generated(True)
        self.assertEqual(holders(files, "TREG_API_KEY"), ["agent_harness_service.env"])
        self.assertIn("\nTREG_API_KEY=sm:amalgament/prod/treg-api-key\n", files["agent_harness_service.env"])
        changed = sorted(name for name in files if files[name] != off[name])
        self.assertEqual(changed, ["agent_harness_service.env"])

    def test_a_non_boolean_is_refused(self):
        for value in ("true", 1, "on"):
            with self.assertRaisesRegex(ValueError, "treg_enabled", msg=value):
                generate.service_overrides({"treg_enabled": value})

    def test_the_secret_is_declared_for_the_harness_behind_the_setting(self):
        secrets = {s["name"]: s for s in json.loads(
            (generate.HERE.parent / "secrets.json").read_text())["secrets"]}
        key = secrets["treg-api-key"]
        self.assertEqual(key["read_by"], ["agent_harness_service"])
        self.assertEqual(key["enabled_by_setting"], "treg_enabled")
