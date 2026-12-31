"""Run with python3 -B -m unittest discover -s .github/scripts (Python 3.11+)."""
import unittest
from unittest.mock import patch

import release


REPO = "example/mtable"
SHA = "a" * 40
RUN = dict(event="push", head_branch="main", head_sha=SHA,
           head_repository={"full_name": REPO}, conclusion="success")


def published(tag, **overrides):
    return dict({"tag_name": tag, "draft": False, "prerelease": False}, **overrides)


class ReleaseTests(unittest.TestCase):
    def check(self, *, status="identical", runs=None, pages=None, tag="v1.10.0"):
        responses = [
            {"status": status},
            {"workflow_runs": [RUN] if runs is None else runs},
            pages if pages is not None else [[published("v1.9.9")]],
        ]
        with patch.object(release, "api", side_effect=responses) as query:
            release.check(REPO, tag, SHA, "1.10.0")
            self.assertEqual(query.call_args.args[1:], ("--paginate", "--slurp"))

    def test_verified_main_and_numeric_versions(self):
        self.check()
        self.check(status="ahead", runs=[dict(RUN, event="workflow_dispatch")])
        self.check(pages=[[]])

    def test_bad_tag_or_workspace_mismatch(self):
        for tag in ("1.10.0", "v1.10.0-rc1", "v1.010.0", "v1.10.1", "v1.10.0\n"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                self.check(tag=tag)

    def test_reject_unmerged_and_diverged_commits(self):
        for status in ("behind", "diverged"):
            with self.subTest(status=status), self.assertRaises(ValueError):
                self.check(status=status)

    def test_only_latest_matching_main_run_counts(self):
        for runs in ([], [dict(RUN, head_sha="b" * 40)], [dict(RUN, head_branch="dev")],
                     [dict(RUN, event="pull_request")], [dict(RUN, head_repository=None)],
                     [dict(RUN, head_repository={"full_name": "another/mtable"})],
                     [dict(RUN, conclusion=None), RUN], [dict(RUN, conclusion="failure"), RUN]):
            with self.subTest(runs=runs), self.assertRaises(ValueError):
                self.check(runs=runs)

    def test_recheck_after_another_publish_and_reject_duplicates(self):
        self.check()
        for other in (published("v1.10.0"), published("v1.10.0", draft=True),
                      published("v1.10.1"), published("v2.0.0")):
            with self.subTest(other=other), self.assertRaises(ValueError):
                self.check(pages=[[published("v1.0.0")], [other]])

    def test_ignore_other_drafts_and_prereleases(self):
        self.check(pages=[[published("v2.0.0", draft=True), published("v2.0.0-rc1"),
                           published("v2.0.0", prerelease=True)]])

    def test_query_error_stops_publication(self):
        with patch.object(release, "api", side_effect=OSError), self.assertRaises(OSError):
            release.check(REPO, "v1.10.0", SHA, "1.10.0")

    def test_notes_pin_downloads_and_image(self):
        digest = "sha256:" + "a" * 64
        notes = release.notes(REPO, "v1.10.0", digest)
        self.assertIn("ghcr.io/example/mtable@" + digest, notes)
        for file in ("mtable-linux-amd64.tar.gz", "mtable-linux-arm64.tar.gz", "SHA256SUMS"):
            self.assertIn(f"https://github.com/{REPO}/releases/download/v1.10.0/{file}", notes)
        for kind in ("linux", "image"):
            for arch in ("amd64", "arm64"):
                self.assertIn(f"/releases/download/v1.10.0/mtable-{kind}-{arch}.cdx.json", notes)
        self.assertIn(".sigstore.json", notes)
        with self.assertRaises(ValueError):
            release.notes(REPO, "v1.10.0", "latest")
