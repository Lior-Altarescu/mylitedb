# Dependency updates

Dependabot rebases conflicting branches automatically. The Rust crates share one
workspace lockfile. Prisma's CLI, adapter and client update together. The Wasm
build installs the exact CLI version from Cargo.lock.

## Repository settings

Keep Actions read-only by default with automatic PR approvals disabled.
Dependabot proposes updates. Merge reviewed PRs as a maintainer after CI.
Merges made with the built-in Actions token do not start a main push workflow.
Leave ENABLE_DEPENDABOT_REVIEW unset. No personal access token is needed.

For a stale branch, request a Dependabot rebase. For a failing update,
fix the compatibility issue on a separate branch and rerun both workflows.
Do not disable the audits or force-merge a failing update.

Core SQL parsing still uses the 0.53 AST. The wire tokenizer supports 0.64.
Prisma's v8 CLI lacks the MySQL generation and migration interfaces used
by this suite. Revisit these migrations separately. The version update
filters do not suppress Dependabot security alerts.
