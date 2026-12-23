# Documentation

A map by what you came to do. The specification in [`spec/`](../spec/index.md) decides behaviour; everything here explains or records.

| You want to | Start with |
|---|---|
| Try it on your own computer | [`INSTALL.md`](../INSTALL.md), then the [first-appointment tutorial](tutorials/first-appointment.md) |
| Write or change a message to patients | [Guide: writing a message to patients](tutorials/message-templates.md) |
| Know what it does, and for whom | [`README.md`](../README.md), [stakeholders and users](../spec/03-stakeholders-and-users.md), the [FAQ](faq/index.md) |
| Learn the words | [Glossary](../spec/04-glossary.md) |
| Understand why it is built this way | [Decision records](decisions/index.md), [`plan.md`](../plan.md) |
| Change it | [`CONTRIBUTING.md`](../CONTRIBUTING.md), [`AGENTS.md`](../AGENTS.md), [spec-driven development](../agents/spec-driven-development.md) |
| Call the API | Swagger UI on a running server (`/swagger-ui/`), [API surface](../spec/09-api-surface.md), the [sample payloads](../patient-administration-system-with-rust/examples/README.md) |
| Run it for an organisation | [Path to production](../governance/path-to-production.md) first, then [deployment](../operations/deployment.md), the [runbook](../operations/runbook.md) and [backup and restore](../operations/backup-and-restore.md) |
| Assure it (safety, privacy, security) | [`governance/`](../governance/README.md) (every document there is an unreviewed draft), [compliance](../spec/12-compliance.md), [`SECURITY.md`](../SECURITY.md), the [NHS DTAC self-assessment](united-kingdom/national-health-service/digital-technology-assessment-criteria/2.0/index.md) |
| Deploy it in the European Union | [`governance/european-union.md`](../governance/european-union.md): a draft map of the rules, what exists and what is missing |
| Know what the law says about who may write, share, see and remove a health record | [Duties and rights](duties-and-rights/index.md), 71 countries and territories: not legal advice, not reviewed |
| See what is done and what is not | [Implementation status](../spec/14-implementation-status.md) (generated), [`tasks.md`](../tasks.md), [open questions](../spec/16-open-questions.md) |
| Know what is wrong with it | The [audit of 2026-12-22](audits/2026-12-22.md) |

**Status.** Built and tested; not in use with real patients. What is left is people and contracts, and the faults in the [latest audit](audits/2026-12-22.md).
