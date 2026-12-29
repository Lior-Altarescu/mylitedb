# Dependency updates

Dependabot rebases conflicting branches automatically. The Rust crates share one
workspace lockfile. Prisma's CLI, adapter and client update together. The Wasm
build installs the exact CLI version from Cargo.lock.

## Repository settings

1. Under **Settings → Branches**, protect main. Require branches to be up to
   date and require all six checks listed in `.github/scripts/review.py`.
   Require a review and dismiss stale approvals on new commits.
2. Under **Settings → Actions → General → Workflow permissions**, allow GitHub
   Actions to create and approve pull requests. Keep default permissions read-only.
3. Enable squash merging. The workflow uses a SHA-conditional merge after CI.
   GitHub's separate auto-merge switch and personal access tokens are unnecessary.

The privileged workflow runs from main. It accepts only a single verified
Dependabot commit on the current base affecting known npm or Cargo manifests
and lockfiles. It reads GitHub metadata and never executes dependency code.
A missing check, unprotected branch, major release, 0.x minor, 0.0.x patch,
prerelease or workflow edit needs manual review. Automatic merges with the
built-in token do not trigger a new push build. Run the package workflow
manually to obtain fresh downloadable artifacts after such a merge.

For a stale branch, request a Dependabot rebase. For a failing update,
fix the compatibility issue on a separate branch and rerun both workflows.
Do not disable the audits or force-merge a failing update.

Core SQL parsing still uses the 0.53 AST. The wire tokenizer supports 0.64.
Prisma's v8 CLI lacks the MySQL generation and migration interfaces used
by this suite. Revisit these migrations separately. The version update
filters do not suppress Dependabot security alerts.
