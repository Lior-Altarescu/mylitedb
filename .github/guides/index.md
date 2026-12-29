# MyLiteDB guides

Use MyLiteDB to run MySQL-style integration tests in Node.js or a browser. Start with an in-memory database, or connect a client to the bundled native server.

```sh
npm install --save-dev --save-exact mylitedb@latest
```

```js
import { MyLiteDB } from 'mylitedb';
const db = new MyLiteDB();
try {
  console.log(db.query('SELECT 42 AS answer').rows);
} finally {
  db.close();
}
```

## Build a test suite

- [Getting started and API guide](GUIDE.md)
- [Testing patterns](docs/testing-patterns.md)
- [Supported MySQL behavior](COMPATIBILITY.md)
- [Compatibility probes](docs/compatibility-probes.md)

## Performance and development

- [Benchmarks](docs/benchmarks.md)
- [Server performance](docs/server-performance.md)
- [MySQL roadmap](docs/mysql-roadmap.md)
- [Source and releases](https://github.com/Lior-Altarescu/mylitedb)
- [Ask a question](https://github.com/Lior-Altarescu/mylitedb/discussions)
