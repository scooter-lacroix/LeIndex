#!/usr/bin/env python3
"""Deterministic npm publication planning and exact-source recovery controls."""
import hashlib
import io
import json
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch
from urllib.error import HTTPError, URLError
from pathlib import Path

from npm_release_state import PACKAGE, normal_plan, read_registry, release_state
from github_release_state import (check_release, lookup_release, parse_http, parse_remote_tag,
                                  release_admission, require_native_identity)
from npm_recovery import (FILES, REPO, WRAPPER, asset_names, check_assets, check_pack,
                          check_source, check_tag, plan, public_matches)

OLD = "a" * 40
HEAD = "b" * 40
VERSION = "2.2.1"


def registry(latest="1.9.5", *extra):
    return {"name": PACKAGE, "dist-tags": {"latest": latest}, "versions": {
        v: {"name": PACKAGE, "version": v, "dist": {"integrity": "sha512-proof"}}
        for v in (latest, *extra)}}


class PublicationPlanTests(unittest.TestCase):
    def test_exact_public_presence_and_no_downgrade(self):
        self.assertEqual(release_state(VERSION, registry()), "absent")
        self.assertEqual(release_state(VERSION, registry("1.9.5", VERSION)), "present")
        self.assertEqual(release_state(VERSION, registry("2.3.0")), "older")

    def test_wrong_package_or_unknown_is_not_absence(self):
        for data in (None, {}, {"error": "registry unavailable"},
                     {**registry(), "name": "other"}, {"name": PACKAGE, "versions": {}, "dist-tags": {}}):
            with self.subTest(data=data), self.assertRaises(ValueError):
                release_state(VERSION, data)
        for malformed in ("2.2", "v2.2.1", "2.2.01", "2.2.1-rc.1"):
            with self.assertRaises(ValueError):
                release_state(malformed, registry())

    def test_http_failures_never_become_missing_version(self):
        for error in (HTTPError("https://registry.npmjs.org", 404, "not found", None, None),
                      URLError("offline"), TimeoutError("deadline")):
            with patch("npm_release_state.build_opener") as opener:
                opener.return_value.open.side_effect = error
                with self.assertRaises(OSError):
                    read_registry()

    def test_normal_oidc_requires_no_secret_and_legacy_is_optional(self):
        self.assertTrue(normal_plan("oidc", False, "absent", False, False, False)["needs_npm"])
        self.assertFalse(normal_plan("", False, "absent", False, False, False)["needs_npm"])
        self.assertTrue(normal_plan("token", True, "absent", False, False, False)["needs_npm"])
        self.assertFalse(normal_plan("disabled", True, "absent", False, False, False)["needs_npm"])
        with self.assertRaises(ValueError):
            normal_plan("mystery", True, "absent", False, False, False)

    def test_only_npm_missing_on_public_release_does_not_trigger_build(self):
        decision = normal_plan("oidc", False, "absent", True, False, False)
        self.assertEqual(decision["status"], "recovery-required")
        self.assertFalse(decision["needs_npm"])
        self.assertTrue(decision["recovery_required"])
        for crates, pypi in ((True, False), (False, True)):
            self.assertTrue(normal_plan("oidc", False, "absent", True, crates, pypi)["needs_npm"])
        for state in ("present", "older", "unknown"):
            self.assertFalse(normal_plan("oidc", False, state, True, False, False)["needs_npm"])

    def test_historical_source_requires_explicit_recovery(self):
        self.assertEqual(plan(VERSION, OLD, HEAD, "absent", False, False), "plan-only")
        with self.assertRaises(ValueError):
            plan(VERSION, OLD, HEAD, "absent", True, False)
        self.assertEqual(plan(VERSION, OLD, HEAD, "absent", True, True), "publish-historical-unattested")
        self.assertEqual(plan(VERSION, HEAD, HEAD, "absent", True, False), "publish-attested")
        self.assertEqual(plan(VERSION, OLD, HEAD, "present", True, True), "already-present")
        for state in ("older", "unknown"):
            with self.assertRaises(ValueError):
                plan(VERSION, OLD, HEAD, state, True, True)

    def test_tag_peeling_requires_reviewed_local_and_remote_commit(self):
        ref = "refs/tags/v" + VERSION
        check_tag(VERSION, OLD, OLD, OLD + "\t" + ref + "\n")
        check_tag(VERSION, OLD, OLD, HEAD + "\t" + ref + "\n" + OLD + "\t" + ref + "^{}\n")
        for local, remote in ((HEAD, OLD + "\t" + ref), (OLD, HEAD + "\t" + ref),
                              (OLD, ""), (OLD, OLD + "\t" + ref + "\n" + HEAD + "\t" + ref)):
            with self.assertRaises(ValueError):
                check_tag(VERSION, OLD, local, remote)

    def test_public_integrity_and_latest_must_both_match(self):
        self.assertTrue(public_matches(VERSION, "sha512-proof", registry(VERSION)))
        self.assertFalse(public_matches(VERSION, "sha512-other", registry(VERSION)))
        self.assertFalse(public_matches(VERSION, "sha512-proof", registry("2.3.0", VERSION)))


