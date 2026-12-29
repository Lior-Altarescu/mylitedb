import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  writeFileSync,
  rmSync,
} from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { affected, minor, plan, stamp } from "./plan.mjs";
import { decide } from "./registry.mjs";

const pkg = JSON.parse(readFileSync("package.json"));
for (const [file, result] of Object.entries({
  "src/lib.rs": true,
  "wire/src/main.rs": true,
  "Cargo.lock": true,
  "wire/Cargo.toml": true,
  "build.sh": true,
  "bind.mjs": true,
  "browser.d.mts": true,
  "tcp.mjs": true,
  "web/package.json": true,
  "README.md": false,
  "docs/testing-patterns.md": false,
  "integration/package.json": false,
  "tests/query.rs": false,
  "package-lock.json": false,
  "security.test.mjs": false,
  ".github/workflows/publish.yml": false,
}))
  test(file, () => assert.equal(affected([file], pkg, pkg), result));

test("runtime dependency and export changes ship, development metadata does not", () => {
  for (const key of ["dependencies", "exports", "peerDependencies"])
    assert.ok(affected([], pkg, { ...pkg, [key]: { test: "1" } }));
  assert.ok(
    !affected([], pkg, {
      ...pkg,
      devDependencies: { test: "1" },
      version: "1.8.0",
    }),
  );
  assert.equal(minor("1.4.0-rc.1"), "1.5.0");
  assert.equal(minor("1.9.7"), "1.10.0");
});

test("retry accepts only the already published exact archive", () => {
  const data = {
    name: "mylitedb",
    "dist-tags": { latest: "1.5.0" },
    versions: { "1.5.0": { version: "1.5.0", dist: { integrity: "abc" } } },
  };
  assert.equal(decide(data, "1.5.0", "0.1.0-rc.10", "abc"), false);
  assert.throws(() => decide(data, "1.5.0", "0.1.0-rc.10", "wrong"));
  assert.throws(() => decide(data, "1.6.0", "1.4.0", "abc"));
  assert.equal(decide(data, "1.6.0", "1.5.0", "abc"), true);
});

test("publish job has no source checkout or package scripts", () => {
  const yaml = readFileSync(".github/workflows/publish.yml", "utf8");
  const job = yaml.split("\n  publish:\n")[1].split("\n  verify:\n")[0];
  for (const gate of [
    "workflow_dispatch:",
    "github.repository_owner",
    "inputs.commit == github.sha",
    "inputs.version == needs.build.outputs.version",
    "release-audit",
    "mysql",
    "npm-production",
    "--provenance",
    "sha512sum",
    "artifact-ids",
    "refs/heads/main",
    "--ignore-scripts",
  ])
    assert.ok(yaml.includes(gate), gate);
  assert.doesNotMatch(
    yaml,
    /^  (push|pull_request|release|schedule|workflow_run|workflow_call):/m,
  );
  assert.doesNotMatch(
    readFileSync(".github/workflows/build.yml", "utf8"),
    /npm publish|id-token: write/,
  );
  assert.doesNotMatch(job, /actions\/checkout|npm ci|npm run|secrets\./);
  assert.equal(yaml.match(/id-token: write/g).length, 1);
});

test("real Git history, initial transition, retry, verification and next push", (t) => {
  const source = process.cwd(),
    temp = mkdtempSync(join(tmpdir(), "lite-release-"));
  t.after(() => {
    process.chdir(source);
    rmSync(temp, { recursive: true, force: true });
  });
  const lock = readFileSync("package-lock.json");
  process.chdir(temp);
  const git = (...args) =>
    execFileSync(
      "git",
      [
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "tag.gpgsign=false",
        ...args,
      ],
      { encoding: "utf8" },
    ).trim();
  function push(file, value) {
    writeFileSync(file, value);
    git("add", file);
    git("commit", "-qm", "fixture");
  }
  git("init", "-q");
  push("package.json", JSON.stringify(pkg));
  const initial = git("rev-parse", "HEAD");
  push("README.md", "docs");
  assert.equal(plan(initial).changed, false);
  push("index.mjs", "first");
  const first = plan(initial);
  assert.deepEqual(first, {
    version: "1.5.0",
    previous: "0.1.0-rc.10",
    base: initial,
    changed: true,
  });
  push("README.md", "still pending");
  assert.deepEqual(plan(initial), first);
  git("tag", "v1.5.0");
  assert.equal(plan(initial).changed, false);
  push("index.mjs", "second");
  assert.equal(plan(initial).version, "1.6.0");
  writeFileSync("package-lock.json", lock);
  for (const file of ["Cargo.toml", "wire/Cargo.toml", "Cargo.lock"]) {
    if (file.startsWith("wire/")) mkdirSync("wire");
    writeFileSync(file, readFileSync(join(source, file)));
  }
  stamp("1.6.0");
  assert.equal(
    readFileSync("Cargo.lock", "utf8").match(/^version = "1\.6\.0"$/gm).length,
    2,
  );
  assert.ok(
    readFileSync("wire/Cargo.toml", "utf8").includes('version = "1.6.0"'),
  );
  assert.equal(
    JSON.parse(readFileSync("package-lock.json")).packages[""].version,
    "1.6.0",
  );
  assert.equal(JSON.parse(readFileSync("package.json")).version, "1.6.0");
});
