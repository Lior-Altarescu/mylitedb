import { fork } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  appendFile,
  mkdtemp,
  readFile,
  realpath,
  rm,
  writeFile,
} from "node:fs/promises";
import { isAbsolute, join, relative, resolve } from "node:path";
import { install } from "./install.mjs";

const env = process.env;
// Register generated values with the runner before writing step outputs.
// A local invocation has no command processor and must never print a secret.
function mask(value) {
  if (env.GITHUB_ACTIONS !== "true") return;
  const encoded = value
    .replaceAll("%", "%25")
    .replaceAll("\r", "%0D")
    .replaceAll("\n", "%0A");
  process.stdout.write("::add-mask::" + encoded + "\n");
}

async function start() {
  const version = env["INPUT_MYSQL-VERSION"] || "8.4";
  const database = env.INPUT_DATABASE || "test_db";
  const input = env.INPUT_PORT || "0";
  if (!["8.4", "9.7", "26.7", "26.10"].includes(version))
    throw Error("Invalid mysql-version");
  if (!/^[A-Za-z_][A-Za-z0-9_]{0,63}$/.test(database))
    throw Error("Invalid database name");
  if (!/^\d{1,5}$/.test(input) || Number(input) > 65535)
    throw Error("Invalid port");
  let initSql;
  const file = env["INPUT_INIT-FILE"];
  if (file) {
    const root = await realpath(env.GITHUB_WORKSPACE);
    const path = await realpath(resolve(root, file));
    const rel = relative(root, path);
    if (
      isAbsolute(file) ||
      isAbsolute(rel) ||
      rel.startsWith("..") ||
      !file.endsWith(".sql")
    )
      throw Error("Expected a workspace-relative .sql file");
    initSql = await readFile(path, "utf8");
  }
  const dir = await mkdtemp(join(env.RUNNER_TEMP, "mylitedb-"));
  const user = "root";
  const password = randomBytes(24).toString("hex");
  mask(password);
  let child;
  try {
    await install(dir);
    await writeFile(join(dir, "active"), "");
    child = fork(new URL("./service.mjs", import.meta.url), [], {
      cwd: dir,
      detached: true,
      stdio: ["ignore", "ignore", "ignore", "ipc"],
      env: Object.fromEntries(
        Object.entries(env).filter(([k]) =>
          /^(PATH|SystemRoot|TEMP|TMP|TMPDIR|RUNNER_TRACKING_ID)$/i.test(k),
        ),
      ),
    });
    const port = await new Promise((accept, reject) => {
      const timeout = setTimeout(
        () => reject(Error("Server startup timed out")),
        60000,
      );
      timeout.unref();
      child.once("error", reject);
      child.once("exit", () =>
        reject(Error("Startup failed. Check the port and initialization SQL.")),
      );
      child.once("message", (message) => {
        clearTimeout(timeout);
        accept(message.port);
      });
      child.send({
        version,
        database,
        port: Number(input),
        user,
        password,
        initSql,
      });
    });
    const host = "127.0.0.1";
    const url =
      "mysql://" +
      user +
      ":" +
      password +
      "@" +
      host +
      ":" +
      port +
      "/" +
      database;
    mask(url);
    await appendFile(env.GITHUB_STATE, "dir=" + dir + "\n");
    for (const [key, value] of Object.entries({
      host,
      port,
      database,
      user,
      password,
      url,
    }))
      await appendFile(env.GITHUB_OUTPUT, key + "=" + value + "\n");
    child.disconnect();
    child.unref();
    console.log("MyLiteDB " + version + " ready on " + host + ":" + port);
  } catch (error) {
    child?.kill();
    await rm(dir, { recursive: true, force: true, maxRetries: 5 });
    throw error;
  }
}
start().catch((error) => {
  console.error(
    "MyLiteDB startup failed:",
    error.message.replace(/[\r\n]/g, " "),
  );
  process.exitCode = 1;
});
