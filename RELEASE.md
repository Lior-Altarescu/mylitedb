# Manual npm releases

Pushes, tags, pull requests and scheduled jobs never publish to npm. CI builds archives for testing. Only the repository owner can start the separate Manual npm release workflow. Run it only after deciding to release.

1. Check out main with full history and tags. Run `node .github/scripts/plan.mjs` to see the proposed version and `git rev-parse HEAD` for the full commit.
2. In GitHub Actions select [Manual npm release](https://github.com/Lior-Altarescu/mylitedb/actions/workflows/publish.yml). Select main, enter the exact version and commit, then run the workflow. This explicitly authorizes publication to latest.
3. Verify the npm version and GitHub Release. A new commit never authorizes another release.

The first proposed stable release is **1.5.0**. The planner advances one minor version from the last verified stable tag. Disposable builds stamp the npm and Cargo manifests and lockfiles together so the server handshake matches the package. Source versions stay unchanged.

## Gates

Build and test Linux x64 and ARM64, macOS Intel, Windows x64 and both Wasm bindings. Standard builds cross-compile Apple Silicon on Intel and verify architecture and signature. For an additional runtime check choose native_mac in Build and test MyLiteDB. Audit dependencies, scan history, run MySQL comparisons and inspect the archive.

Only the manual publisher requests npm credentials. It checks the tarball digest, package name and version, then publishes with OIDC and provenance. A clean consumer verifies the installed archive and executes a query before the workflow records the release tag.

Keep the repository public. Use standard hosted runners and retain artifacts for one day. The publisher uses the main-only npm-production environment and publish.yml.

## Recovery

Retry failed jobs on the original approved manual run. A successful upload followed by a verification failure does not require another upload. A conflicting version or digest stops publication. Investigate before retrying. Never move verified release tags.
