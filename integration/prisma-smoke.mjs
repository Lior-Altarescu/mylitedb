import assert from "node:assert/strict";
import { PrismaClient } from "@prisma/client";
import { PrismaMariaDb } from "@prisma/adapter-mariadb";
import { withServer } from "../testing.mjs";

await withServer(async (server) => {
  await server.query("CREATE TABLE person(id INT PRIMARY KEY, name VARCHAR(50) NOT NULL)");
  const db = new PrismaClient({
    adapter: new PrismaMariaDb({ ...server.connectionOptions, connectionLimit: 2 }),
  });
  try {
    const data = { id: 7, name: "row-7" };
    const where = { id: data.id };
    assert.deepEqual(await db.person.create({ data }), data);
    assert.deepEqual(await db.person.findUnique({ where }), data);
    await db.$transaction(async (tx) => {
      await tx.person.update({ where, data: { name: "updated" } });
    });
    assert.equal((await db.person.delete({ where })).name, "updated");
    assert.equal(await db.person.count(), 0);
  } finally {
    await db.$disconnect();
  }
}, { executable: process.env.MYLITEDB_TEST_BINARY });
