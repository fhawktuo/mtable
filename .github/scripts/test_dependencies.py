import base64
import io
import os
import re
from pathlib import Path
import unittest
from unittest.mock import patch
import zipfile

import dependencies as dep


class DependencyPolicy(unittest.TestCase):
    def setUp(self):
        self.env = patch.dict(os.environ, GITHUB_REPOSITORY="owner/repo", APP_SLUG="app",
                              APP_TOKEN="unused", GITHUB_REF="refs/heads/main", GITHUB_SHA="base")
        self.env.start()
        self.addCleanup(self.env.stop)
        self.pr = dict(number=7, user={"login": dep.BOT}, state="open", draft=False, labels=[],
                       head=dict(ref="dependabot/cargo/example", sha="head", repo={"full_name": "owner/repo"}),
                       base=dict(ref="main", sha="base"), commits=1, mergeable=True, mergeable_state="clean")
        self.update = self.commit("head", "base", dep.BOT, "Cargo.lock")
        self.follow = self.commit("notice", "head", "app[bot]", dep.NOTICE)
        self.raw = (Path(__file__).resolve().parents[2] / dep.NOTICE).read_bytes()
        first = re.search(rb"\ncargo (\S+@)[0-9][^ \n]+ ", self.raw)
        self.changed = self.raw.replace(first.group().strip(), b"cargo " + first[1] + b"123.0.0")
        self.sync = self.commit("sync", "head", "app[bot]", "from-main")
        self.sync["parents"].append(dict(sha="base"))
        self.sync["commit"]["message"] = "Merge branch 'main' into dependabot/cargo/example"
        self.files = self.update["files"].copy()
        self.writes = []
        self.api = patch.object(dep, "api", side_effect=self.respond)
        self.api.start()
        self.addCleanup(self.api.stop)

    @staticmethod
    def commit(sha, parent, author, path):
        return dict(sha=sha, parents=[dict(sha=parent)], author=dict(login=author),
                    committer=dict(login="web-flow"), files=[dict(filename=path, status="modified")],
                    commit=dict(verification={"verified": True}, message=dep.TITLE))

    def respond(self, path, *, body=None, app=False, **kwargs):
        if body is not None:
            self.assertTrue(app)
            if path.endswith("/update-branch"):
                self.assertEqual(kwargs["method"], "PUT")
            self.writes.append((path, body))
            if path == "graphql":
                return {"data": {"createCommitOnBranch": {"commit": {"oid": "notice"}}}}
            return {"merged": True}
        return {
            "branches/main": {"commit": {"sha": "base"}},
            "pulls/7": self.pr, "commits/head": self.update, "commits/notice": self.follow,
            "commits/sync": self.sync, "pulls/7/files?per_page=100": self.files,
            f"contents/{dep.NOTICE}?ref=sync": {"content": base64.b64encode(self.raw)},
            f"contents/{dep.NOTICE}?ref=base": {"content": base64.b64encode(self.raw)},
            f"contents/{dep.NOTICE}?ref=notice": {"content": base64.b64encode(self.changed)},
            "pulls/7/reviews?per_page=100": [],
        }[path]

    def reconcile(self, data=None, apply=True):
        with patch.object(dep, "run_for", return_value=123), \
                patch.object(dep, "generated_notice", return_value=data or self.raw):
            return dep.reconcile(self.pr, "base", apply)

    def test_only_our_bot_and_repo(self):
        self.assertTrue(dep.eligible(self.pr, "owner/repo"))
        for override in (dict(user={"login": "visitor"}), dict(state="closed"), dict(base={"ref": "dev"}),
                         dict(head=dict(ref="dependabot/cargo/a", repo=None))):
            self.assertFalse(dep.eligible({**self.pr, **override}, "owner/repo"))
        self.assertFalse(dep.eligible(self.pr, "another/repo"))

    def test_actions_and_extra_files_need_review(self):
        for path in (".github/workflows/ci.yml", "scripts/test.js", dep.NOTICE):
            self.update["files"].append(dict(filename=path, status="modified"))
            with self.assertRaises(dep.Review):
                self.reconcile()
            self.update["files"].pop()
        self.assertFalse(self.writes)

    def test_workspace_member_update(self):
        # Same dependency in multiple member manifests, as in the base64 PR.
        members = ["api", "db", "flow", "notify", "worker"]
        for member in members:
            self.update["files"].append(dict(filename=f"crates/mt-{member}/Cargo.toml", status="modified"))

        def contents(path):
            version = "0.23" if path.endswith("?ref=head") else "0.22"
            data = f'[dependencies]\nbase64 = "{version}"'.encode()
            return dict(type="file", encoding="base64", content=base64.b64encode(data))

        with patch.dict(os.environ, GITHUB_SHA="other"), patch.object(dep, "api", side_effect=contents) as api:
            self.assertEqual(dep.validate_commits(self.pr, [self.update], "app[bot]"), "base")
            self.assertEqual(api.call_count, len(members) * 2)

    def test_manifest_changes_are_version_only(self):
        def shape(version, extra=""):
            raw = f'[dependencies]\nfoo = {{ version = "{version}", features = ["fs"] }}\n{extra}'
            return dep.cargo_shape(raw.encode(), False)

        self.assertEqual(shape("0.22"), shape("0.23"))
        for extra in ('bar = "1"', '[package]\nbuild = "run.rs"', '[features]\ndefault = ["bar"]'):
            self.assertNotEqual(shape("0.22"), shape("0.23", extra))
        self.assertNotEqual(shape("0.22"), dep.cargo_shape(
            b'[dependencies]\nfoo = { version = "0.23", features = ["net"] }', False))
        self.assertEqual(dep.cargo_shape(b'[workspace.dependencies]\nfoo = "1"', True),
                         dep.cargo_shape(b'[workspace.dependencies]\nfoo = "2"', True))
        self.assertNotEqual(dep.cargo_shape(b'[workspace.package]\nversion = "1"', True),
                            dep.cargo_shape(b'[workspace.package]\nversion = "2"', True))

    def test_untrusted_paths_and_new_members_still_require_review(self):
        for path in ("crates/mt-new/Cargo.toml", "crates/mt-api/src/lib.rs", "../Cargo.toml",
                     "crates/mt-api/other/Cargo.toml", "crates/mt-api/../../Cargo.toml"):
            change = dict(filename=path, status="modified")
            with self.assertRaises(dep.Review):
                dep.validate_commits(self.pr, [{**self.update, "files": self.update["files"] + [change]}],
                                     "app[bot]")
        with patch.object(dep, "api") as api:
            api.return_value = dict(type="file", encoding="base64",
                                    content=base64.b64encode(b'[package]\nbuild = "run.rs"'))
            with patch.dict(os.environ, GITHUB_SHA="base"), self.assertRaises(dep.Review):
                dep.check_manifest("crates/mt-api/Cargo.toml", "base", "head")

    def test_failed_review_is_not_synced_on_unrelated_pushes(self):
        self.update["parents"][0]["sha"] = "old"
        self.pr["labels"] = [{"name": dep.REVIEW}]
        with patch.object(dep, "run_for", side_effect=dep.Review("failed")), self.assertRaises(dep.Review):
            dep.reconcile(self.pr, "base", True)
        self.assertFalse(self.writes)
        with self.assertRaises(dep.Wait):
            self.reconcile()
        self.assertEqual(self.writes, [("pulls/7/update-branch", {"expected_head_sha": "head"})])

    def test_unsigned_or_human_commits_never_merge(self):
        for change in (dict(author={"login": "other"}), dict(commit={"verification": {"verified": False}})):
            with self.assertRaises(dep.Review):
                dep.validate_commits(self.pr, [{**self.update, **change}], "app[bot]")

    def test_conflicts_and_holds(self):
        self.pr["mergeable"] = False
        with self.assertRaises(dep.Review):
            self.reconcile()
        self.pr["labels"] = [{"name": "hold"}]
        with self.assertRaises(dep.Wait):
            self.reconcile()
        self.assertFalse(self.writes)

    def test_outdated_requests_sync_only(self):
        self.update["parents"][0]["sha"] = "old"
        with self.assertRaises(dep.Wait):
            self.reconcile()
        self.assertEqual(self.writes, [("pulls/7/update-branch", {"expected_head_sha": "head"})])

    def synced_pr(self):
        self.update["parents"][0]["sha"] = "old"
        self.pr.update(commits=2, changed_files=1)
        self.pr["head"]["sha"] = "sync"

    def test_synced_head_requires_fresh_checks(self):
        self.synced_pr()
        with patch.object(dep, "run_for", side_effect=[123, dep.Wait("building")]) as run, \
                patch.object(dep, "generated_notice", return_value=self.raw), self.assertRaises(dep.Wait):
            dep.reconcile(self.pr, "base", True)
        self.assertEqual([c.args[:3] for c in run.call_args_list],
                         [(name, self.pr["head"]["ref"], "sync") for name in ("dependency-notices", "release")])
        self.assertFalse(self.writes)
        self.assertEqual(self.reconcile(), "merge")
        self.assertEqual(self.writes, [("pulls/7/merge", {"sha": "sync", "merge_method": "merge"})])

    def test_sync_can_be_followed_by_notice_and_retest(self):
        self.synced_pr()
        with self.assertRaises(dep.Wait):
            self.reconcile(self.changed)
        self.assertEqual(self.writes[0][1]["variables"]["input"]["expectedHeadOid"], "sync")
        self.pr.update(commits=3, changed_files=2)
        self.pr["head"]["sha"] = "notice"
        self.follow["parents"][0]["sha"] = "sync"
        self.files += self.follow["files"]
        self.assertEqual(self.reconcile(self.changed), "merge")
        with self.assertRaisesRegex(dep.Review, "drift"):
            self.reconcile()

    def test_multiple_syncs_must_come_from_main(self):
        self.synced_pr()
        self.pr["commits"] = 3
        earlier = self.commit("earlier", "head", "app[bot]", "older-main-file")
        earlier["parents"].append(dict(sha="prior"))
        self.sync["parents"][0]["sha"] = "earlier"
        commits = [self.update, earlier, self.sync]
        for status in ("diverged", "behind"):
            with self.subTest(status=status), patch.object(dep, "api", return_value={"status": status}), \
                    self.assertRaisesRegex(dep.Review, "outside main"):
                dep.validate_commits(self.pr, commits, "app[bot]")
        with patch.object(dep, "api", side_effect=[{"status": "ahead"}, self.files]) as api:
            self.assertEqual(dep.validate_commits(self.pr, commits, "app[bot]"), "base")
            self.assertEqual(api.call_args_list[0].args, ("compare/prior...base?per_page=1",))

    def test_sync_after_notice_compares_against_current_pr(self):
        self.synced_pr()
        self.pr.update(commits=3, changed_files=2)
        self.files += self.follow["files"]
        self.sync["parents"][0]["sha"] = "notice"

        def read(path, **kwargs):
            if path == f"contents/{dep.NOTICE}?ref=sync":
                return {"content": base64.b64encode(self.changed)}
            return self.respond(path, **kwargs)

        with patch.object(dep, "api", side_effect=read), self.assertRaises(dep.Wait):
            self.reconcile(self.raw)
        self.assertEqual(self.writes[0][1]["variables"]["input"]["expectedHeadOid"], "sync")

    def test_sync_must_be_verified_and_linked_to_update(self):
        self.synced_pr()
        for change in (dict(author={"login": "visitor"}), dict(committer=None),
                       dict(commit={"verification": {"verified": False}}),
                       dict(parents=[dict(sha="unrelated"), dict(sha="base")])):
            with self.assertRaises(dep.Review):
                dep.validate_commits(self.pr, [self.update, {**self.sync, **change}], "app[bot]")
        self.assertFalse(self.writes)

    def test_sync_rechecks_effective_file_list(self):
        self.synced_pr()
        self.pr["changed_files"] = 2
        for extra in ([], [dict(filename=dep.NOTICE, status="modified")],
                      [dict(filename="Cargo.toml", status="modified")],
                      [dict(filename="Cargo.lock", status="renamed")]):
            self.files = self.update["files"] + extra
            with self.assertRaisesRegex(dep.Review, "after sync"):
                self.reconcile()
        self.assertFalse(self.writes)

    def test_sync_defers_if_mergeability_unknown_or_in_dry_run(self):
        self.update["parents"][0]["sha"] = "old"
        with self.assertRaises(dep.Wait):
            self.reconcile(apply=False)
        self.pr["mergeable"] = None
        with self.assertRaises(dep.Wait):
            self.reconcile()
        self.assertFalse(self.writes)

    def test_no_merge_until_new_head_retested(self):
        with self.assertRaises(dep.Wait):
            self.reconcile(self.changed)
        self.assertEqual(len(self.writes), 1)
        path, payload = self.writes[0]
        self.assertEqual(path, "graphql")
        details = payload["variables"]["input"]
        self.assertEqual(details["expectedHeadOid"], "head")
        self.assertEqual([f["path"] for f in details["fileChanges"]["additions"]], [dep.NOTICE])
        self.pr["commits"] = 2
        self.pr["head"]["sha"] = "notice"
        with self.assertRaises(dep.Review):
            self.reconcile()
        self.reconcile(self.changed)
        self.assertEqual(self.writes[-1], ("pulls/7/merge", {"sha": "notice", "merge_method": "merge"}))
        self.follow["author"]["login"] = "visitor"
        with self.assertRaises(dep.Review):
            self.reconcile(self.changed)

    def test_dry_run_never_writes(self):
        self.assertEqual(self.reconcile(apply=False), "merge")
        with self.assertRaises(dep.Wait):
            self.reconcile(self.changed, apply=False)
        self.assertFalse(self.writes)

    def test_changed_license_or_corrupt_file(self):
        for data in (b"invalid", self.raw + b"extra conditions", self.raw.replace(b"MIT", b"XYZ")):
            with self.assertRaises(dep.Review):
                self.reconcile(data)
        self.assertFalse(self.writes)

    def test_no_archive_extraction(self):
        for filename in ("../workflow.yml", "foo.txt", dep.NOTICE):
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w") as z:
                z.writestr(filename, b"data")
            info = dict(name="dependency-notices", id=2, expired=False, size_in_bytes=128)
            with patch.object(dep, "api", side_effect=[dict(artifacts=[info]), buf.getvalue()]):
                if filename == dep.NOTICE:
                    self.assertEqual(dep.generated_notice(1), b"data")
                else:
                    with self.assertRaises(dep.Review):
                        dep.generated_notice(1)

    def test_requires_six_successes_for_exact_revision(self):
        run = dict(status="completed", event="pull_request", head_sha="head", head_branch="branch",
                   path=".github/workflows/release.yml", head_repository=dict(full_name="owner/repo"),
                   conclusion="success", id=12)
        good = [dict(name=name, conclusion="success") for name in dep.CHECKS]

        def check(details, jobs):
            with patch.object(dep, "api", side_effect=[dict(workflow_runs=[details]), dict(jobs=jobs)]):
                return dep.run_for("release", "branch", "head", "pull_request", dep.CHECKS)

        self.assertEqual(check(run, good), 12)
        for change in ({"conclusion": "failure"}, {"head_sha": "old"}, {"event": "workflow_dispatch"},
                       {"path": "other"}, {"head_repository": {"full_name": "fork/repo"}}):
            with self.assertRaises(dep.Review):
                check({**run, **change}, good)
        for jobs in (good[:-1], good + good, good[:-1] + [{**good[-1], "conclusion": "skipped"}]):
            with self.assertRaises(dep.Review):
                check(run, jobs)
        with self.assertRaises(dep.Wait):
            check({**run, "status": "in_progress"}, good)

    def test_behind_pr_with_old_snapshot_is_synchronized(self):
        self.pr["base"]["sha"] = "old"
        self.pr["mergeable_state"] = "behind"
        self.pr["labels"] = [{"name": dep.REVIEW}]
        self.update["parents"][0]["sha"] = "old"

        def queue(path, **kwargs):
            if path == "":
                return {"allow_auto_merge": True}
            if path.startswith("pulls?"):
                return [self.pr]
            return self.respond(path, **kwargs)

        with patch.object(dep, "api", side_effect=queue), patch.dict(os.environ, APPLY="true"), \
                patch.object(dep, "run_for"), patch("builtins.print"):
            dep.main()
        self.assertEqual(self.writes, [("pulls/7/update-branch", {"expected_head_sha": "head"})])

    def test_live_main_advancing_during_validation_stops_writes(self):
        def advanced(path, **kwargs):
            if path == "branches/main":
                return {"commit": {"sha": "new"}}
            return self.respond(path, **kwargs)

        with patch.object(dep, "api", side_effect=advanced):
            with self.assertRaisesRegex(dep.Wait, "main advanced"):
                self.reconcile()
            with self.assertRaisesRegex(dep.Wait, "main advanced"):
                self.reconcile(self.changed)
            self.update["parents"][0]["sha"] = "old"
            with self.assertRaisesRegex(dep.Wait, "main advanced"):
                self.reconcile()
        self.assertFalse(self.writes)

    def test_refresh_before_writes(self):
        for changed in ({"draft": True}, {"head": {"sha": "other"}},
                        {"base": {"sha": "new", "ref": "main"}}, {"labels": [{"name": "hold"}]}):
            with patch.object(dep, "api", return_value={**self.pr, **changed}):
                with self.assertRaises(dep.Wait):
                    dep.current(self.pr, "base")


if __name__ == "__main__":
    unittest.main()
