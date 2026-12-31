# Test inventory updates over MySQL TCP

[stock.test.mjs](stock.test.mjs) runs the same checkout scenario through Drizzle, Kysely, TypeORM and Prisma. Each test starts a fresh loopback MyLiteDB server with a MySQL 8.4 target. Each client reads the stock after its own update. A separate query checks that the second book is untouched.

| Reservation | Remaining copies | What it checks |
| --- | ---: | --- |
| 2 of 5 | 3 | Conditional subtraction |
| 7 of 3 | 3 | Insufficient stock leaves the row unchanged |
| 3 of 3 | 0 | The comparison includes equality |

## Run the four tests

Use Node 24 or 26 and Rust from the repository root.

```sh
npm ci --ignore-scripts
npm run build:server
cd integration
npm ci --ignore-scripts
npm run test:stock
```

The script generates a Prisma client from [stock.prisma](stock.prisma) in a dedicated folder under node_modules. It leaves the existing migration fixtures and default Prisma client alone. The first generation can require downloading Prisma engines. Set `MYLITEDB_TEST_BINARY` to an absolute path if the matching server is built elsewhere.

## Adapt a client

- Drizzle uses the promise connection returned by `server.connect()`. Close it with `connection.end()`.
- Kysely takes a callback-style mysql2 pool in `MysqlDialect`. Call `db.destroy()` before the server stops.
- TypeORM expects `username` in place of the server's `user`. The example declares the table through EntitySchema with automatic synchronization disabled.
- Prisma uses its MariaDB adapter with the MySQL connector. Close the client with `$disconnect()`.

Use `import { withServer } from "mylitedb/testing"` in a consuming project with mysql2 installed. Keep each client's cleanup in a finally block inside the server callback. The tests cover the queries above. Check migrations, locking, isolation and application-specific SQL separately against the intended MySQL release.
