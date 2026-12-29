import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { isDeepStrictEqual } from "node:util";
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const initial = "161f7f00443bd3b082977c256b60a255cbbe19f4";
const git = (...args) =>
  execFileSync("git", args, { encoding: "utf8" }).trimEnd();
const fields = [
  "name",
  "private",
  "type",
  "types",
  "exports",
  "imports",
  "main",
  "module",
  "browser",
  "bin",
  "engines",
  "os",
  "cpu",
  "dependencies",
  "optionalDependencies",
  "peerDependencies",
  "peerDependenciesMeta",
  "bundledDependencies",
  "publishConfig",
  "sideEffects",
];
const runtimeFiles = (p) =>
  p.files.filter(
    (file) =>
      !/^(!?docs(?:\/|$)|examples\/|bench\.mjs$)|\.(md|txt)$/.test(file),
  );
export function affected(files, before, after) {
  if (
    fields.some((k) => !isDeepStrictEqual(before[k], after[k])) ||
    !isDeepStrictEqual(runtimeFiles(before), runtimeFiles(after))
  )
    return true;
  return files.some(
    (f) =>
      /^(?:(?:wire\/)?(?:src\/|build\.rs$|Cargo\.toml$)|Cargo\.lock$|build\.sh$|\.cargo\/|rust-toolchain(?:\.toml)?$|\.github\/scripts\/install-wasm-cli\.sh$|(?:pkg|web)\/package\.json$)/.test(
        f,
      ) ||
      ([...runtimeFiles(before), ...runtimeFiles(after)].includes(f) &&
        !/^(pkg|web)\//.test(f)),
  );
}
export function minor(v) {
  const m = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-rc\.\d+)?$/.exec(v);
  if (!m) throw Error("Expected a release version");
  return m[1] + "." + (BigInt(m[2]) + 1n) + ".0";
}
export function plan(start = initial) {
  assert.equal(
    git("merge-base", start, "HEAD"),
    start,
    "Full main history required",
  );
  let base = start,
    version = "1.5.0",
    previous = "0.1.0-rc.10";
  for (const tag of git(
    "tag",
    "--merged",
    "HEAD",
    "--sort=-version:refname",
    "--list",
    "v*",
  ).split("\n")) {
    if (!/^v[1-9]\d*\.\d+\.\d+$/.test(tag)) continue;
    const sha = git("rev-parse", tag + "^{commit}");
    if (git("merge-base", start, sha) !== start) continue;
    base = sha;
    previous = tag.slice(1);
    version = minor(previous);
    break;
  }
  const files = git(
    "diff",
    "--name-only",
    "--no-renames",
    "-z",
    base,
    "HEAD",
  ).split("\0");
  const manifest = (ref) => JSON.parse(git("show", ref + ":package.json"));
  return {
    version,
    previous,
    base,
    changed: affected(files, manifest(base), manifest("HEAD")),
  };
}
export function stamp(version) {
  assert.match(version, /^[1-9]\d*\.\d+\.0$/);
  const pkg = JSON.parse(readFileSync("package.json"));
  const lock = JSON.parse(readFileSync("package-lock.json"));
  assert.equal(pkg.name, "mylitedb");
  assert.ok(!pkg.private);
  assert.equal(lock.packages[""].name, pkg.name);
  // The TCP handshake compares CARGO_PKG_VERSION to the npm manifest.
  for (const [file, count] of [
    ["Cargo.toml", 1],
    ["wire/Cargo.toml", 1],
    ["Cargo.lock", 2],
  ]) {
    let seen = 0;
    const text = readFileSync(file, "utf8").replace(
      /^(name\s*=\s*"mylite(?:-wire)?"\r?\nversion\s*=\s*")([^"]+)"/gm,
      (_, prefix, prior) => {
        assert.equal(prior, pkg.version);
        seen++;
        return prefix + version + '"';
      },
    );
    assert.equal(seen, count, file);
    writeFileSync(file, text);
  }
  pkg.version = lock.version = lock.packages[""].version = version;
  for (const [file, data] of [
    ["package.json", pkg],
    ["package-lock.json", lock],
  ])
    writeFileSync(file, JSON.stringify(data, null, 2) + "\n");
}
if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  if (process.argv[2] === "stamp") stamp(process.env.VERSION);
  else {
    const result = plan();
    console.log(result);
    if (process.env.GITHUB_OUTPUT)
      for (const [k, v] of Object.entries(result))
        appendFileSync(process.env.GITHUB_OUTPUT, k + "=" + v + "\n");
  }
}
