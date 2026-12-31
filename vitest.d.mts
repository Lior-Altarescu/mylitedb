import type { TestAPI } from "vitest";
import type { MyLiteDB, Version } from "./index.mjs";

export interface MyLiteTestOptions {
  version?: Version;
  /** SQL or a setup callback run once per file when the first test requests db. */
  seed?: string | ((db: MyLiteDB) => void | Promise<void>);
}

/** Each test requesting db receives a fresh fork. Vitest handles cleanup. */
export declare function createMyLiteTest(
  options?: MyLiteTestOptions,
): TestAPI<{ db: MyLiteDB }>;
