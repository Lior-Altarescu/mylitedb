// Run with MYSQL_SOCKET pointing to an isolated reference server.
// Legacy general_ci uses one 16-bit weight per Unicode scalar.
import mysql from "mysql2/promise";
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";

assert(process.env.MYSQL_SOCKET);
const db = await mysql.createConnection({
  socketPath: process.env.MYSQL_SOCKET,
  user: "root",
  rowsAsArray: true,
});
const rows = [];
try {
  for (let start = 0; start < 0x10000; start += 1024) {
    if (start >= 0xd800 && start < 0xe000) continue;
    const chars = String.fromCodePoint(
      ...Array.from({ length: 1024 }, (_, i) => start + i),
    );
    const hex = Buffer.from(chars).toString("hex");
    const [[[mb3, mb4]]] = await db.query(
      `SELECT WEIGHT_STRING(_utf8mb3 X'${hex}' COLLATE utf8mb3_general_ci),
              WEIGHT_STRING(_utf8mb4 X'${hex}' COLLATE utf8mb4_general_ci)`,
    );
    assert.deepEqual(mb3, mb4);
    assert.equal(mb4.length, 2048);
    for (let i = 0; i < 1024; i++) {
      const weight = mb4.readUInt16BE(i * 2);
      assert(weight < 0xd800 || weight >= 0xe000);
      if (weight !== start + i)
        rows.push(
          [start + i, weight]
            .map((x) => x.toString(16).padStart(4, "0"))
            .join("\t"),
        );
    }
  }
  const [[[other]]] = await db.query(
    "SELECT HEX(WEIGHT_STRING(_utf8mb4 X'F0908080F09F9880F48FBFBF' COLLATE utf8mb4_general_ci))",
  );
  assert.equal(other, "FFFDFFFDFFFD");
  writeFileSync(
    process.env.OUTPUT || "src/collation/general-ci.tsv",
    rows.join("\n") + "\n",
  );
} finally {
  await db.end();
}