def result(status=None, payload=None, rc=0, raw=None):
    if raw is None:
        raw = "" if status is None else f"HTTP/2.0 {status} Status\r\nContent-Type: application/json\r\n\r\n" + json.dumps(payload)
    return subprocess.CompletedProcess([], rc, stdout=raw, stderr="fixture error")


def release(draft=False, source=OLD, tag="v" + VERSION):
    return {"id": 42, "tag_name": tag, "target_commitish": source, "draft": draft, "prerelease": False}


def repo():
    return {"full_name": REPO, "private": False}


def executor(*responses):
    replies = iter(responses)
    return lambda args: next(replies)


class GitHubReleaseAdmissionTests(unittest.TestCase):
    def test_http200_and_exact404_with_complete_response(self):
        self.assertEqual(parse_http(result(200, release()))[0], 200)
        self.assertEqual(parse_http(result(404, {"message": "Not Found"}, rc=1))[0], 404)

    def test_api_transport_auth_parse_and_other_http_are_uncertain(self):
        for response in (result(rc=1), result(rc=4), result(401, {}, rc=1),
                         result(403, {}, rc=1), result(500, {}, rc=1),
                         result(404, {"message": "Not Found"}, rc=0),
                         result(404, {"message": "unverified"}, rc=1),
                         result(raw="HTTP/2.0 200 OK\n\n{not json",rc=0)):
            with self.subTest(response=response), self.assertRaises(ValueError):
                parse_http(response)
        with self.assertRaises(subprocess.TimeoutExpired):
            lookup_release(VERSION, lambda args: (_ for _ in ()).throw(subprocess.TimeoutExpired(args, 60)))

    def test_exact_404_requires_public_repo_and_complete_draft_listing(self):
        missing = result(404, {"message": "Not Found"}, rc=1)
        identity = result(200, repo())
        listing = result(raw=json.dumps([[]]))
        self.assertIsNone(lookup_release(VERSION, executor(missing, identity, listing)))
        draft = release(draft=True, source=HEAD)
        self.assertEqual(lookup_release(VERSION, executor(missing, identity, result(raw=json.dumps([[draft]])))), draft)
        with self.assertRaises(ValueError):
            lookup_release(VERSION, executor(missing, result(200, {"full_name": "other", "private": False})))
        with self.assertRaises(ValueError):
            lookup_release(VERSION, executor(missing, result(200, {**repo(), "permissions": {"push": False}})))
        with self.assertRaises(ValueError):
            lookup_release(VERSION, executor(missing, identity, result(rc=1)))
        with self.assertRaises(ValueError):
            lookup_release(VERSION, executor(missing, identity, result(raw="{}")))
        with self.assertRaises(ValueError):
            lookup_release(VERSION, executor(missing, identity, result(raw=json.dumps([[draft], [draft]]))))

    def test_public_release_lookup_race_refused(self):
        missing = result(404, {"message": "Not Found"}, rc=1)
        with self.assertRaises(ValueError):
            lookup_release(VERSION, executor(missing, result(200, repo()), result(raw=json.dumps([[release()]]))))

    def test_old_public_tag_not_a_native_build_target(self):
        self.assertEqual(release_admission(VERSION, HEAD, release(), OLD),
                         {"state": "public", "tag_commit": OLD})
        with self.assertRaises(ValueError):
            require_native_identity(OLD, HEAD)
        require_native_identity(HEAD, HEAD)
        require_native_identity(None, HEAD)
        with self.assertRaises(ValueError):
            release_admission(VERSION, HEAD, release(), HEAD)
        with self.assertRaises(ValueError):
            release_admission(VERSION, HEAD, release(), None)

    def test_current_draft_and_missing_refuse_other_commit(self):
        self.assertEqual(release_admission(VERSION, HEAD, release(True, HEAD), None)["state"], "draft")
        self.assertEqual(release_admission(VERSION, HEAD, None, None)["state"], "missing")
        for row in (release(True, OLD), None):
            with self.assertRaises(ValueError):
                release_admission(VERSION, HEAD, row, OLD)

    def test_remote_tag_failure_peeling_and_malformed_refs(self):
        ref = "refs/tags/v" + VERSION
        self.assertIsNone(parse_remote_tag(VERSION, result(raw="")))
        self.assertEqual(parse_remote_tag(VERSION, result(raw=HEAD+"\t"+ref+"\n"+OLD+"\t"+ref+"^{}\n")), OLD)
        for response in (result(rc=128), result(raw=OLD+"\t"+ref+"^{}\n"),
                         result(raw=OLD+"\t"+ref+"\n"+HEAD+"\t"+ref+"\n")):
            with self.assertRaises(ValueError):
                parse_remote_tag(VERSION, response)

    def test_exact_local_remote_release_reconciliation(self):
        ref = "refs/tags/v" + VERSION
        common = (result(raw=HEAD+"\n"), result(200, release()), result(raw=OLD+"\t"+ref+"\n"))
        self.assertEqual(check_release(VERSION, HEAD, executor(*common, result(raw=""), result(raw=OLD+"\n")))["state"], "public")
        with self.assertRaises(ValueError):
            check_release(VERSION, HEAD, executor(*common, result(rc=1)))
        with self.assertRaises(ValueError):
            check_release(VERSION, HEAD, executor(*common, result(raw=""), result(raw=HEAD+"\n")))

    def test_permissions_and_revalidation_gate_source(self):
        root = Path(__file__).resolve().parents[1]
        workflow = (root / ".github/workflows/npm-recovery.yml").read_text()
        plan_job, publish_job = workflow.split("\n  publish:\n", 1)
        self.assertIn("id-token: none", plan_job)
        self.assertNotIn("id-token: write", plan_job)
        self.assertNotIn("npm publish ", plan_job)
        self.assertIn("needs: plan", publish_job)
        self.assertIn("inputs.publish == true", publish_job)
        self.assertIn("id-token: write", publish_job)
        for body in (plan_job, publish_job):
            self.assertIn("run: bash scripts/npm-recovery-verify.sh", body)
        self.assertIn('test "$ACTUAL_INTEGRITY" = "$EXPECTED_INTEGRITY"', publish_job)
        self.assertIn('test "$ACTUAL_ASSETS" = "$EXPECTED_ASSETS"', publish_job)
        self.assertIn('test "$ALLOW_HISTORICAL" = true', publish_job)
        verify = (root / "scripts/npm-recovery-verify.sh").read_text()
        self.assertNotIn("npm publish ", verify)
        normal = (root / ".github/workflows/release.yml").read_text()
        self.assertIn("scripts/github_release_state.py native-build", normal)
        self.assertNotIn("gh release view \"v${VERSION}\" --json isDraft --jq '.isDraft' 2>/dev/null | grep", normal)


class ExactAssetAndPackageTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.stage = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)

    def wrapper(self):
        root = self.stage / WRAPPER
        (root / "bin").mkdir(parents=True)
        (self.stage / "Cargo.toml").write_text('[package]\nversion = "' + VERSION + '"\n')
        manifest = {"name": PACKAGE, "version": VERSION, "private": False,
                    "repository": {"type": "git", "url": "https://github.com/" + REPO + ".git",
                                   "directory": str(WRAPPER)},
                    "files": list(FILES[1:]), "main": "index.js",
                    "bin": {"leindex-mcp": "bin/mcp-wrapper.js"},
                    "scripts": {"postinstall": "node install.js"}}
        (root / "package.json").write_text(json.dumps(manifest))
        for name in FILES[1:]:
            (root / name).write_text(name + "\n")
        for name in ("bin/mcp-wrapper.js", "bin/setup-wrapper.js"):
            (root / name).chmod(0o755)
        return root

    def pack_fixture(self, root, changed=None):
        output = self.stage / "wrapper.tgz"
        with tarfile.open(output, "w:gz") as archive:
            for name in FILES:
                source = (root / name).read_bytes()
                if name == changed:
                    source += b"changed"
                info = tarfile.TarInfo("package/" + name)
                info.size = len(source)
                info.mode = (root / name).stat().st_mode & 0o777
                archive.addfile(info, io.BytesIO(source))
        return output

    def test_exact_tagged_package_and_tampered_archive(self):
        root = self.wrapper()
        self.assertEqual(check_source(VERSION, self.stage), root)
        self.assertTrue(check_pack(VERSION, self.stage, self.pack_fixture(root)).startswith("sha512-"))
        with self.assertRaises(ValueError):
            check_pack(VERSION, self.stage, self.pack_fixture(root, "install.js"))

    def test_tagged_bin_must_stay_executable(self):
        root = self.wrapper()
        (root / "bin/mcp-wrapper.js").chmod(0o644)
        with self.assertRaises(ValueError):
            check_source(VERSION, self.stage)

    def test_source_manifest_and_symlink_refusal(self):
        root = self.wrapper()
        manifest = json.loads((root / "package.json").read_text())
        manifest["publishConfig"] = {"registry": "https://example.invalid"}
        (root / "package.json").write_text(json.dumps(manifest))
        with self.assertRaises(ValueError):
            check_source(VERSION, self.stage)
        del manifest["publishConfig"]
        (root / "package.json").write_text(json.dumps(manifest))
        (root / "index.js").unlink()
        (root / "index.js").symlink_to(root / "install.js")
        with self.assertRaises(ValueError):
            check_source(VERSION, self.stage)

    def assets(self):
        names = asset_names(VERSION)
        data = self.stage / "assets"
        data.mkdir()
        sums = []
        for name in sorted(names):
            content = name.encode()
            (data / name).write_bytes(content)
            sums.append(hashlib.sha256(content).hexdigest() + "  " + name)
        (data / "SHA256SUMS").write_text("\n".join(sums) + "\n")
        release = {"id": 42, "tag_name": "v" + VERSION, "target_commitish": OLD,
                   "draft": False, "prerelease": False, "assets": []}
        for i, path in enumerate(sorted(data.iterdir())):
            release["assets"].append({"name": path.name, "id": i + 1, "state": "uploaded",
                "size": path.stat().st_size, "digest": "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest(),
                "browser_download_url": "https://github.com/" + REPO + "/releases/download/v" + VERSION + "/" + path.name})
        return data, release

    def test_native_asset_integrity_and_published_identity(self):
        directory, release = self.assets()
        self.assertEqual(len(check_assets(VERSION, OLD, release, directory)["assets"]), 5)
        name = next(iter(asset_names(VERSION)))
        (directory / name).write_bytes(b"x" * (directory / name).stat().st_size)
        with self.assertRaises(ValueError):
            check_assets(VERSION, OLD, release, directory)

    def test_draft_wrong_source_and_duplicates_refused(self):
        directory, release = self.assets()
        for patch in ({"draft": True}, {"target_commitish": HEAD},
                      {"assets": release["assets"] + [release["assets"][0]]}):
            with self.subTest(patch=patch), self.assertRaises(ValueError):
                check_assets(VERSION, OLD, {**release, **patch}, directory)


if __name__ == "__main__":
    unittest.main()
