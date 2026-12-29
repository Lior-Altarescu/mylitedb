# Contributing to MyLiteDB

Fork the repository and open a pull request against main. Include a minimal SQL or client example, the MySQL release and the observed and expected results. Use only synthetic data. Read the [conduct policy](CODE_OF_CONDUCT.md) and [private reporting guidance](SECURITY.md).

Use Node 24, Rust and the locked Cargo workspace. Start with these checks.

```sh
npm ci --ignore-scripts
node --test .github/scripts/release.test.mjs
cargo test --locked
rustup target add wasm32-unknown-unknown
sh .github/scripts/install-wasm-cli.sh
sh build.sh
npm test
npm run build:server
MYLITEDB_TEST_BINARY="$PWD/target/release/mylite-wire" npm run test:server
```

See [compatibility checks](COMPATIBILITY.md) for live comparisons. Explain dependency changes and include tests for both valid and invalid input where relevant. Publishing requires an explicit owner decision in the [release workflow](RELEASE.md).
