"""Tests for composio_slug_check.py: against this checkout's own sources and a
local stand-in for Composio's toolkit API. No network, no real key."""

import contextlib
import http.server
import io
import json
import pathlib
import sys
import threading
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import composio_slug_check as check  # noqa: E402

REPO = pathlib.Path(__file__).resolve().parents[2]
KEY = "test-key"


def toolkit(slug, managed=("OAUTH2",), schemes=("OAUTH2",), tools=5, no_auth=False):
    return {
        "slug": slug, "name": slug, "no_auth": no_auth,
        "composio_managed_auth_schemes": list(managed), "auth_schemes": list(schemes),
        "meta": {"tools_count": tools},
    }


class FakeComposio:
    """Serves GET /toolkits/{slug} from a dict; refuses a wrong key."""

    def __init__(self, toolkits):
        toolkits_ = toolkits
        self.asked = []
        asked = self.asked

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):  # noqa: N802
                if self.headers.get("x-api-key") != KEY:
                    self.send_response(401)
                    self.end_headers()
                    return
                slug = self.path.rsplit("/", 1)[-1]
                asked.append(slug)
                body = toolkits_.get(slug)
                self.send_response(200 if body else 404)
                self.end_headers()
                if body:
                    self.wfile.write(json.dumps(body).encode())

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def close(self):
        self.server.shutdown()
        self.server.server_close()


def every_collected_toolkit(**overrides):
    table = check.aliases(REPO)
    out = {}
    for slug in check.collect(REPO):
        name = table.get(slug, slug)
        out[name] = toolkit(name)
    out.update(overrides)
    return out


class CollectsFromTheCheckout(unittest.TestCase):
    def test_the_alias_table_and_token_schemes_parse(self):
        table = check.aliases(REPO)
        self.assertEqual(table["google_drive"], "googledrive")
        self.assertEqual(table["granola"], "granola_mcp")
        self.assertEqual(check.token_schemes(REPO), {"API_KEY", "BEARER_TOKEN"})

    def test_every_source_contributes_and_non_composio_slugs_are_left_out(self):
        found = check.collect(REPO)
        wheres = set().union(*found.values())
        for where in ("connector-import catalog", "onboarding featured tools", "slugs.ts", "granola",
                      "Integrations agent tools", "crates/import sources"):
            self.assertIn(where, wheres)
        for slug in ("google_drive", "slack_v2", "granola", "airtable_oauth", "hubspot", "highlevel_mcp"):
            self.assertIn(slug, found)
        for slug in check.NOT_COMPOSIO:
            self.assertNotIn(slug, found)


class Offered(unittest.TestCase):
    def test_managed_dcr_and_token_are_offered_and_nothing_else(self):
        tokens = {"API_KEY", "BEARER_TOKEN"}
        self.assertTrue(check.offered(toolkit("a"), tokens))
        self.assertTrue(check.offered(toolkit("b", managed=(), schemes=("DCR_OAUTH",)), tokens))
        self.assertTrue(check.offered(toolkit("c", managed=(), schemes=("API_KEY",)), tokens))
        dcr_detail = {**toolkit("d", managed=(), schemes=()), "auth_config_details": [{"mode": "DCR_OAUTH"}]}
        self.assertTrue(check.offered(dcr_detail, tokens))
        # OAuth we would need our own client for, like Xero or Shopify.
        self.assertFalse(check.offered(toolkit("xero", managed=()), tokens))
        self.assertFalse(check.offered(toolkit("e", tools=0), tokens))
        self.assertFalse(check.offered(toolkit("f", no_auth=True), tokens))


class RunsAgainstTheApi(unittest.TestCase):
    def run_check(self, toolkits):
        fake = FakeComposio(toolkits)
        self.addCleanup(fake.close)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = check.main(["--repo", str(REPO), "--api-url", fake.url, "--key-env", "SLUG_CHECK_TEST_KEY"])
        return code, out.getvalue(), fake.asked

    def setUp(self):
        import os
        os.environ["SLUG_CHECK_TEST_KEY"] = KEY
        self.addCleanup(os.environ.pop, "SLUG_CHECK_TEST_KEY", None)

    def test_all_resolve_and_are_offered(self):
        code, out, asked = self.run_check(every_collected_toolkit())
        self.assertEqual(code, 0, out)
        # The app's names are asked under Composio's toolkit slugs.
        self.assertIn("googledrive", asked)
        self.assertNotIn("google_drive", asked)
        self.assertIn("granola -> granola_mcp", out)

    def test_an_unknown_slug_fails(self):
        toolkits = every_collected_toolkit()
        del toolkits["granola_mcp"]
        code, out, _ = self.run_check(toolkits)
        self.assertEqual(code, 1)
        self.assertIn("UNRESOLVED  granola -> granola_mcp", out)

    def test_a_slug_that_cannot_connect_fails(self):
        code, out, _ = self.run_check(every_collected_toolkit(notion=toolkit("notion", managed=())))
        self.assertEqual(code, 1)
        self.assertIn("NOT OFFERED notion", out)

    def test_no_key_or_a_refused_key_cannot_run(self):
        import os
        os.environ["SLUG_CHECK_TEST_KEY"] = ""
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(self.run_check({})[0], 2)
        os.environ["SLUG_CHECK_TEST_KEY"] = "wrong"
        with contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(self.run_check(every_collected_toolkit())[0], 2)
        self.assertNotIn("wrong", err.getvalue())


if __name__ == "__main__":
    unittest.main()
