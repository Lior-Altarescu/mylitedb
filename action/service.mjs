import { existsSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { once } from "node:events";

// Keep the server's control pipe open across workflow steps.
const [config] = await once(process, "message");
const { MyLiteDBServer } = await import(
  pathToFileURL(resolve("package/tcp.mjs"))
);
const server = await MyLiteDBServer.start(config);
process.send({ port: server.getPort() });
while (existsSync("active") && server.online) await sleep(200);
await server.stop();
writeFileSync("stopped", "");
