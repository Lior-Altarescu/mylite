import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import assert from "node:assert/strict";
const local = process.argv[2] === "--local";
const load = createRequire(resolve(process.argv[3], "package.json"));
const mysql = load("mysql2/promise");
const { DataSource, EntitySchema } = load("typeorm");
const { Sequelize, DataTypes } = load("sequelize");
const { drizzle } = load("drizzle-orm/mysql2");
const { mysqlTable, int, varchar } = load("drizzle-orm/mysql-core");
const { eq } = load("drizzle-orm");
const { PrismaClient } = local ? {} : load("@prisma/client");
const prismaDDL = local ? null : execFileSync(
  process.execPath,
  [
    resolve(process.argv[3], "node_modules/prisma/build/index.js"),
    "migrate",
    "diff",
    "--from-empty",
    "--to-schema-datamodel",
    fileURLToPath(new URL("./schema.prisma", import.meta.url)),
    "--script",
  ],
  { encoding: "utf8" },
);
async function run(socketPath) {
  const opts = { socketPath, user: "root", database: "ddl_test" };
  const c = await mysql.createConnection(opts);
  const out = [];
  async function check(name, work) {
    try {
      await c.query(
        "CREATE TABLE person(id INT PRIMARY KEY,name VARCHAR(50) NOT NULL)",
      );
      await work();
      const [rows] = await c.query("SELECT * FROM person");
      assert.deepEqual(rows, []);
      out.push(name);
    } catch (e) {
      console.error(name, e.sql, e.message.slice(-400));
      process.exitCode = 1;
    } finally {
      await c.query("DROP TABLE person");
    }
  }
  const data = { id: 7, name: "Léa" };
  await check("drizzle", async () => {
    const db = drizzle(c);
    const t = mysqlTable("person", {
      id: int().primaryKey(),
      name: varchar({ length: 50 }),
    });
    await db.insert(t).values(data);
    assert.deepEqual(await db.select().from(t).where(eq(t.id, 7)), [data]);
    await db.update(t).set({ name: "new" }).where(eq(t.id, 7));
    assert.equal((await db.select().from(t))[0].name, "new");
    await db.delete(t).where(eq(t.id, 7));
  });
  await check("typeorm", async () => {
    const t = new EntitySchema({
      name: "person",
      columns: { id: { type: Number, primary: true }, name: { type: String } },
    });
    const db = new DataSource({
      type: "mysql",
      username: "root",
      database: "ddl_test",
      extra: { socketPath },
      entities: [t],
    });
    try {
      await db.initialize();
      const r = db.getRepository(t);
      await r.insert(data);
      assert.deepEqual(await r.findOneBy({ id: 7 }), data);
      await r.update(7, { name: "new" });
      assert.equal((await r.findOneBy({ id: 7 })).name, "new");
      await r.delete(7);
    } finally {
      if (db.isInitialized) await db.destroy();
    }
  });
  await check("sequelize", async () => {
    const db = new Sequelize("ddl_test", "root", "", {
      dialect: "mysql",
      dialectOptions: { socketPath },
      logging: false,
    });
    const t = db.define(
      "person",
      {
        id: { type: DataTypes.INTEGER, primaryKey: true },
        name: DataTypes.STRING,
      },
      { freezeTableName: true, timestamps: false },
    );
    try {
      await t.create(data);
      assert.deepEqual(await t.findByPk(7, { raw: true }), data);
      await t.update({ name: "new" }, { where: { id: 7 } });
      assert.equal((await t.findByPk(7)).name, "new");
      const tx = await db.transaction();
      try {
        await t.update(
          { name: "pending" },
          { where: { id: 7 }, transaction: tx },
        );
        assert.equal(
          (await t.findByPk(7, { transaction: tx })).name,
          "pending",
        );
      } finally {
        await tx.rollback();
      }
      assert.equal((await t.findByPk(7)).name, "new");
      await t.destroy({ where: { id: 7 } });
    } finally {
      await db.close();
    }
  });
  if (!local) await check("prisma", async () => {
    const p = new PrismaClient({
      log: process.env.TRACE_SQL ? ["query"] : [],
      datasourceUrl: "mysql://root@localhost/ddl_test?socket=" + socketPath,
    });
    try {
      assert.deepEqual(await p.person.create({ data }), data);
      assert.deepEqual(await p.person.findUnique({ where: { id: 7 } }), data);
      assert.equal(
        (await p.person.update({ where: { id: 7 }, data: { name: "new" } }))
          .name,
        "new",
      );
      await assert.rejects(
        p.$transaction(async (tx) => {
          await tx.person.update({
            where: { id: 7 },
            data: { name: "pending" },
          });
          assert.equal(
            (await tx.person.findUnique({ where: { id: 7 } })).name,
            "pending",
          );
          throw new Error("rollback probe");
        }),
        /rollback probe/,
      );
      assert.equal(
        (await p.person.findUnique({ where: { id: 7 } })).name,
        "new",
      );
      await p.person.delete({ where: { id: 7 } });
    } finally {
      await p.$disconnect();
    }
  });
  const migrationDb = new Sequelize("ddl_test", "root", "", {
    dialect: "mysql",
    dialectOptions: { socketPath },
    logging: process.env.TRACE_SQL ? console.log : false,
  });
  const optsModel = { timestamps: false, freezeTableName: true };
  const Shelf = migrationDb.define(
    "shelves",
    { id: { type: DataTypes.INTEGER, primaryKey: true } },
    optsModel,
  );
  const Book = migrationDb.define(
    "books",
    { id: { type: DataTypes.INTEGER, primaryKey: true } },
    optsModel,
  );
  Shelf.hasMany(Book, { foreignKey: "shelf_id" });
  Book.belongsTo(Shelf, { foreignKey: "shelf_id" });
  try {
    await c.query("CREATE TABLE shelves(id INT PRIMARY KEY)");
    await c.query(
      "CREATE TABLE books(id INT PRIMARY KEY,shelf_id INT, FOREIGN KEY(shelf_id) REFERENCES shelves(id))",
    );
    const shelf = await Shelf.create({ id: 1 });
    await shelf.createBook({ id: 42 });
    assert.equal((await shelf.getBooks())[0].id, 42);
    assert.equal((await (await Book.findByPk(42)).getShelf()).id, 1);
    out.push("sequelize associations");
  } catch (e) {
    console.error("associations", e.sql, e.message);
    process.exitCode = 1;
  } finally {
    await c.query("DROP TABLE IF EXISTS books");
    await c.query("DROP TABLE IF EXISTS shelves");
  }
  const qi = migrationDb.getQueryInterface();
  try {
    await qi.createTable("stock_items", {
      id: { type: DataTypes.INTEGER, primaryKey: true, allowNull: false },
      name: { type: DataTypes.STRING(50), allowNull: false },
    });
    await qi.bulkInsert("stock_items", [
      { id: 1, name: "one" },
      { id: 2, name: "two" },
    ]);
    await qi.addColumn("stock_items", "qty", {
      type: DataTypes.INTEGER,
      allowNull: false,
      defaultValue: 3,
    });
    await qi.addIndex("stock_items", ["name"], {
      name: "stock_name",
      unique: true,
    });
    const indexes = await qi.showIndex("stock_items");
    assert(
      indexes.some(
        (i) =>
          i.name === "stock_name" &&
          i.unique &&
          i.fields[0].attribute === "name",
      ),
    );
    const columns = await qi.describeTable("stock_items");
    assert.equal(columns.qty.allowNull, false);
    await qi.bulkUpdate("stock_items", { qty: 7 }, { id: 2 });
    const [rows] = await c.query(
      "SELECT id,name,qty FROM stock_items ORDER BY id",
    );
    assert.deepEqual(rows, [
      { id: 1, name: "one", qty: 3 },
      { id: 2, name: "two", qty: 7 },
    ]);
    await qi.removeIndex("stock_items", "stock_name");
    await qi.removeColumn("stock_items", "qty");
    await qi.renameTable("stock_items", "stock_archive");
    assert.deepEqual(
      (await c.query("SELECT * FROM stock_archive ORDER BY id"))[0],
      [
        { id: 1, name: "one" },
        { id: 2, name: "two" },
      ],
    );
    await qi.dropTable("stock_archive");
    out.push("sequelize migration");
  } catch (e) {
    console.error(e.sql, e.message);
    process.exitCode = 1;
  } finally {
    await migrationDb.close();
  }
  class Ledger1730000000000 {
    async up(runner) {
      await runner.query("CREATE TABLE audit_log(id INT PRIMARY KEY)");
      await runner.query("ALTER TABLE audit_log ADD note VARCHAR(50)");
    }
    async down(runner) {
      await runner.query("DROP TABLE audit_log");
    }
  }
  const source = new DataSource({
    type: "mysql",
    username: "root",
    database: "ddl_test",
    extra: { socketPath },
    migrations: [Ledger1730000000000],
    logging: !!process.env.TRACE_SQL,
  });
  try {
    await source.initialize();
    assert.equal((await source.runMigrations()).length, 1);
    assert.equal((await source.runMigrations()).length, 0);
    await source.query("INSERT INTO audit_log VALUES (1,'applied')");
    assert.equal(
      (await source.query("SELECT note FROM audit_log"))[0].note,
      "applied",
    );
    await source.undoLastMigration();
    assert.equal((await source.query("SELECT * FROM migrations")).length, 0);
    out.push("typeorm migration");
  } catch (e) {
    console.error("typeorm migration", e.query, e.message);
    process.exitCode = 1;
  } finally {
    if (source.isInitialized) await source.destroy();
    await c.query("DROP TABLE IF EXISTS audit_log");
    await c.query("DROP TABLE IF EXISTS migrations");
  }
  try {
    const { migrate } = load("drizzle-orm/mysql2/migrator");
    const db = drizzle(c, { logger: !!process.env.TRACE_SQL });
    for (let i = 0; i < 2; i++)
      await migrate(db, {
        migrationsFolder: fileURLToPath(
          new URL("./migrations", import.meta.url),
        ),
      });
    await c.query("INSERT INTO inventory(id) VALUES (1)");
    assert.equal((await c.query("SELECT qty FROM inventory"))[0][0].qty, 5);
    assert.equal(
      (await c.query("SELECT * FROM __drizzle_migrations"))[0].length,
      2,
    );
    assert.equal(
      (await c.query("SELECT reserved FROM inventory"))[0][0].reserved,
      0,
    );
    out.push("drizzle migration");
  } catch (e) {
    console.error("drizzle migration", e.message, e.cause?.message);
    process.exitCode = 1;
  } finally {
    await c.query("DROP TABLE IF EXISTS inventory");
    await c.query("DROP TABLE IF EXISTS __drizzle_migrations");
  }
  const Widget = new EntitySchema({
    name: "widgets",
    columns: { id: { type: Number, primary: true }, label: { type: String } },
  });
  const sync = new DataSource({
    type: "mysql",
    username: "root",
    database: "ddl_test",
    extra: { socketPath },
    entities: [Widget],
    logging: !!process.env.TRACE_SQL,
  });
  try {
    await sync.initialize();
    await sync.synchronize();
    await sync.getRepository(Widget).insert({ id: 7, label: "blue" });
    assert.equal(
      (await sync.getRepository(Widget).findOneBy({ id: 7 })).label,
      "blue",
    );
    out.push("typeorm sync");
  } catch (e) {
    console.error("sync failure", e.query, e.message);
    process.exitCode = 1;
  } finally {
    if (sync.isInitialized) await sync.destroy();
    await c.query("DROP TABLE IF EXISTS widgets");
  }
  if (local) {
    await c.end();
    return out;
  }
  const prisma = new PrismaClient({
    datasourceUrl: "mysql://root@localhost/ddl_test?socket=" + socketPath,
  });
  try {
    await prisma.$executeRawUnsafe(prismaDDL);
    assert.deepEqual(await prisma.person.create({ data }), data);
    out.push("prisma diff");
  } catch (e) {
    console.error("prisma diff", e.message.slice(-300));
    process.exitCode = 1;
  } finally {
    await prisma.$disconnect();
    await c.query("DROP TABLE IF EXISTS person");
  }
  try {
    const deploy = () =>
      execFileSync(
        process.execPath,
        [
          resolve(process.argv[3], "node_modules/prisma/build/index.js"),
          "migrate",
          "deploy",
          "--schema",
          fileURLToPath(new URL("./deploy/schema.prisma", import.meta.url)),
        ],
        {
          encoding: "utf8",
          timeout: 20000,
          env: {
            ...process.env,
            DATABASE_URL:
              "mysql://root@localhost/ddl_test?socket=" + socketPath,
          },
        },
      );
    assert.match(deploy(), /successfully applied/i);
    await c.query("INSERT INTO person VALUES(1,'test')");
    assert.match(deploy(), /no pending migrations/i);
    assert.deepEqual((await c.query("SELECT * FROM person"))[0], [
      { id: 1, name: "test" },
    ]);
    assert.equal(
      (await c.query("SELECT * FROM _prisma_migrations"))[0].length,
      1,
    );
    out.push("prisma deploy and replay");
  } finally {
    await c.query("DROP TABLE IF EXISTS person");
    await c.query("DROP TABLE IF EXISTS _prisma_migrations");
  }
  await c.end();
  return out;
}
for (const v of ["8.4.10", "9.7.4", "26.7.0", "26.10.0"]) {
  const dir = await mkdtemp(resolve(tmpdir(), "ml-"));
  const child = spawn(
    resolve(process.argv[4]),
    [dir + "/db", v.slice(0, v.lastIndexOf("."))],
    { stdio: ["ignore", "pipe", "inherit"] },
  );
  const done = once(child, "exit");
  try {
    const path = (await once(child.stdout, "data"))[0].toString().trim();
    if (local) {
      const checks = await run(path);
      console.log(v, "local Rust server", checks);
      assert.equal(checks.length, 8);
      continue;
    }
    const ref = await run(process.argv[2] + "/" + v + ".s");
    const mine = await run(path);
    console.log(v, ref, mine);
    assert.deepEqual(mine, ref);
  } finally {
    child.kill();
    await done;
    await rm(dir, { recursive: true });
  }
}
