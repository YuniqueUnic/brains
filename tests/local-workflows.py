#!/usr/bin/env python3
"""Business scenarios for standalone bsx, server handoff, and multiple libraries.

Build brains-cli and brains-server first. Every scenario owns disposable stores,
profiles and processes; no real user data, credentials or external service is used.
"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest

from semantic_workflow import NativeSemanticJourneys as NativeSemanticJourneys
from cli_support import CLI_BIN, SERVER_BIN, Cli, REPO, exercise_repeated_relations, native_server


class LocalWorkflows(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="brains-local-business-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.data = self.root / "offline"
        self.cli = Cli(self.root)
        self.init_output = self.cli("local", "init", self.data)

    def rows(self, profile, *args):
        return [json.loads(line) for line in self.cli(profile, *args).splitlines()]

    def test_given_fresh_local_and_server_vaults_when_an_agent_follows_the_starter_guides(self):
        self.assertIn(b"bsx --profile local seed", self.init_output)
        cli = self.cli
        self.assertIn(b"5 seeded", cli("local", "seed"))
        with native_server(self.root, self.root / "server", "guides", seed_templates=True) as (url, token):
            cli.remote("server", url, token)
            cli("denied", "profile", "add", "denied", "--url", url)
            cli("denied", "checkpoint", "show", "research", expected=4)
            cli("denied", "seed", "--refresh", expected=4)
            for profile, count in [("local", 5), ("server", 6)]:
                with self.subTest(profile=profile):
                    self.assertIn(b"0 seeded", cli(profile, "seed"))
                    current = {row["path"]: row["revision"] for row in self.rows(profile, "ls", "--json")}
                    self.assertEqual(cli(profile, "seed", "--refresh").decode().splitlines(),
                                     [f"done: 0 seeded, 0 refreshed, {count} already present."])
                    self.assertEqual({row["path"]: row["revision"] for row in self.rows(profile, "ls", "--json")}, current)
                    self.assertEqual(json.loads(cli(profile, "check", "--json")),
                                     {"checked": count, "skipped": 0, "findings": []})
                    readme = cli(profile, "cat", "README.md")
                    self.assertEqual(b"login" in readme, profile == "server")
                    self.assertNotIn(b"If-Match", cli(profile, "cat", "docs/ai-guide.md"))
                    if profile == "local":
                        cli(profile, "stat", "docs/http-api.md", expected=3)
                    else:
                        self.assertIn(b"If-Match", cli(profile, "cat", "docs/http-api.md"))
                    self.assertEqual(cli(profile, "checkpoint", "show", "research"), b"")
                    cli(profile, "checkpoint", "update", "research", "--create", data=b"# What we learned\n")
                    self.assertIn(b"What we learned", cli(profile, "checkpoint", "show", "research"))
                    checkpoint = "research/checkpoint.md"
                    if profile == "local":
                        revision = cli.stat(profile, checkpoint)["revision"]
                        record = self.data / "vaults" / "default" / "revisions" / f"{revision}.json"
                        hidden = record.with_suffix(".saved")
                        record.rename(hidden)
                        try:
                            cli(profile, "checkpoint", "show", "research", expected=3)
                        finally:
                            hidden.rename(record)

                    cli(profile, "rm", checkpoint, "--if-revision", cli.stat(profile, checkpoint)["revision"])
                    cli(profile, "checkpoint", "show", "research", expected=3)

                    path = "notes/review.md"
                    examples = ("Ordinary inferred prose about 推断 and inferred-unsupported.\n\n"
                                "`Inference: [^inline]`\n\n````md\n推断：[^code]\n```\nInference: example\n````\n"
                                "~~~text\nInference: fenced\n~~~\n\n    Inference: indented\n\n"
                                "[^definition]: declared, never cited\n")
                    cli(profile, "put", path, "--create", data=examples.encode())
                    self.assertEqual(json.loads(cli(profile, "check", "--json"))["findings"], [])
                    cli.put(profile, path, (examples + "\n- **Inference:** a measured claim [^real].\n"
                                            "\n`confidence: high`\n").encode())
                    def rules():
                        return [x["rule"] for x in json.loads(cli(profile, "check", "--json", expected=10))["findings"]]
                    self.assertEqual(rules(), ["footnote-without-source"] + ["inferred-unsupported"] * 3)
                    cli.put(profile, path, b"---\ncheck: {ignore: [inferred-unsupported, frontmatter, typo]}\n---\nInference: [^real]\n")
                    self.assertEqual(rules(), ["footnote-without-source", "frontmatter"])
                    cli.put(profile, path, b"---\ngenerated: {by: process:study}\nstatus: draft\n---\nNo body marker.\n")
                    self.assertEqual(rules(), ["inferred-unsupported"] * 3 + ["unconfirmed"])
                    cli.put(profile, path, b"---\nsources: [{id: real, resource: record}]\nstale_after: '2999-01-01'\n---\nInference: likely [^real]. Confidence: moderate.\n")
                    self.assertEqual(json.loads(cli(profile, "check", "--json"))["findings"], [])
            for path in ("docs/ai-guide.md", "docs/brains-guide.md", "docs/memory-writing.md", "inbox/README.md"):
                local, remote = (cli.stat(profile, path) for profile in ("local", "server"))
                self.assertEqual((local["sha256"], local["media_type"]), (remote["sha256"], remote["media_type"]))

    def test_given_old_and_custom_guides_when_refreshing_only_pristine_versions_advance(self):
        cli = self.cli
        with native_server(self.root, self.root / "legacy", "guides") as (url, token):
            cli.remote("remote", url, token)
            for profile, release in [("local", "v0.3.0"), ("remote", "v0.9.1")]:
                with self.subTest(profile=profile):
                    old = (REPO / "tests" / "fixtures" / "seed" / f"README-{release}.md").read_bytes()
                    self.assertNotIn(b"\r", old)
                    if profile == "remote":
                        # Windows v0.9.1 embedded uniform CRLF in the released executables.
                        old = old.replace(b"\n", b"\r\n")
                    edited = "docs/ai-guide.md"
                    wrong_path = "docs/brains-guide.md"
                    deleted = "docs/memory-writing.md"
                    for path, body in [("README.md", old), (edited, old + b" "), (wrong_path, old), (deleted, b"retired")]:
                        cli(profile, "put", path, "--create", data=body)
                    # The historical guides link to this victim; exercise both the refusal and the intentional tombstone.
                    self.assertTrue(json.loads(cli(profile, "rm", deleted, "--json", expected=5))["backlinks"])
                    cli(profile, "rm", deleted, "--force", "--if-revision", cli.stat(profile, deleted)["revision"])
                    def heads():
                        return {x["path"]: x["revision"] for x in self.rows(profile, "ls", "--deleted", "--json")}
                    baseline = heads()
                    cli(profile, "seed")
                    after_seed = heads()
                    self.assertEqual({p: after_seed[p] for p in baseline}, baseline)
                    output = cli(profile, "seed", "--refresh")
                    self.assertIn(b"refreshed README.md", output)
                    self.assertIn(f"kept (edited by you) {edited}".encode(), output)
                    self.assertIn(f"kept (edited by you) {wrong_path}".encode(), output)
                    after = heads()
                    self.assertNotEqual(after["README.md"], baseline["README.md"])
                    self.assertEqual(cli(profile, "show", "README.md", "--revision", baseline["README.md"]), old)
                    self.assertEqual(cli(profile, "cat", edited), old + b" ")
                    self.assertEqual(cli(profile, "cat", wrong_path), old)
                    for path in (edited, wrong_path, deleted):
                        self.assertEqual(after[path], baseline[path])
                    cli(profile, "cat", deleted, expected=3)
                    self.assertIn(b"0 refreshed", cli(profile, "seed", "--refresh"))
                    self.assertEqual(heads(), after)
                    if profile == "remote":
                        self.assertNotIn(b"\r", cli(profile, "cat", "README.md"))
                        mixed = old.replace(b"\r\n", b"\n", 1)
                        cli.put(profile, "README.md", mixed)
                        edited_revision = cli.stat(profile, "README.md")["revision"]
                        self.assertIn(b"kept (edited by you) README.md", cli(profile, "seed", "--refresh"))
                        self.assertEqual(cli.stat(profile, "README.md")["revision"], edited_revision)
                        self.assertEqual(cli(profile, "cat", "README.md"), mixed)


    def test_given_transient_failures_and_lost_responses_when_syncing_and_pushing_progress_is_recoverable(self):
        from sync_retry_workflow import exercise_sync_recovery
        exercise_sync_recovery(self.root, self.cli)

    def test_build_identity_is_reported_by_the_running_instance(self):
        """Given CLI/server binaries, version and instance reports agree without starting on --version."""
        version_dir = self.root / "version-only"
        version_dir.mkdir()
        versions = {}
        for name, binary in (("bsx", CLI_BIN), ("brains-server", SERVER_BIN)):
            output = subprocess.check_output(
                [str(binary.resolve()), "--version"], cwd=version_dir,
                env=self.cli.env, text=True, timeout=10,
            ).strip()
            self.assertTrue(output.startswith(name + " "), output)
            versions[name] = output.removeprefix(name + " ")
            self.assertRegex(versions[name], r"^\d+\.\d+\.\d+(?:-[\w.-]+)?(?:\+[\w.-]+)? \(git (?:[0-9a-f]{7,12}|unknown)(?:-dirty)?\)$")
        self.assertEqual(list(version_dir.iterdir()), [])
        self.assertEqual(json.loads(self.cli("local", "capabilities", "--json"))["build_version"], versions["bsx"])
        with native_server(self.root, self.root / "server", "version-proof") as (url, token):
            self.cli.remote("server", url, token)
            caps = json.loads(self.cli("server", "capabilities", "--json"))
            self.assertEqual(caps["build_version"], versions["brains-server"])
            self.assertIn(versions["brains-server"].encode(), self.cli("server", "capabilities"))
        # A separately deployed service can have a different identity from this CLI.
        caps["build_version"] = "99.0.0 (git abcdef123456)"

        class OtherBuild(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps(caps).encode())

            def log_message(self, *_):
                pass

        with ThreadingHTTPServer(("127.0.0.1", 0), OtherBuild) as server:
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            try:
                self.cli.remote("other-build", f"http://127.0.0.1:{server.server_port}", "fixture")
                remote = json.loads(self.cli("other-build", "capabilities", "--json"))
                self.assertEqual(remote["build_version"], caps["build_version"])
                self.assertIn(caps["build_version"].encode(), self.cli("other-build", "capabilities"))
            finally:
                server.shutdown()
                thread.join()

    def test_offline_documents_history_and_export_snapshot(self):
        """Given no server, import/edit/copy/move/restore preserve bytes and history."""
        cli = self.cli
        source = self.root / "notes"
        source.mkdir()
        (source / "a.md").write_text("---\ntags: [local]\n---\n# Alpha\n[Target](b.md)\n")
        (source / "b.md").write_text("# Beta\n")
        (source / "raw.bin").write_bytes(b"\x00\xff\x01\x80")
        (source / "run.sh").write_text("#!/bin/sh\necho local\n")
        (source / "run.sh").chmod(0o755)
        cli("local", "import", source, "--dry-run")
        self.assertEqual(cli("local", "ls", "--json"), b"")
        cli("local", "import", source)
        original = cli.stat("local", "a.md")["revision"]
        cli("local", "put", "a.md", "--create", data=b"reject", expected=5)
        cli("local", "patch", "a.md", "--if-revision", original,
            "--old", "Alpha", "--new", "Edited", "--dry-run")
        self.assertEqual(cli.stat("local", "a.md")["revision"], original)
        cli("local", "patch", "a.md", "--if-revision", original,
            "--old", "Alpha", "--new", "Edited")
        changed = cli.stat("local", "a.md")["revision"]
        cli("local", "put", "a.md", "--if-revision", original, data=b"stale", expected=5)
        self.assertIn(b"Edited", cli("local", "diff", "a.md", "--from", original, "--to", changed))
        self.assertEqual(cli("local", "show", "a.md", "--revision", original), (source / "a.md").read_bytes())
        cli("local", "restore", "a.md", "--revision", original, "--if-revision", changed)
        editor = self.root / ("editor.cmd" if os.name == "nt" else "editor")
        if os.name == "nt":
            editor.write_bytes(b'@echo off\r\n> "%~1" echo # Edited locally\r\n')
        else:
            editor.write_text('#!/bin/sh\nprintf "# Edited locally\\n" > "$1"\n')
            editor.chmod(0o755)
        cli.env["EDITOR"] = str(editor)
        cli("local", "edit", "b.md", "--if-revision", cli.stat("local", "b.md")["revision"])
        cli("local", "cp", "b.md", "copy.md", "--if-revision", cli.stat("local", "b.md")["revision"])
        cli("local", "mv", "copy.md", "moved.md", "--if-revision", cli.stat("local", "copy.md")["revision"])
        cli("local", "cat", "copy.md", expected=3)
        cli("local", "rm", "raw.bin", "--if-revision", cli.stat("local", "raw.bin")["revision"])
        self.assertEqual(len(self.rows("local", "history", "a.md", "--json")), 3)
        self.assertEqual(self.rows("local", "links", "a.md", "--json")[0]["target"], "b.md")
        self.assertEqual(self.rows("local", "links", "b.md", "--backlinks", "--json")[0]["source"], "a.md")
        self.assertEqual(len(self.rows("local", "search", "Alpha", "--tag", "local", "--json")), 1)
        cli("local", "search", "Alpha", "--mode", "fts")
        cli("local", "search", "Alpha", "--prefix", "", "--tag", "")
        self.assertEqual(cli("local", "ls", "--tag", "", "--json"), cli("local", "ls", "--json"))
        cli("local", "search", "", expected=2)
        destination = self.root / "export"
        cli("local", "export", destination)
        self.assertEqual((destination / "a.md").read_bytes(), (source / "a.md").read_bytes())
        if os.name == "nt":
            self.assertEqual((destination / "run.sh").read_bytes(), (source / "run.sh").read_bytes())
        else:
            self.assertTrue((destination / "run.sh").stat().st_mode & 0o111)
        self.assertFalse((destination / "raw.bin").exists())
        snapshot = {
            "entries": [{key: item[key] for key in ("path", "generation", "state")}
                        for item in self.rows("local", "ls", "--deleted", "--json")],
            "session": json.loads(cli("local", "whoami", "--json")),
            "exported_text": (destination / "moved.md").read_text(),
        }
        expected = json.loads((REPO / "tests/snapshots/local-workflow.json").read_text())
        self.assertEqual(snapshot, expected)
        self.assertFalse((self.data / "auth.json").exists())
        self.assertFalse((self.data / "index.db").exists())
        self.assertTrue((self.data / "vaults/default/index.turso-fts.db").is_file())

    def test_pagination_stays_in_one_local_session(self):
        """Given more than one page, list/search/history/reindex visit all records."""
        cli = self.cli
        source = self.root / "many"
        source.mkdir()
        for number in range(105):
            (source / f"{number:03}.md").write_text(f"# Match {number}\n")
        cli("local", "import", source)
        self.assertEqual(len(self.rows("local", "ls", "--json")), 105)
        self.assertEqual(len(self.rows("local", "search", "Match", "--json")), 105)
        cli("local", "search", "Match", "--max-pages", 1, expected=7)
        for number in range(21):
            cli.put("local", "000.md", f"# Match revision {number}\n".encode())
        self.assertEqual(len(self.rows("local", "history", "000.md", "--json")), 22)
        self.assertIn(b"105 files, 0 failures", cli("local", "reindex", "--all-pages", "--limit", 5))

    def test_repeated_links_and_tags_remain_indexed_after_edit(self):
        """Given repeated relations, editing a note updates search and replaces old links."""
        exercise_repeated_relations(self.cli, "local")

    def test_local_conversion_keeps_source_and_reuses_companion(self):
        cli = self.cli
        original = b"<h1>Local conversion</h1><p>Original content.</p>"
        cli("local", "put", "document.html", "--create", data=original)
        cli("local", "convert", "document.html")
        first = cli.stat("local", "document.html.md")
        self.assertIn(b"Original content", cli("local", "cat", "document.html.md"))
        cli("local", "convert", "document.html")
        self.assertEqual(cli.stat("local", "document.html.md")["revision"], first["revision"])
        cli.put("local", "document.html", b"<h1>Local conversion</h1><p>Changed content.</p>")
        cli("local", "convert", "document.html")
        self.assertEqual(cli.stat("local", "document.html.md")["generation"], 2)
        self.assertIn(b"Changed content", cli("local", "cat", "document.html.md"))

    def test_native_http_conversion_keeps_blocking_io_outside_converter_runtime(self):
        cli = self.cli
        with native_server(self.root, self.data, "default") as (url, token):
            cli.remote("hosted", url, token)
            cli("hosted", "put", "sample.html", "--create",
                data=b"<h1>Remote conversion</h1><p>Original content.</p>")
            cli("hosted", "convert", "sample.html")
            first = cli.stat("hosted", "sample.html.md")["revision"]
            cli("hosted", "convert", "sample.html")
            self.assertEqual(cli.stat("hosted", "sample.html.md")["revision"], first)
            self.assertIn(b"Original content", cli("hosted", "cat", "sample.html.md"))

    def test_archive_then_collaborate_with_two_servers(self):
        """Given offline history, restore it on A, edit A, then sync local and B."""
        cli = self.cli
        cli("local", "put", "topic.md", "--create", data=b"alpha\nbeta\n")
        cli.put("local", "topic.md", b"ALPHA\nbeta\n")
        archive = self.root / "archive"
        cli("local", "export", archive, "--format", "archive")
        with native_server(self.root, self.root / "server-a", "a") as (url, token), \
             native_server(self.root, self.root / "server-b", "b") as (url_b, token_b):
            cli.remote("server-a", url, token)
            cli.remote("server-b", url_b, token_b)
            cli("server-a", "import", archive, "--format", "archive")
            self.assertEqual(cli("local", "history", "topic.md", "--json"),
                             cli("server-a", "history", "topic.md", "--json"))
            cli("local", "sync", "--remote-profile", "server-a")
            cli.put("server-a", "topic.md", b"ALPHA\nBETA\n")
            cli("local", "sync", "--remote-profile", "server-a")
            self.assertEqual(cli("local", "cat", "topic.md"), b"ALPHA\nBETA\n")
            cli("local", "sync", "--remote-profile", "server-b")
            cli.put("server-b", "topic.md", b"ALPHA\nBETA\nthird\n")
            cli("local", "sync", "--remote-profile", "server-b")
            cli("local", "sync", "--remote-profile", "server-a")
            cli("server-a", "sync", "--remote-profile", "server-b", "verify")
            cli("local", "profile", "use", "server-b", "--verify-with", "local")
            self.assertEqual(json.loads(cli.config.read_text())["active"], "server-b")
        self.assertEqual(cli("local", "cat", "topic.md"), b"ALPHA\nBETA\nthird\n")

    def test_server_owns_directory_until_stopped(self):
        """Given a local library, a server takes ownership and remote CLI can edit it."""
        cli = self.cli
        cli("local", "put", "note.md", "--create", data=b"offline")
        with native_server(self.root, self.data, "default") as (url, token):
            cli("local", "ls", expected=6)
            cli.remote("hosted", url, token)
            cli.put("hosted", "note.md", b"through server")
            self.assertEqual(cli("hosted", "cat", "note.md"), b"through server")
        self.assertEqual(cli("local", "cat", "note.md"), b"through server")

    def test_waiting_cli_excludes_second_cli_and_server(self):
        """Given a CLI waiting for stdin, aliases cannot bypass its directory lock."""
        cli = self.cli
        if os.name == "nt":
            # A path alias without requiring symlink privileges on Windows.
            alias = self.data / ".." / self.data.name
        else:
            alias = self.root / "alias"
            alias.symlink_to(self.data, target_is_directory=True)
        cli("local", "profile", "add", "alias", "--data-dir", alias)
        writer = subprocess.Popen([str(CLI_BIN), "--profile", "local",
            "put", "held.md", "--create"], env=cli.env,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            pipesize=4096)
        # More than the pipe capacity on supported runners: completing this
        # write proves bsx has locked the store and started reading stdin.
        # Keep stdin open so the command cannot publish or release its lock.
        prefix = b" " * 131072

        def send_prefix():
            writer.stdin.write(prefix)
            writer.stdin.flush()

        with ThreadPoolExecutor(max_workers=1) as pool:
            try:
                pool.submit(send_prefix).result(timeout=10)
                self.assertIsNone(writer.poll())
                cli("alias", "ls", expected=6)
                server = subprocess.run([str(SERVER_BIN),
                    "--data-dir", str(alias), "--no-seed"], capture_output=True, timeout=10)
                self.assertEqual(server.returncode, 2)
                self.assertIn(b"in use", server.stderr)
                writer.communicate(b"held bytes", timeout=10)
                self.assertEqual(writer.returncode, 0)
            finally:
                if writer.poll() is None:
                    writer.kill()
                    writer.communicate()
        self.assertEqual(cli("alias", "cat", "held.md"), prefix + b"held bytes")

    def test_index_is_rebuilt_only_after_all_content_is_readable(self):
        """Given an old root index and a missing blob, fail then recover without history loss."""
        cli = self.cli
        cli("local", "put", "note.md", "--create", data=b"# Rebuild me\n")
        original = cli.stat("local", "note.md")
        vault = self.data / "vaults/default"
        (vault / "index.turso-fts.db").rename(self.data / "index.db")
        revision = json.loads((vault / "revisions" / f'{original["revision"]}.json').read_text())
        blob = vault / "blobs" / hashlib.sha256(revision["content"]["key"].encode()).hexdigest()
        saved = blob.read_bytes()
        blob.unlink()
        cli("local", "ls", expected=6)
        self.assertFalse((vault / "index.turso-fts.db").exists())
        blob.write_bytes(saved)
        cli("local", "search", "Rebuild")
        self.assertEqual(cli.stat("local", "note.md"), original)
        self.assertEqual(list(vault.glob("index.turso-building.db*")), [])
        indexed = self.rows("local", "ls", "--source", "index", "--json")[0]
        stored = self.rows("local", "ls", "--source", "store", "--json")[0]
        for key in ("path", "revision", "generation", "state"):
            self.assertEqual(indexed[key], stored[key])

    def test_vaults_are_isolated_and_profiles_explicit(self):
        """Given two vaults with the same path, indexes and profiles keep them separate."""
        cli = self.cli
        cli("local", "put", "same.md", "--create", data=b"# First library\n")
        cli("other", "init", self.data, "--vault", "other")
        cli("other", "put", "same.md", "--create", data=b"# Second library\n")
        cli("local", "search", "First")
        cli("local", "search", "Second", expected=1)
        cli("other", "search", "Second")
        cli("other", "search", "First", expected=1)
        cli("local", "sync", "--remote-profile", "other", expected=6)
        self.assertFalse((self.root / "sync").exists())
        cli("independent", "init", self.root / "independent")
        cli("local", "sync", "--remote-profile", "independent")
        self.assertEqual(cli("independent", "cat", "same.md"), b"# First library\n")
        cli.put("independent", "same.md", b"# Updated offline\n")
        cli("local", "sync", "--remote-profile", "independent")
        self.assertEqual(cli("local", "cat", "same.md"), b"# Updated offline\n")
        config = cli.config.read_bytes()
        cli("local", "init", self.root / "must-not-exist", expected=2)
        self.assertFalse((self.root / "must-not-exist").exists())
        self.assertEqual(cli.config.read_bytes(), config)
        cli.env["BRAINS_URL"] = "http://127.0.0.1:1"
        cli("local", "ls", expected=2)
        del cli.env["BRAINS_URL"]
        cli("local", "login", "--stdin-token", data=b"unused", expected=2)
        if os.name != "nt":
            self.assertEqual(cli.config.stat().st_mode & 0o777, 0o600)
        cli("local", "seed")
        self.assertIn(b"0 seeded", cli("local", "seed"))

    def test_given_saved_folder_moves_when_applying_and_resuming_only_reviewed_revisions_change(self):
        from refactor_workflow import exercise_folder_moves_redirects_and_copy_recovery
        exercise_folder_moves_redirects_and_copy_recovery(self.cli, "local", self.root)
        with native_server(self.root, self.root / "move-server", "reviewed") as (url, token):
            self.cli.remote("remote", url, token)
            exercise_folder_moves_redirects_and_copy_recovery(self.cli, "remote", self.root, (url, token))

    def test_late_backlinks_shadowed_targets_and_concurrent_replay(self):
        from refactor_workflow import exercise_late_links_and_concurrent_replay
        exercise_late_links_and_concurrent_replay(self.cli, "local", self.root)
        with native_server(self.root, self.root / "late-server", "late") as (url, token):
            self.cli.remote("remote", url, token)
            exercise_late_links_and_concurrent_replay(self.cli, "remote", self.root)

    def test_checkout_moves_preserve_links_history_and_concurrent_edits(self):
        from refactor_checkout_workflow import exercise_checkout_refactor, exercise_directory_publication
        exercise_checkout_refactor(self.cli, "local", self.root)
        with native_server(self.root, self.root / "checkout-server", "tracked") as (url, token):
            self.cli.remote("remote", url, token)
            exercise_directory_publication(self.cli, "remote", self.root, url, token)
            exercise_checkout_refactor(self.cli, "remote", self.root)

    def test_case_only_moves_pull_clean_checkouts_and_resume_pinned_revisions(self):
        from case_move_workflow import exercise_native_case_moves
        exercise_native_case_moves(self.cli, self.root)

    def test_offline_upgrade_preserves_multiple_vaults_grants_and_purged_copy_ancestry(self):
        from native_format_workflow import exercise_migration
        exercise_migration(self.cli, self.root)

    def test_scoped_move_provenance_and_bounded_archive_repair(self):
        from provenance_workflow import exercise_native_provenance
        exercise_native_provenance(self.root)

    def test_http_partial_move_and_killed_cli_resume_without_duplicate_copies(self):
        """A real copy followed by a 409 or process interruption resumes without copying twice."""
        from refactor_workflow import exercise_refactor_recovery
        exercise_refactor_recovery(self.root)


if __name__ == "__main__":
    unittest.main(verbosity=2)
