import assert from "node:assert/strict";
import {
  appendFileSync,
  readFileSync,
  writeFileSync,
  rmSync,
  mkdtempSync,
} from "node:fs";
import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { createHash } from "node:crypto";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";

export function decide(data, version, previous, integrity) {
  assert.equal(data.name, "mylitedb");
  const latest = data["dist-tags"].latest;
  assert.equal(data.versions[latest].version, latest);
  if (Object.hasOwn(data.versions, version)) {
    assert.equal(latest, version);
    assert.ok(integrity);
    assert.equal(
      data.versions[version].dist.integrity,
      integrity,
      "Existing archive differs. Retry verification on the original run.",
    );
    return false;
  }
  assert.equal(latest, previous, "Unexpected npm latest. Check prior release.");
  return true;
}
const registry = "https://registry.npmjs.org/";
async function get(path) {
  const r = await fetch(registry + path, {
    redirect: "error",
    signal: AbortSignal.timeout(30000),
  });
  if (r.status === 404) return null;
  if (!r.ok) throw Error("Registry HTTP " + r.status);
  return r.json();
}
async function verify(version, digest) {
  const integrity = "sha512-" + Buffer.from(digest, "hex").toString("base64");
  let pkg;
  for (let i = 0; i < 13; i++) {
    pkg = await get("mylitedb/" + version);
    if (pkg) break;
    if (i < 12) await pause(30000);
  }
  assert.equal(pkg?.name, "mylitedb");
  assert.equal(pkg.version, version);
  assert.equal(pkg.dist.integrity, integrity);
  const cwd = mkdtempSync(join(tmpdir(), "mylitedb-smoke-"));
  try {
    writeFileSync(join(cwd, "package.json"), '{"private":true}');
    execFileSync(
      "npm",
      [
        "install",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
        "--registry=" + registry,
        "mylitedb@" + version,
      ],
      { cwd, stdio: "inherit" },
    );
    assert.equal(
      JSON.parse(readFileSync(join(cwd, "package-lock.json"))).packages[
        "node_modules/mylitedb"
      ].integrity,
      integrity,
    );
    execFileSync(
      process.execPath,
      [
        "--input-type=module",
        "-e",
        `
      import {MyLiteDB} from 'mylitedb';
      import 'mylitedb/server';
      const db=new MyLiteDB();
      try {if(Number(db.query("SELECT 42 AS answer").rows[0].answer)!==42) throw Error('Unexpected query result');}
      finally {db.close()}
    `,
      ],
      { cwd, stdio: "inherit" },
    );
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}
if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  const { VERSION, PREVIOUS, GITHUB_OUTPUT, DIGEST } = process.env;
  assert.match(VERSION, /^\d+\.\d+\.\d+(?:-rc\.\d+)?$/);
  if (process.argv[2] === "verify") {
    assert.match(DIGEST, /^[a-f0-9]{128}$/);
    await verify(VERSION, DIGEST);
  } else {
    const hash = createHash("sha512")
      .update(readFileSync("mylitedb-" + VERSION + ".tgz"))
      .digest();
    const publish = decide(
      await get("mylitedb"),
      VERSION,
      PREVIOUS,
      "sha512-" + hash.toString("base64"),
    );
    appendFileSync(
      GITHUB_OUTPUT,
      "digest=" + hash.toString("hex") + "\npublish=" + publish + "\n",
    );
  }
}
