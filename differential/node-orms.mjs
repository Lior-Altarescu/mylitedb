// Optional dependencies are installed separately from the published package.
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withServer } from "mylitedb/testing";
import { selectedReleases } from "./releases.mjs";

const [release] = selectedReleases();
const socketPath = process.argv[2];
if (
  !socketPath ||
  !process.env.MYLITEDB_NODE_ORMS ||
  !process.env.MYLITEDB_REFERENCE_RELEASE
)
  throw Error("Run via test:differential with MYLITEDB_NODE_ORMS set");
const load = createRequire(
  resolve(process.env.MYLITEDB_NODE_ORMS, "package.json"),
);
const mysql = load("mysql2/promise");
const table = "orm_items";
const seed = [
  { title: "café", qty: 3 },
  { title: "東京", qty: null },
];

async function sequelize(options) {
  const { Sequelize, DataTypes } = load("sequelize");
  const { user, ...settings } = options;
  const db = new Sequelize({
    ...settings,
    username: user,
    dialect: "mysql",
    logging: false,
    dialectOptions: { socketPath: options.socketPath },
    pool: { max: 1 },
  });
  try {
    const Item = db.define(
      "Item",
      {
        id: { type: DataTypes.INTEGER, primaryKey: true, autoIncrement: true },
        title: DataTypes.STRING(64),
        qty: DataTypes.INTEGER,
      },
      { tableName: table, timestamps: false },
    );
    await db.authenticate();
    const first = await Item.create(seed[0]);
    await Item.create(seed[1]);
    const tx = await db.transaction();
    try {
      await Item.destroy({ where: { id: first.id }, transaction: tx });
      assert.equal(await Item.count({ transaction: tx }), 1);
    } finally {
      await tx.rollback();
    }
    await Item.update({ qty: 5 }, { where: { id: first.id } });
    const qi = db.getQueryInterface();
    await qi.addColumn(table, "price", {
      type: DataTypes.INTEGER, allowNull: false, defaultValue: 17,
    });
    await qi.addIndex(table, ["title", "price"], { name: "by_title_price" });
    const columns = await qi.describeTable(table);
    assert.equal(columns.price.allowNull, false);
    assert.equal(Number(columns.price.defaultValue), 17);
    const indexes = await qi.showIndex(table);
    const added = indexes.find(index => index.name === "by_title_price");
    assert.deepEqual(added.fields.map(field => field.attribute), ["title", "price"]);
    const [prices] = await db.query("SELECT price FROM orm_items ORDER BY id");
    assert.deepEqual(prices, [{ price: 17 }, { price: 17 }]);
    await qi.removeIndex(table, "by_title_price");
    await qi.removeColumn(table, "price");
    assert.equal((await qi.describeTable(table)).price, undefined);
    const rows = await Item.findAll({ order: [["id", "ASC"]], raw: true });
    return { id: first.id, rows };
  } finally {
    await db.close();
  }
}

async function drizzle(options) {
  const { drizzle } = load("drizzle-orm/mysql2");
  const { mysqlTable, int, varchar } = load("drizzle-orm/mysql-core");
  const { eq } = load("drizzle-orm");
  const items = mysqlTable(table, {
    id: int("id").autoincrement().primaryKey(),
    title: varchar("title", { length: 64 }),
    qty: int("qty"),
  });
  const client = await mysql.createConnection(options);
  try {
    const db = drizzle(client);
    const [{ id }] = await db.insert(items).values(seed).$returningId();
    await db.transaction(async (tx) => {
      await tx.update(items).set({ qty: 5 }).where(eq(items.id, id));
    });
    return { id, rows: await db.select().from(items).orderBy(items.id) };
  } finally {
    await client.end();
  }
}

async function typeorm(options) {
  load("reflect-metadata");
  const { DataSource, EntitySchema } = load("typeorm");
  const item = new EntitySchema({
    name: "Item",
    tableName: table,
    columns: {
      id: { type: Number, primary: true, generated: true },
      title: { type: String, length: 64 },
      qty: { type: Number, nullable: true },
    },
  });
  const { user, ...settings } = options;
  const db = new DataSource({
    ...settings,
    username: user,
    type: "mysql",
    connectorPackage: "mysql2",
    entities: [item],
    synchronize: false,
    poolSize: 1,
  });
  await db.initialize();
  try {
    const repo = db.getRepository(item);
    const runner = db.createQueryRunner();
    try {
      const schema = await runner.getTable(table);
      assert.deepEqual(schema.columns.map(column => column.name).sort(), ["id", "qty", "title"]);
      assert.equal(schema.primaryColumns[0].isGenerated, true);
      assert.equal(schema.findColumnByName("title").length, "64");
      assert.equal(schema.findColumnByName("qty").isNullable, true);
    } finally {
      await runner.release();
    }
    const [first] = await repo.save(seed.map((row) => ({ ...row })));
    await repo.update({ id: first.id }, { qty: 5 });
    return { id: first.id, rows: await repo.find({ order: { id: "ASC" } }) };
  } finally {
    await db.destroy();
  }
}

async function prisma(options) {
  const client = createRequire(
    resolve(process.env.MYLITEDB_PRISMA, "package.json"),
  );
  const { PrismaClient } = client("./generated");
  const { PrismaMariaDb } = client("@prisma/adapter-mariadb");
  const db = new PrismaClient({
    adapter: new PrismaMariaDb({ ...options, connectionLimit: 1 }),
  });
  try {
    const first = await db.item.create({ data: seed[0] });
    await db.item.create({ data: seed[1] });
    await db.item.update({ where: { id: first.id }, data: { qty: 5 } });
    return {
      id: first.id,
      rows: await db.item.findMany({ orderBy: { id: "asc" } }),
    };
  } finally {
    await db.$disconnect();
  }
}

async function run(probe, settings) {
  const setup = await mysql.createConnection(settings);
  let created = false;
  try {
    await setup.query("CREATE DATABASE orm_probe");
    created = true;
    await setup.query(
      "CREATE TABLE orm_probe.orm_items(id INT AUTO_INCREMENT PRIMARY KEY,title VARCHAR(64),qty INT)",
    );
    return await probe({ ...settings, database: "orm_probe" });
  } finally {
    try {
      if (created) await setup.query("DROP DATABASE orm_probe");
    } finally {
      await setup.end();
    }
  }
}
const probes = [sequelize, drizzle, typeorm];
if (process.env.MYLITEDB_PRISMA) probes.push(prisma);
for (const probe of probes) {
  await withServer(
    async (server) => {
      const expected = await run(probe, { socketPath, user: "root" });
      assert.deepEqual(expected, {
        id: 1,
        rows: [
          { id: 1, title: "café", qty: 5 },
          { id: 2, title: "東京", qty: null },
        ],
      });
      assert.deepEqual(await run(probe, server.connectionOptions), expected);
      console.log(release, probe.name, "matched");
    },
    {
      version: release.slice(0, release.lastIndexOf(".")),
      executable: process.env.MYLITEDB_TEST_BINARY,
    },
  );
}
