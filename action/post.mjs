import { existsSync } from "node:fs";
import { rm } from "node:fs/promises";
import { basename, dirname, join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const dir = process.env.STATE_dir;
if (dir && existsSync(dir)) {
  if (
    dirname(dir) !== resolve(process.env.RUNNER_TEMP) ||
    !/^mylitedb-[a-zA-Z0-9]{6}$/.test(basename(dir))
  )
    throw Error("Unexpected temporary directory");
  await rm(join(dir, "active"), { force: true });
  for (let i = 0; i < 100 && !existsSync(join(dir, "stopped")); i++)
    await sleep(100);
  if (!existsSync(join(dir, "stopped")))
    throw Error("MyLiteDB shutdown was not confirmed");
  await rm(dir, { recursive: true, force: true, maxRetries: 5 });
  console.log("Stopped MyLiteDB and removed temporary files");
}
