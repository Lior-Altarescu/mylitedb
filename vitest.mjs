import { test } from "vitest";
import { MyLiteDB } from "./index.mjs";

// Keep the seed private. Tests receive a fork even when they run concurrently.
export function createMyLiteTest({ version = "8.4", seed = "" } = {}) {
  return test
    .extend("myLiteFork", { scope: "file" }, async ({}, { onCleanup }) => {
      const source = new MyLiteDB({ version });
      onCleanup(() => source.close());
      if (typeof seed === "function") await seed(source);
      else if (seed.trim()) source.exec(seed);
      return () => source.fork();
    })
    .extend("db", async ({ myLiteFork }, { onCleanup }) => {
      const db = myLiteFork();
      onCleanup(() => db.close());
      return db;
    });
}
