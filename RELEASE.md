# Automated npm releases

MyLiteDB ships one npm package. The root manifest records the development baseline. The workflow stamps package.json, package-lock.json and the package README in a disposable checkout. GitHub Releases and npm record published versions. Do not manually bump package versions.

The first runtime change after the automation baseline targets **1.5.0** on **latest**, moving from npm 0.1.0-rc.10 and the repository's 1.4.0-rc.1 line. Subsequent releases increment the minor version and reset the patch to zero.

## Trigger and scope

Run `node .github/scripts/plan.mjs` in a full clone with all tags to preview the committed tree. The planner compares against the latest reachable verified stable tag or the initial source revision. Rust engine and wire sources, Cargo inputs, runtime JavaScript, types, runtime package metadata and Wasm build inputs count. Docs, benchmarks, tests, development dependencies and CI-only edits skip publication. Generated Wasm files come from the source build. A pending runtime change from a failed push remains pending.

Each main push enters a separate serialized release queue. GitHub allows up to 100 pending runs. Pull requests and manual runs only rehearse the build. Merges made by the built-in Actions token cannot trigger a follow-up push workflow. Merge through a maintainer account.

## Gates

1. Build and test Linux x64 and ARM64, macOS Intel, Windows x64 and both Wasm bindings. Automatic builds cross-compile Apple Silicon on Intel and verify architecture and signature. Manual dispatch uses a native Apple Silicon runner for the additional runtime suite. Audit npm and Cargo dependencies, scan history, run MySQL comparisons and inspect the packed archive.
2. Download the exact artifact in the isolated npm-production job. Verify SHA-512, package identity and version. Publish with OIDC and provenance through publish.yml. No project checkout, dependency installation or package scripts run in this job.
3. Verify registry integrity and install into a fresh consumer. Import the server and run an embedded SQL query. A separate job creates vX.Y.0 at the source SHA with release notes.

Configure the npm trusted publisher for Lior-Altarescu/mylitedb, publish.yml, direct publishing and npm-production. Require account two-factor authentication and disallow publishing tokens. Keep the repository public, use standard hosted runners and retain artifacts for one day.

## Recovery

Rerun failed jobs on the original push, especially if npm succeeded before verification or tagging failed. Identical already-published tarballs can resume verification. A version conflict or unexpected registry state stops publication. Investigate any mismatch before retrying. Never rewrite a verified release tag.
