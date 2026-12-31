import assert from "node:assert/strict";
import test from "node:test";
import { withServer } from "../testing.mjs";
import { drizzle } from "drizzle-orm/mysql2";
import { mysqlTable, int } from "drizzle-orm/mysql-core";
import { and, eq, gte, sql } from "drizzle-orm";
import { DataSource, EntitySchema, MoreThanOrEqual } from "typeorm";
import { Kysely, MysqlDialect } from "kysely";
import mysql from "mysql2";
import { PrismaClient } from "./node_modules/.stock-client/index.js";
import { PrismaMariaDb } from "@prisma/adapter-mariadb";

function checkout(name, connect) {
  test(name + " conditional stock updates", { timeout: 30000 }, () =>
    withServer(
      async (server) => {
        await server.query(
          "CREATE TABLE books (id INT PRIMARY KEY, stock INT NOT NULL)",
        );
        await server.query("INSERT INTO books VALUES (1, 5), (2, 10)");
        const client = await connect(server);
        try {
          for (const [quantity, expected] of [
            [2, 3],
            [7, 3],
            [3, 0],
          ]) {
            await client.reserve(quantity);
            assert.equal(await client.stock(), expected);
          }
          const rows = await server.query(
            "SELECT stock FROM books WHERE id = 2",
          );
          assert.equal(rows[0].stock, 10);
        } finally {
          await client.close();
        }
      },
      { version: "8.4", executable: process.env.MYLITEDB_TEST_BINARY },
    ),
  );
}

checkout("Drizzle", async (server) => {
  const connection = await server.connect();
  const db = drizzle(connection);
  const books = mysqlTable("books", {
    id: int().primaryKey(),
    stock: int().notNull(),
  });
  return {
    reserve: (qty) =>
      db
        .update(books)
        .set({ stock: sql`${books.stock} - ${qty}` })
        .where(and(eq(books.id, 1), gte(books.stock, qty))),
    stock: async () =>
      (await db.select().from(books).where(eq(books.id, 1)))[0].stock,
    close: () => connection.end(),
  };
});

checkout("Kysely", async (server) => {
  const pool = mysql.createPool({
    ...server.connectionOptions,
    connectionLimit: 2,
  });
  const db = new Kysely({ dialect: new MysqlDialect({ pool }) });
  return {
    reserve: (qty) =>
      db
        .updateTable("books")
        .set((eb) => ({ stock: eb("stock", "-", qty) }))
        .where("id", "=", 1)
        .where("stock", ">=", qty)
        .execute(),
    stock: async () =>
      (
        await db
          .selectFrom("books")
          .select("stock")
          .where("id", "=", 1)
          .executeTakeFirstOrThrow()
      ).stock,
    close: () => db.destroy(),
  };
});

checkout("TypeORM", async (server) => {
  const { user, host, port, database, password } = server.connectionOptions;
  const books = new EntitySchema({
    name: "books",
    columns: { id: { type: Number, primary: true }, stock: { type: Number } },
  });
  const db = await new DataSource({
    type: "mysql",
    username: user,
    host,
    port,
    database,
    password,
    entities: [books],
  }).initialize();
  const repo = db.getRepository(books);
  return {
    reserve: (qty) =>
      repo.decrement({ id: 1, stock: MoreThanOrEqual(qty) }, "stock", qty),
    stock: async () => (await repo.findOneByOrFail({ id: 1 })).stock,
    close: () => db.destroy(),
  };
});

checkout("Prisma", async (server) => {
  const adapter = new PrismaMariaDb({
    ...server.connectionOptions,
    connectionLimit: 2,
  });
  const db = new PrismaClient({ adapter });
  return {
    reserve: (qty) =>
      db.book.updateMany({
        where: { id: 1, stock: { gte: qty } },
        data: { stock: { decrement: qty } },
      }),
    stock: async () =>
      (await db.book.findUniqueOrThrow({ where: { id: 1 } })).stock,
    close: () => db.$disconnect(),
  };
});
