import unittest
from unittest.mock import patch

import review


def metadata(version="1.2.3", kind="patch"):
    return (f"- dependency-name: library\n  dependency-version: {version}\n"
            f"  update-type: version-update:semver-{kind}\n")


def message(entries):
    return "Update libraries\n---\nupdated-dependencies:\n" + entries + "...\n"


class ReviewTests(unittest.TestCase):
    def test_versions(self):
        for version, kind, allowed in [
            ("1.2.3", "patch", True), ("0.2.3", "patch", True),
            ("1.2.0", "minor", True), ("2.0.0", "major", False),
            ("0.2.0", "minor", False), ("0.0.2", "patch", False),
            ("1.2.3-rc.1", "patch", False), ("1.2.3", "unknown", False),
        ]:
            with self.subTest(version=version, kind=kind):
                entries = metadata() + metadata(version, kind)
                self.assertEqual(review.compatible(message(entries)), allowed)
        self.assertFalse(review.compatible(message("")))
        self.assertFalse(review.compatible("Bump library from 1.1.1 to 1.1.2"))

    def setUp(self):
        bot = {"id": 49699333, "login": "dependabot[bot]"}
        self.pr = {
            "head": {"repo": {"full_name": "org/project"}, "sha": "new",
                     "ref": "dependabot/cargo/test"},
            "base": {"ref": "main", "sha": "old"}, "state": "open",
            "draft": False, "user": bot, "commits": 1, "changed_files": 1,
            "mergeable_state": "clean", "mergeable": True,
        }
        self.run = {"pull_requests": [{"number": 1, "base": {"sha": "old"}}],
                    "head_sha": "new"}
        self.data = {
            "pulls/1": self.pr,
            "pulls/1/commits": [{
                "sha": "new", "author": bot, "parents": [{"sha": "old"}],
                "commit": {"verification": {"verified": True}, "message": message(metadata())},
            }],
            "pulls/1/files": [{"filename": "Cargo.lock", "status": "modified"}],
            "branches/main": {"protected": True, "commit": {"sha": "old"}},
            "rules/branches/main": [
                {"type": "pull_request"},
                {"type": "required_status_checks", "parameters": {
                    "strict_required_status_checks_policy": True,
                    "required_status_checks": [{"context": c, "integration_id": 15368}
                                               for c in review.REQUIRED],
                }},
            ],
            "commits/new/check-runs?per_page=100": {
                "total_count": 1,
                "check_runs": [{"name": "CodeQL", "app": {"id": 57789}, "conclusion": "success"}],
            },
            "pulls/1/reviews": {}, "pulls/1/merge": {"merged": True},
        }
        runs = []
        for index, (path, names) in enumerate(review.CHECKS.items()):
            runs.append(dict(self.run, path=path, id=index, conclusion="success"))
            self.data[f"actions/runs/{index}/jobs?per_page=100"] = {
                "jobs": [{"name": name, "conclusion": "success"} for name in names],
                "total_count": len(names),
            }
        self.data["actions/runs?event=pull_request&head_sha=new&per_page=100"] = {
            "workflow_runs": runs, "total_count": len(runs),
        }

    def writes(self):
        with patch.object(review, "api", side_effect=lambda path, *a, **kw: self.data[path]) as api, \
                patch.object(review.time, "sleep"):
            review.review(self.run, "org/project")
            return [(c.args, c.kwargs) for c in api.call_args_list if len(c.args) > 1]

    def test_pins_both_writes_to_tested_commit(self):
        self.assertEqual(self.writes(), [
            (("pulls/1/reviews", "POST"), {"event": "APPROVE", "commit_id": "new"}),
            (("pulls/1/merge", "PUT"), {"sha": "new", "merge_method": "squash"}),
        ])

    def test_indirect_go_patch(self):
        self.pr["changed_files"] = 2
        self.data["pulls/1/commits"][0]["commit"]["message"] = "Indirect update"
        mod = {"filename": review.GO_MOD, "status": "modified", "additions": 1, "deletions": 1}
        sums = {"filename": "differential/go-driver/go.sum", "status": "modified"}
        self.data["pulls/1/files"] = [mod, sums]
        for old, new, allowed in [
            ("1.1.0", "1.1.1", True), ("1.1.0", "1.2.0", True),
            ("1.1.0", "2.0.0", False), ("0.2.1", "0.3.0", False),
            ("1.1.1", "1.1.0", False), ("1.1.1", "1.1.2-rc.1", False),
        ]:
            mod["patch"] = f"-\texample.org/a v{old} // indirect\n+\texample.org/a v{new} // indirect"
            self.assertEqual(bool(self.writes()), allowed)

    def test_reject_unsafe(self):
        for obj, key, change in [
            (self.pr["head"]["repo"], "full_name", "fork/project"),
            (self.pr["head"], "sha", "replaced"),
            (self.pr["user"], "id", 1), (self.pr, "commits", 2),
            (self.data["branches/main"], "protected", False),
            (self.data["rules/branches/main"][1]["parameters"], "required_status_checks", []),
            (self.data["rules/branches/main"][1]["parameters"], "strict_required_status_checks_policy", False),
            (self.data["commits/new/check-runs?per_page=100"]["check_runs"][0], "conclusion", "failure"),
            (self.data["commits/new/check-runs?per_page=100"]["check_runs"][0]["app"], "id", 1),
            (self.data["branches/main"]["commit"], "sha", "moved"),
            (self.data["pulls/1/files"][0], "filename", "build.sh"),
            (self.data["pulls/1/commits"][0]["commit"]["verification"], "verified", False),
            (self.data["actions/runs/0/jobs?per_page=100"]["jobs"][0], "conclusion", "skipped"),
            (self.data["actions/runs/1/jobs?per_page=100"], "jobs", []),
        ]:
            with self.subTest(key=key), patch.dict(obj, {key: change}):
                self.assertEqual(self.writes(), [])


if __name__ == "__main__":
    unittest.main()
