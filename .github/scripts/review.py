"""Review signed Dependabot updates using GitHub metadata only."""
import json
import os
import re
import subprocess
import time

BUILD = ".github/workflows/build.yml"
CHECKS = {
    BUILD: {
        "version", "package", "wasm",
        "native (ubuntu-latest, linux-x64)",
        "native (ubuntu-24.04-arm, linux-arm64)",
        "native (windows-latest, win32-x64)",
        "native (macos-15-intel, darwin-x64, true)",
    },
    ".github/workflows/security.yml": {"audit"},
    ".github/workflows/differential.yml": {
        "bindings", "compare (8.4.10)", "compare (9.7.4)",
        "compare (26.7.0)", "compare (26.10.0)",
    },
}
REQUIRED = {"audit", "bindings", "version", "package"} | CHECKS[".github/workflows/differential.yml"]
GO_MOD = "differential/go-driver/go.mod"
GO_FILES = {GO_MOD, "differential/go-driver/go.sum"}
FILES = GO_FILES | {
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


def compatible_go(files):
    # Indirect security updates can lack update-type. Verify the actual diff
    # and require a single patch or stable minor bump of the same module.
    if {f["filename"] for f in files} != GO_FILES:
        return False
    mod = next(f for f in files if f["filename"] == GO_MOD)
    if mod.get("additions") != 1 or mod.get("deletions") != 1:
        return False
    lines = re.findall(r"^([-+])\s*([\w./~-]+) v(\d+)\.(\d+)\.(\d+)( // indirect)?$",
                       mod.get("patch", ""), re.M)
    if len(lines) != 2:
        return False
    old, new = lines
    if old[0] != "-" or new[0] != "+" or old[1] != new[1] or old[5] != new[5]:
        return False
    a, b = (tuple(map(int, row[2:5])) for row in lines)
    return a < b and a[0] == b[0] and (a[0] > 0 or a[1] == b[1] > 0)


def protected(base):
    branch = api("branches/main")
    if not branch["protected"] or branch["commit"]["sha"] != base:
        return False
    # The legacy branch protection endpoint omits repository rulesets.
    rules = api("rules/branches/main")
    if not any(rule["type"] == "pull_request" for rule in rules):
        return False
    for rule in rules:
        if rule["type"] != "required_status_checks":
            continue
        policy = rule["parameters"]
        contexts = {c["context"] for c in policy["required_status_checks"]
                    if c.get("integration_id") == 15368}
        if policy.get("strict_required_status_checks_policy") and REQUIRED <= contexts:
            return True
    return False


def scanned(sha):
    checks = api(f"commits/{sha}/check-runs?per_page=100")
    rows = checks["check_runs"]
    return (len(rows) == checks["total_count"]
            and all(c["conclusion"] == "success" for c in rows)
            and any(c["name"] == "CodeQL" and c["app"]["id"] == 57789 for c in rows))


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
            [p["sha"] for p in change["parents"]] == [base]):
        return
    files = api(path + "/files")
    if len(files) != pr["changed_files"] or any(
        f["filename"] not in FILES or f["status"] != "modified" for f in files
    ):
        return
    if any(f["filename"] in GO_FILES for f in files):
        if not compatible_go(files):
            return
    elif not compatible(change["commit"]["message"]):
        return
    if not passed(number, sha, base) or not scanned(sha) or not protected(base):
        return
    api(path + "/reviews", "POST", event="APPROVE", commit_id=sha)
    for _ in range(5):
        time.sleep(3)
        current = api(path)
        if not eligible(current, repo, sha) or current["base"]["sha"] != base:
            return
        if current["mergeable_state"] == "clean" and current["mergeable"]:
            if not protected(base) or not scanned(sha):
                return
            result = api(path + "/merge", "PUT", sha=sha, merge_method="squash")
            if not result["merged"]:
                raise RuntimeError("GitHub declined the merge")
            return


if __name__ == "__main__":
    with open(os.environ["GITHUB_EVENT_PATH"]) as event:
        run = json.load(event).get("workflow_run")
    repo = os.environ["GITHUB_REPOSITORY"]
    if run and run["pull_requests"]:
        review(run, repo)
    else:
        for pr in api("pulls?state=open&base=main&per_page=100"):
            if bot(pr["user"]):
                review({"pull_requests": [{"number": pr["number"]}],
                        "head_sha": pr["head"]["sha"]}, repo)
