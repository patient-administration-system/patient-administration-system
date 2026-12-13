# The Cyber Resilience Act and this project (EU-9)

**Dated 2026-12-13. Research note, first draft.** No lawyer or regulatory specialist has read it. It records who might carry duties under Regulation (EU) 2024/2847 (the Cyber Resilience Act, "CRA") for this project and for a deployer, and which duties would follow. It does not decide any of this. The person who decides is the deploying organisation's regulatory specialist (EU-3), with the project's owner for the project's own position.

## Sources read

- The text of Regulation (EU) 2024/2847, Articles 2, 3, 24, 64 and 71, read 2026-12-13 through the Springlex reproduction (`https://www.springlex.eu/en/packages/cra/cra-regulation/article-2/` and the pages for the other articles). Springlex says its text has no legal effect; the authentic text is in the Official Journal (OJ L 2024/2847, 20.11.2024). EUR-Lex returned an empty page on the day, so these quotes are **not yet checked against the Official Journal**.
- The European Commission, "Cyber Resilience Act – open source" (`https://digital-strategy.ec.europa.eu/en/policies/cra-open-source`), last updated 30 November 2026.

## What the Act says, as far as it matters here

- **Scope (Art. 2(1)):** it "applies to products with digital elements made available on the market". A product with digital elements is "a software or hardware product and its remote data processing solutions" (Art. 3(1)). Making available on the market means supply "in the course of a commercial activity, whether in return for payment or free of charge" (Art. 3(22)).
- **Medical devices are outside it (Art. 2(2)):** the Act "does not apply to products with digital elements to which" Regulation (EU) 2017/745 (medical devices) or 2017/746 (in vitro diagnostics) apply (also Recital 25).
- **Manufacturer (Art. 3(13)):** whoever "develops or manufactures products with digital elements" and markets them "under its name or trademark, whether for payment, monetisation or free of charge". A manufacturer carries the Act's full duties.
- **Free and open-source software:** in scope only when made available on the market. The Commission says products "not monetised by their manufacturers should not be considered to be a commercial activity", and "the CRA does not apply to developers who contribute with source code" to software "that are not under their responsibility". Recital 18: "the mere presence of regular releases should not in itself" make it commercial.
- **Open-source software steward (Art. 3(14)):** "a legal person, other than a manufacturer" that gives "support on a sustained basis for the development of specific products with digital elements" intended for commercial activities and "ensures the viability of those products". A steward must keep a documented cybersecurity policy, covering vulnerability handling (Art. 24(1)), and cooperate with market surveillance authorities on request (Art. 24(2)). Its reporting duties, Art. 14(1) for actively exploited vulnerabilities and 14(3) and (8) for severe incidents, apply to the extent set out in Art. 24(3). **No administrative fines** apply to stewards (Art. 64(10)(b)).
- **Dates (Art. 71(2)):** reporting under Article 14 has applied **since 11 September 2026**; the Act applies in full from **11 December 2027**.

## Who is what

| Party | Likely position | Why, and what would change it |
|---|---|---|
| The project as published here (source code under an open licence, no charge, no paid support) | **Probably neither manufacturer nor steward** | No commercial activity, and no legal person gives it sustained support: maintainers are individuals. It would change if a company or foundation took on sustained support (steward) or sold, monetised or supported it for payment under its own name (manufacturer). **To confirm with the owner:** whether any legal person stands behind the project, and whether any service is paid for. |
| A contributor | **Not covered** | The Commission page excludes contributors to software not under their responsibility. |
| A hospital or health body that runs the PAS for itself | **Probably not a manufacturer of it** | Using software is not making it available on the market. Its duties come from NIS2 instead (EU-5, [`nis2-security-measures.md`](nis2-security-measures.md)). It would change if the body supplied the PAS to other organisations, for example a regional body hosting it for several hospitals; that case is not settled here. |
| A company that packages, modifies, sells, hosts or supports the PAS for health bodies | **Likely the manufacturer** of what it supplies | It markets a product under its name in a commercial activity. It would carry the full duties: Article 14 reporting now, and everything else from 11 December 2027. |
| Any part qualified as medical device software (EU-3) | **Outside the CRA** | Art. 2(2): that part answers to Regulation (EU) 2017/745 instead. EU-3 decides whether any part qualifies; until then, assume none does. |

## What the project can do that helps any of them

These are useful whatever the answers above, because a manufacturer that builds on this project needs them from its supplier. None is required of the project as things stand.

- **A vulnerability policy that is already there:** [`SECURITY.md`](../SECURITY.md) says how to report a vulnerability. Art. 24(1) asks a steward for such a policy "in a verifiable manner"; a manufacturer needs the same from its upstream.
- **A software bill of materials that is already there:** each release builds CycloneDX SBOMs for the Rust workspace (`cargo cyclonedx`) and the UI (`pnpm sbom`) in the `sbom` job of [`release.yml`](../.github/workflows/release.yml), and [`SECURITY.md`](../SECURITY.md) says a release ships them. *(Corrected 2026-12-13: the first draft of this note said there was none.)* **Not checked in this note:** whether they meet the SBOM wording of the Act's essential requirements (Annex I), which was not read.
- **Security updates kept apart from feature releases:** the changelog does not mark security fixes separately today.

## Not done

- The quotes are not checked against the Official Journal text, because EUR-Lex returned an empty page on 2026-12-13.
- Annex I (essential requirements, vulnerability handling), the Commission's implementing acts and its guidance on open source (promised under Art. 26) were not read.
- No decision: the project's own position needs the owner (is there a legal person? is anything paid for?), and a deployer's position needs its regulatory specialist (EU-1, EU-3).
