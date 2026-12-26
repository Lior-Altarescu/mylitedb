// Generate the JS adapter client from the installed Prisma packages. This
// comparison does not run migrations or require the native schema engine.
import { createRequire } from "node:module";
import { resolve } from "node:path";

const dir = process.env.MYLITEDB_PRISMA;
if (!dir)
  throw Error("Set MYLITEDB_PRISMA to the isolated Prisma installation");
const load = createRequire(resolve(dir, "package.json"));
const { getGenerator } = load("@prisma/internals");
const generator = await getGenerator({
  schemaPath: resolve(dir, "schema.prisma"),
  registry: {
    "prisma-client-js": {
      type: "rpc",
      isNode: true,
      generatorPath: load.resolve("@prisma/client/generator-build"),
    },
  },
  skipDownload: true,
});
try {
  await generator.generate();
} finally {
  generator.stop();
}
