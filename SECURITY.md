# Security policy

Report suspected vulnerabilities through [private vulnerability reporting](https://github.com/Lior-Altarescu/mylitedb/security/advisories/new). Include the package version or commit, operating system, CPU, Node version and a minimal synthetic example. Keep reports and sensitive logs out of public issues.

The current development branch and latest npm release are the primary maintenance targets. MyLiteDB is designed for isolated tests. Use disposable data and credentials, bind servers to loopback, and treat binlogs, account exports and snapshots as sensitive. Keep untrusted workloads isolated with resource limits. Test production compatibility against real MySQL.

Releases use GitHub OIDC, provenance, archive inspection and a clean consumer test. Review [release recovery](RELEASE.md) before retrying a failed release.
