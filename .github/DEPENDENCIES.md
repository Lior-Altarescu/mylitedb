# Dependency updates

Dependabot checks npm, Cargo, GitHub Actions and the Go comparison driver weekly.
Enable Dependabot alerts and security updates in repository security settings
for advisory-driven fixes between scheduled runs.

## Optional automatic approval and merge

The reviewer is off until the repository owner completes the following setup.
Keep the default Actions token read-only and automatic Actions approvals disabled.

1. [Register a private GitHub App](https://github.com/settings/apps/new?public=false&webhook_active=false&contents=write&pull_requests=write&checks=read&actions=read)
   and install it only on this repository. Grant read
   access to Actions and Checks, and read/write access to Contents and Pull requests.
   Disable webhooks. Do not grant administration or workflow write access.
2. Allow that App **only via pull requests** on the
   [owner-only update ruleset](https://github.com/Lior-Altarescu/mylitedb/settings/rules/30785086).
   Leave the separate required checks and history rulesets intact. Never grant
   a bypass for CI or direct pushes.
3. Create the [GitHub Actions environment](https://github.com/Lior-Altarescu/mylitedb/settings/environments) `dependency-review` restricted to
   the `main` branch. Set the environment variable `DEPENDENCY_APP_CLIENT_ID`
   and store the private key in the environment secret `DEPENDENCY_APP_PRIVATE_KEY`.
   Never paste the key in a PR, issue, chat, or source file.
4. Set the [repository Actions variable](https://github.com/Lior-Altarescu/mylitedb/settings/variables/actions) `ENABLE_DEPENDABOT_REVIEW` to `true`.
   Run **Review dependency updates** on main. Set the variable to `false`
   to stop automation. Revoke the installation to remove access.

The trusted workflow checks the latest PR commit after CI and every six hours.
Only a single verified Dependabot commit based on current main qualifies.
The reviewer checks the file list, versions, strict ruleset, package build,
security audit, MySQL comparisons and CodeQL. It checks the branch and commit
again before merging. Merges trigger normal main CI and never publish npm.

Only stable minor and patch updates and compatible pre-1.0 patches qualify.
Workflow edits, major versions, 0.x minor updates, failed tests, missing checks,
stale branches and unrecognized metadata need manual review. Ask Dependabot
to rebase a stale PR. Fix breaking changes separately without bypassing CI.

The core SQL parser and wire tokenizer both use sqlparser 0.64. Test future AST migrations against the engine and wire suites together.
Prisma v8 removed CLI interfaces used by the integration suite.
Keep these migrations separate from routine updates.

### Parser upgrade checks

Run `cargo test --locked --workspace` for the engine and native server, then
`sh build.sh && npm test` to check the rebuilt WebAssembly bindings.
After `cargo build --locked -p mylite-wire`, run
`MYLITEDB_TEST_BINARY="$PWD/target/debug/mylite-wire" npm run test:server`
from the repository root with the Node dependencies installed.

Check DDL normalization even for statements the upstream parser accepts.
Prefix indexes and partition definitions carry extra MyLiteDB metadata.
The SQL stored in snapshots must survive a parse and render cycle unchanged
because relay recovery checks it before applying pending rows.
