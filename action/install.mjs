import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { writeFile, unlink } from "node:fs/promises";
import { join } from "node:path";

const url = "https://registry.npmjs.org/mylitedb/-/mylitedb-1.11.0.tgz";
const digest =
  "tPhH5Tc6RYd40gIxVuf5FNbDwNssKFFYW5INpmGP2z5t1a0ScG+A2n03ONY5PkUuIigOCeqC1h/i8Rx6IzBlng==";

export async function install(dir) {
  const response = await fetch(url, {
    redirect: "error",
    signal: AbortSignal.timeout(90000),
  });
  if (!response.ok)
    throw Error("npm download failed with status " + response.status);
  const bytes = Buffer.from(await response.arrayBuffer());
  if (createHash("sha512").update(bytes).digest("base64") !== digest)
    throw Error("MyLiteDB archive integrity check failed");
  const archive = join(dir, "server.tgz");
  await writeFile(archive, bytes);
  // Extract only after verification. Never execute package installation scripts.
  execFileSync("tar", ["-xzf", "server.tgz"], { cwd: dir, stdio: "ignore" });
  await unlink(archive);
}
