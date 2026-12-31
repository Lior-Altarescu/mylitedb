# Contributing to MyLiteDB

Fork the repository and open a pull request against main. Include a minimal SQL or client example, the MySQL release and the observed and expected results. Use only synthetic data. Read the [conduct policy](CODE_OF_CONDUCT.md) and [private reporting guidance](SECURITY.md).

## First contribution

From a fresh checkout with Node 24, run the embedded bookstore test. It uses the checked-in WebAssembly build, so you can try it before installing Rust.

```sh
node --test examples/stock.test.mjs
```

Both cases should pass. In `examples/stock.test.mjs`, add the boundary case `[5, 0]` to the list of quantity and expected stock pairs. Verify that ordering exactly five leaves zero in the test copy and five in the seed. Run the file again and include the three test results in your PR. If you change the Rust engine, rebuild before relying on these results.

## Full development checks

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

Explain dependency changes and include tests for both valid and invalid input where relevant. Publishing requires an explicit owner decision in the [release workflow](RELEASE.md).
