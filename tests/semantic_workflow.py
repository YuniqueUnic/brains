"""Native semantic retrieval through real standalone and HTTP clients."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import secrets
import tempfile
import unittest
from unittest.mock import patch

from cli_support import Cli, native_server
from semantic_fixture import Server, api, embedding_fixture

WHEEL = "shared/wheel.md"
RECIPE = "shared/recipe.md"
SECTIONS = ("轮" * 32, "胎" * 32)
PROBE = "Semantic retrieval readiness"


class NativeSemanticJourneys(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.cli = Cli(self.root)
        self.data = self.root / "data"
        self.cli("local", "init", self.data)
        self.vault = self.data / "vaults/default"
        self.file = self.vault / "semantic.json"
        self.ledger = self.vault / "semantic-usage.json"
        self.projection = self.vault / "semantic.turso.db"
        self.url, self.model = self.enterContext(embedding_fixture())
        self.settings = {"endpoints": {"test": {"url": self.url}}, "endpoint": "test", "model": "first",
                         "dimensions": 4, "chunk_chars": 32, "max_requests_per_day": 200}

    def configure(self, **changes):
        self.settings.update(changes)
        self.file.write_text(json.dumps(self.settings), encoding="utf-8")

    def add(self, path, text):
        self.cli("local", "put", path, "--create", data=text.encode())

    def corpus(self):
        for path, text in [(WHEEL, "".join(SECTIONS)), (RECIPE, "烘焙蛋糕"), ("private/pay.md", "Payroll records")]:
            self.add(path, text)

    def cap(self):
        return json.loads(self.cli("local", "capabilities", "--json"))

    def reindex(self, profile="local", expected=0):
        return self.cli(profile, "reindex", "--all-pages", "--limit", "1", expected=expected)

    def first(self, profile, query, path):
        rows = [json.loads(line) for line in self.cli(profile, "search", query, "--mode", "hybrid", "--json").splitlines()]
        hit, = [r for r in rows if {"retriever": "semantic", "rank": 1} in r["retrieved_by"]]
        self.assertEqual((hit["path"], hit["indexed_revision"]), (path, self.cli.stat(profile, path)["revision"]))

    @contextmanager
    def server(self, **options):
        with native_server(self.root, self.data, "default", **options) as (base, token):
            self.cli.remote("semantic-http", base, token)
            yield Server(base, token)

    def test_given_configured_empty_vault_when_server_seeds_then_no_model_call_is_made(self):
        self.assertFalse(self.cap()["features"]["semantic_search"])
        self.configure()
        with patch.dict(os.environ, {"BRAINS_DISABLE": "semantic"}), self.server() as server:
            self.assertFalse(server.cap()["features"]["semantic_search"])
            self.assertFalse(self.projection.exists())
        with native_server(self.root, self.data, "default", token=server.token, seed_templates=True) as (base, token):
            self.assertGreater(Server(base, token).status()["pending"], 0)
        self.assertEqual(self.model.calls, [])

    def test_given_two_languages_when_a_model_is_replaced_then_only_a_validated_generation_serves(self):
        self.corpus()
        self.configure()
        self.assertIn(b"semantic target active", self.reindex())
        self.first("local", "punctured wheel", WHEEL)
        self.first("local", "生日甜点", RECIPE)
        self.configure(model="second", dimensions=3)
        failed = self.reindex(expected=7)
        self.assertIn(b"semantic target rejected", failed)
        self.assertIn(b"semantic retrieval ready: first", failed)
        self.first("local", "生日甜点", RECIPE)
        self.configure(dimensions=4)
        self.model.errors["second", SECTIONS[1]] = (503, {})
        self.reindex(expected=7)
        self.assertEqual(self.cap()["semantic"]["projection"]["target"]["waiting"]["reason"], "unavailable")
        before = self.model.calls.count(("second", SECTIONS[0]))
        self.model.errors.clear()
        with self.server() as server:
            for _ in range(3):
                if server.status(2)["phase"] == "active":
                    break
            self.assertEqual(server.cap()["semantic"]["model_id"], "second")
            self.first("semantic-http", "puncture", WHEEL)
        self.assertEqual(before, 1)
        self.assertEqual(self.model.calls.count(("second", SECTIONS[0])), before)

    def test_given_changed_and_scoped_notes_when_a_provider_fails_then_lexical_and_history_survive(self):
        self.corpus()
        self.configure()
        self.reindex()
        self.file.unlink()
        self.cli.put("local", WHEEL, b"Repair the wheel, new edition.")
        self.configure()
        scoped = secrets.token_urlsafe(24)
        auth_file = self.data / "auth.json"
        auth = json.loads(auth_file.read_text()) if auth_file.exists() else {"tokens": []}
        auth["tokens"].append({"id": "reader", "name": "shared reader", "enabled": True,
                               "token_sha256": hashlib.sha256(scoped.encode()).hexdigest(), "scopes": ["read:shared/"]})
        auth_file.write_text(json.dumps(auth))
        with self.server() as server:
            self.assertEqual(server.status()["pending"], 1)
            partial = server.search("puncture")
            self.assertFalse(partial["complete"])
            self.assertNotIn(WHEEL, [r["path"] for r in partial["items"]])
            self.assertEqual(server.status(1)["pending"], 0)
            self.first("semantic-http", "puncture", WHEEL)
            scoped_hits = server.search("Payroll", scoped, prefix="shared")
            self.assertTrue(scoped_hits["items"])
            self.assertTrue(all(r["path"].startswith("shared/") for r in scoped_hits["items"]))
            self.model.online = False
            original = self.cli.stat("semantic-http", RECIPE)["revision"]
            changed = server.put(RECIPE, "生日蛋糕独有词", original)
            self.assertEqual(changed["semantic_state"], "blocked")
            fallback = server.search("独有词")
            self.assertFalse(fallback["complete"])
            self.assertTrue(fallback["unavailable"])
            self.assertEqual(fallback["items"][0]["path"], RECIPE)
            self.assertFalse(any(c["retriever"] == "semantic" for r in fallback["items"] for c in r["retrieved_by"]))
            self.model.online = True
            self.assertFalse(server.search("甜点")["complete"])
            self.assertEqual(server.status(2)["pending"], 0)
            self.assertTrue(server.search("甜点")["complete"])
            self.cli("semantic-http", "rm", RECIPE, "--force", "--if-revision", changed["revision"])
            self.assertNotIn(RECIPE, [r["path"] for r in server.search("甜点")["items"]])
            tomb = json.loads(self.cli("semantic-http", "history", RECIPE, "--json").splitlines()[0])["revision"]
            self.cli("semantic-http", "restore", RECIPE, "--revision", original, "--if-revision", tomb)
            self.first("semantic-http", "甜点", RECIPE)
            live = self.cli.stat("semantic-http", RECIPE)["revision"]
            self.cli("semantic-http", "rm", RECIPE, "--force", "--if-revision", live)
            tomb = json.loads(self.cli("semantic-http", "history", RECIPE, "--json").splitlines()[0])["revision"]
            api(server.base, server.token, "DELETE", "trash?path=shared%2Frecipe.md", headers={"If-Match": f'"{tomb}"'})
            self.assertNotIn(RECIPE, [r["path"] for r in server.search("甜点")["items"]])

    def test_given_a_durable_budget_when_credentials_or_storage_change_then_the_ceiling_survives(self):
        self.add(WHEEL, "Repair the wheel")
        self.configure()
        self.reindex()
        attempts = len(self.model.calls)
        missing = "BRAINS_TEST_UNSET_EMBEDDING_CREDENTIAL"
        self.cli.env.pop(missing, None)
        self.configure(endpoints={"test": {"url": self.url, "api_key_env": missing}})
        self.assertIn("credential", self.cap()["semantic"]["unavailable_reason"])
        self.cli("local", "search", "wheel", "--mode", "hybrid", expected=7)
        self.configure(endpoints={"test": {"url": self.url}}, max_requests_per_day=attempts)
        self.assertFalse(self.cap()["features"]["semantic_search"])
        self.cli("local", "search", "wheel", "--mode", "hybrid", expected=7)
        for mode in ("literal", "fts"):
            self.assertIn(WHEEL.encode(), self.cli("local", "search", "wheel", "--mode", mode))
        for suffix in ("", "-wal", "-shm"):
            (self.vault / (self.projection.name + suffix)).unlink(missing_ok=True)
        self.reindex(expected=7)
        self.assertEqual(self.cli("local", "cat", WHEEL), b"Repair the wheel")
        self.file.write_text("{")
        broken = self.reindex(expected=7)
        self.assertIn(b"semantic target unavailable", broken)
        self.assertIn(b"invalid semantic.json", broken)
        self.assertIn(WHEEL.encode(), self.cli("local", "search", "wheel", "--mode", "fts"))
        self.assertEqual(len(self.model.calls), attempts)
        self.assertEqual(json.loads(self.ledger.read_text())["requests"], attempts)

    def test_given_midbuild_quota_when_utc_day_rolls_over_then_an_ordinary_write_resumes_indexing(self):
        for name in "abcdefghi":
            self.add(name + ".md", name)
        self.configure(max_requests_per_day=6)
        with self.server() as server:
            self.reindex("semantic-http", expected=7)
            target = server.status()
            self.assertEqual((target["phase"], target["pending"], target["waiting"]["reason"]), ("building", 3, "quota"))
            usage = json.loads(self.ledger.read_text())
            self.assertEqual(usage["requests"], 6)
            self.assertEqual(target["waiting"]["retry_at_unix_seconds"], (usage["day"] + 1) * 86_400)
            self.assertNotIn("retry_after", target["waiting"])
            self.assertEqual(server.cap()["semantic"]["projection"]["target"]["waiting"], target["waiting"])
            # Advance the fixture across the UTC boundary without changing the host clock.
            usage["day"] -= 1
            self.ledger.write_text(json.dumps(usage))
            server.put("j.md", "j")
            target = server.until(lambda t: t["phase"] == "active")
            self.assertEqual((target["phase"], target["ready"], target["pending"]), ("active", 10, 0))
            self.assertEqual(json.loads(self.ledger.read_text())["requests"], 5)

    def test_given_a_rejected_chunk_when_its_revision_is_skipped_then_other_notes_can_serve(self):
        self.add("bad.md", "x" * 32 + "too dense")
        self.add(WHEEL, "wheel")
        self.configure()
        self.model.errors["first", "too dense"] = (413, {})
        self.model.echo = "underlying-model"
        with self.server() as server:
            self.reindex("semantic-http")
            target = server.status()
            self.assertEqual((target["phase"], target["pending"], target["skipped"]), ("active", 0, 1))
            self.assertEqual(target["echoed_model"], "underlying-model")
            self.assertEqual(server.cap()["semantic"]["projection"]["target"]["skipped"], 1)
            skipped, = api(server.base, server.token, "POST", "maintenance/semantic/reconcile", {"limit": 0})["skipped_revisions"]
            self.assertEqual((skipped["path"], skipped["revision"]), ("bad.md", self.cli.stat("semantic-http", "bad.md")["revision"]))
            self.assertIn("413", skipped["reason"])
            hits = server.search("wheel")
            self.assertFalse(hits["complete"])
            self.assertEqual(hits["items"][0]["path"], WHEEL)
            self.assertNotIn("bad.md", [row["path"] for row in hits["items"]])
            rev = self.cli.stat("semantic-http", "bad.md")["revision"]
            server.put("bad.md", "corrected input", rev)
            self.assertEqual(server.status()["skipped"], 0)

    def test_given_an_ambiguous_input_error_when_the_control_input_works_then_only_that_revision_is_skipped(self):
        self.add("dense.md", "x" * 32 + "too long")
        self.add(WHEEL, "wheel")
        self.configure()
        self.model.errors["first", "too long"] = (400, {})
        with self.server() as server:
            self.reindex("semantic-http")
            target = server.status()
            self.assertEqual((target["phase"], target["ready"], target["skipped"]), ("active", 1, 1))

    def test_given_upstream_rate_limiting_when_both_lanes_retry_then_neither_sends_or_debits_early(self):
        self.add(WHEEL, "wheel")
        self.configure()
        self.reindex()
        with self.server() as server:
            self.model.errors["first", "wheel"] = (401, {})
            self.assertTrue(server.search("wheel")["unavailable"])
            self.assertIn("401", server.cap()["semantic"]["unavailable_reason"])
            self.model.errors.clear()
            self.assertTrue(server.search("wheel")["items"])
            self.assertTrue(server.cap()["features"]["semantic_search"])
            self.model.errors["first", "limited"] = (429, {"Retry-After": "60"})
            self.assertTrue(server.search("limited")["unavailable"])
            attempts = len(self.model.calls)
            self.assertEqual(server.put("new.md", "new")["semantic_state"], "blocked")
            self.assertTrue(server.search("wheel")["unavailable"])
            self.assertEqual(len(self.model.calls), attempts)
            self.assertEqual(json.loads(self.ledger.read_text())["requests"], attempts)

    def test_given_held_indexing_when_a_burst_exceeds_32_then_every_committed_revision_converges(self):
        self.add(WHEEL, "wheel")
        self.configure()
        self.reindex()
        gate = self.model.hold("first", "held write")
        with self.server() as server, ThreadPoolExecutor(max_workers=43) as pool:
            first = pool.submit(server.put, "held.md", "held write")
            try:
                self.assertTrue(gate.entered.wait(10))
                burst = [pool.submit(server.put, f"note{i:02d}.md", f"note {i}") for i in range(40)]
                server.until(lambda t: t["pending"] == 41)
            finally:
                gate.release.set()
            first.result()
            for future in burst:
                self.assertEqual(future.result()["semantic_state"], "pending")
            target = server.status()
            self.assertEqual((target["ready"], target["pending"]), (42, 0))
            self.assertEqual(json.loads(self.ledger.read_text())["requests"], len(self.model.calls))

    def test_given_held_indexing_when_a_query_times_out_then_hybrid_returns_lexical_results(self):
        self.add(WHEEL, "wheel")
        self.configure()
        self.reindex()
        index = self.model.hold("first", "held write")
        query = self.model.hold("first", "wheel")
        with self.server() as server, ThreadPoolExecutor() as pool:
            pending = pool.submit(server.put, "held.md", "held write")
            try:
                self.assertTrue(index.entered.wait(10))
                searching = pool.submit(server.search, "wheel")
                self.assertTrue(query.entered.wait(4))
                result = searching.result(timeout=4)
                self.assertTrue(result["unavailable"])
                self.assertFalse(result["complete"])
                self.assertEqual(result["items"][0]["path"], WHEEL)
                self.assertFalse(pending.done())
            finally:
                index.release.set()
                query.release.set()
            pending.result()
            self.assertEqual(json.loads(self.ledger.read_text())["requests"], len(self.model.calls))

    def test_given_a_write_during_a_probe_when_the_target_activates_then_it_contains_the_new_revision(self):
        self.add("z.md", "A punctured wheel")
        self.configure()
        self.reindex()
        self.configure(model="second")
        late = "Written after first inventory"
        probe = self.model.hold("second", PROBE)
        note = self.model.hold("second", late)
        with self.server() as server, ThreadPoolExecutor() as pool:
            rebuild = pool.submit(api, server.base, server.token, "POST", "maintenance/reindex", {"limit": 2})
            try:
                self.assertTrue(probe.entered.wait(10))
                saving = pool.submit(server.put, "a.md", late)
                server.until(lambda t: t["phase"] == "validating" and t["pending"] == 1)
                probe.release.set()
                self.assertTrue(note.entered.wait(10))
                self.assertEqual(server.cap()["semantic"]["model_id"], "first")
            finally:
                probe.release.set()
                note.release.set()
            self.assertFalse(rebuild.result()["failed"])
            self.assertEqual(saving.result()["revision"], self.cli.stat("semantic-http", "a.md")["revision"])
            self.assertEqual(server.cap()["semantic"]["model_id"], "second")
            self.assertEqual(self.model.calls.count(("second", PROBE)), 2)
