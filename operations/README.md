# Operations

For whoever runs a deployment. The maintainers run no service; these describe what the software needs.

- [`deployment.md`](deployment.md): what to run and configure.
- [`runbook.md`](runbook.md): symptoms and what to do.
- [`backup-and-restore.md`](backup-and-restore.md): backups and the restore drill.
- [`incident-response.md`](incident-response.md): a draft procedure for a security or personal-data incident: the legal clocks, what the software can tell you, how to stop the harm, and what is missing.
- [`alerts/pas.rules.yml`](alerts/pas.rules.yml): example Prometheus alerting rules for the server's metrics; the thresholds are yours to set. [`alerts/pas.rules.test.yml`](alerts/pas.rules.test.yml) shows each one firing and staying quiet (`just alert-rules`, run in CI).
- [`load-testing.md`](load-testing.md): benchmarks, load tests, the latency budgets and how to size a deployment.

Governance (DPIA, clinical safety, retention) is in [`../governance/`](../governance/README.md).
