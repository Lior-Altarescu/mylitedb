"""Review signed Dependabot updates using GitHub metadata only."""
import json
import os
import re
import subprocess
import time

CHECKS = {
    ".github/workflows/security.yml": {"audit"},
    ".github/workflows/differential.yml": {
        "bindings", "compare (8.4.10)", "compare (9.7.4)",
        "compare (26.7.0)", "compare (26.10.0)",
    },
}
FILES = {
    "package.json", "package-lock.json",
    "integration/package.json", "integration/package-lock.json",
    "Cargo.toml", "Cargo.lock", "wire/Cargo.toml",
}


def api(path, method="GET", **fields):
    repo = os.environ["GITHUB_REPOSITORY"]
    args = ["gh", "api", "--method", method, f"repos/{repo}/{path}"]
    for key, value in fields.items():
        args.extend(["-f", f"{key}={value}"])
    return json.loads(subprocess.check_output(args))


def bot(user):
    return user and user["login"] == "dependabot[bot]" and user["id"] == 49699333


def compatible(message):
    # Only the verified commit's structured metadata, never the editable PR body.
    if message.count("\n---\nupdated-dependencies:\n") != 1:
        return False
    data = message.split("\n---\nupdated-dependencies:\n")[1]
    if "\n...\n" not in data:
        return False
    entries = data.split("\n...\n")[0].split("- dependency-name: ")
    if entries[0] or len(entries) < 2:
        return False
    for entry in entries[1:]:
        versions = re.findall(r"^  dependency-version: (.+)$", entry, re.M)
        kinds = re.findall(r"^  update-type: (.+)$", entry, re.M)
        if len(versions) != 1 or not re.fullmatch(r"\d+\.\d+\.\d+", versions[0]):
            return False
        if kinds == ["version-update:semver-patch"] and not versions[0].startswith("0.0."):
            continue
        if kinds != ["version-update:semver-minor"] or versions[0].startswith("0."):
            return False
    return True


def eligible(pr, repo, sha):
    return (
        bot(pr["user"]) and pr["state"] == "open" and not pr["draft"]
        and pr["base"]["ref"] == "main" and pr["head"]["repo"]["full_name"] == repo
        and pr["head"]["ref"].startswith("dependabot/") and pr["head"]["sha"] == sha
        and pr["commits"] == 1 and 0 < pr["changed_files"] <= len(FILES)
    )


def passed(number, sha, base):
    runs = api(f"actions/runs?event=pull_request&head_sha={sha}&per_page=100")
    if runs["total_count"] != len(runs["workflow_runs"]):
        return False
    seen = set()
    for run in runs["workflow_runs"]:
        path = run["path"]
        if path not in CHECKS:
            continue
        if (run["conclusion"] != "success" or run["head_sha"] != sha or
                not any(p["number"] == number and p["base"]["sha"] == base
                        for p in run["pull_requests"])):
            return False
        jobs = api(f"actions/runs/{run['id']}/jobs?per_page=100")
        if (len(jobs["jobs"]) != jobs["total_count"] or
                any(j["conclusion"] != "success" for j in jobs["jobs"]) or
                {j["name"] for j in jobs["jobs"]} != CHECKS[path]):
            return False
        seen.add(path)
    return seen == CHECKS.keys()


def review(run, repo):
    if len(run["pull_requests"]) != 1:
        return
    number = run["pull_requests"][0]["number"]
    sha = run["head_sha"]
    path = f"pulls/{number}"
    pr = api(path)
    if not eligible(pr, repo, sha):
        return
    base = pr["base"]["sha"]
    commits = api(path + "/commits")
    if len(commits) != 1:
        return
    change = commits[0]
    if not (change["sha"] == sha and bot(change["author"]) and
            change["commit"]["verification"]["verified"] and
            [p["sha"] for p in change["parents"]] == [base] and
            compatible(change["commit"]["message"])):
        return
    files = api(path + "/files")
    if len(files) != pr["changed_files"] or any(
        f["filename"] not in FILES or f["status"] != "modified" for f in files
    ):
        return
    if not passed(number, sha, base):
        return
    branch = api("branches/main")
    if branch["commit"]["sha"] != base:
        return
    required = branch.get("protection", {}).get("required_status_checks") or {}
    contexts = set(required.get("contexts", []))
    if not (branch["protected"] and
            set.union(*CHECKS.values()) <= contexts):
        print("Enable branch protection with required reviews and strict CI before automatic merges.")
        return
    api(path + "/reviews", "POST", event="APPROVE", commit_id=sha)
    for _ in range(5):
        time.sleep(3)
        current = api(path)
        if not eligible(current, repo, sha) or current["base"]["sha"] != base:
            return
        if current["mergeable_state"] == "clean" and current["mergeable"]:
            result = api(path + "/merge", "PUT", sha=sha, merge_method="squash")
            if not result["merged"]:
                raise RuntimeError("GitHub declined the merge")
            return


if __name__ == "__main__":
    with open(os.environ["GITHUB_EVENT_PATH"]) as event:
        review(json.load(event)["workflow_run"], os.environ["GITHUB_REPOSITORY"])
