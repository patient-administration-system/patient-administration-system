<script lang="ts">
  import type { PageData } from "./$types";
  import { groupLabel } from "#lib/code-labels.js";
  import { i18n, t } from "#lib/i18n.svelte.js";

  let { data }: { data: PageData } = $props();
  const day = (iso: string) =>
    new Intl.DateTimeFormat(i18n.locale, { dateStyle: "medium", timeZone: data.timeZone }).format(new Date(iso));
  const number = (n: number | null) => (n === null ? "–" : new Intl.NumberFormat(i18n.locale).format(n));
  const share = (n: number | null) =>
    n === null ? "–" : new Intl.NumberFormat(i18n.locale, { style: "percent", maximumFractionDigits: 1 }).format(n);
  const query = (report: string, days: number, by: string[]) =>
    "?" +
    ([["report", report], ["days", String(days)], ...by.map((d) => ["by", d])] as [string, string][])
      .map(([k, v]) => `${k}=${encodeURIComponent(v)}`)
      .join("&");
</script>

<svelte:head><title>{t("insp.title")} – {t("app.name")}</title></svelte:head>
<h1>{t("insp.title")}</h1>
<p>{t("insp.intro", { k: number(data.summary.k) })}</p>

<nav aria-label={t("insp.report")}>
  <strong>{t("insp.report")}:</strong>
  {#each data.reports as r (r)}
    {#if r === data.report}
      <span aria-current="page">{t(`insp.report.${r}`)}</span>
    {:else}
      <a href={query(r, data.days, [])}>{t(`insp.report.${r}`)}</a>
    {/if}
  {/each}
</nav>

<nav aria-label={t("tol.window")}>
  <strong>{t("tol.window")}:</strong>
  {#each data.windows as w (w)}
    {#if w === data.days}
      <span aria-current="page">{t(`tol.window.${w}`)}</span>
    {:else}
      <a href={query(data.report, w, data.by)}>{t(`tol.window.${w}`)}</a>
    {/if}
  {/each}
</nav>

<form method="GET">
  <input type="hidden" name="report" value={data.report} />
  <input type="hidden" name="days" value={data.days} />
  <fieldset>
    <legend>{t("insp.groupBy")}</legend>
    {#each data.dims as d (d)}
      <label><input type="checkbox" name="by" value={d} checked={data.by.includes(d)} /> {t(`insp.dim.${d}`)}</label>
    {/each}
  </fieldset>
  <button type="submit">{t("insp.show")}</button>
</form>

<p data-testid="summary">
  {#if data.report === "outcomes"}
    {t("insp.total", { n: number(data.summary.total), s: number(data.summary.suppressed) })}
  {:else}
    {t("insp.refillTotal", {
      n: number(data.summary.total),
      rate: share(data.summary.overall),
      s: number(data.summary.suppressed),
    })}
  {/if}
</p>

{#if data.rows.length === 0}
  <p>{t("insp.none")}</p>
{:else}
  <table>
    <caption>
      {t(`insp.report.${data.report}`)}. {t("insp.caption", { from: day(data.from), to: day(data.to) })}
    </caption>
    <thead>
      <tr>
        {#each data.by as d (d)}
          <th scope="col">{t(`insp.dim.${d}`)}</th>
        {/each}
        {#each data.columns as c (c.key)}
          <th scope="col">{t(`insp.col.${c.key}`)}</th>
        {/each}
      </tr>
    </thead>
    <tbody>
      {#each data.rows as row, i (i)}
        <tr data-suppressed={row.suppressed}>
          {#each row.dims as v, j (j)}
            <td>{groupLabel(t, i18n.locale, data.by[j] ?? "", v)}</td>
          {/each}
          {#if row.suppressed}
            <td colspan={data.columns.length}>{t("insp.withheld")}</td>
          {:else}
            {#each data.columns as c, j (c.key)}
              <td>{c.share ? share(row.values[j] ?? null) : number(row.values[j] ?? null)}</td>
            {/each}
          {/if}
        </tr>
      {/each}
    </tbody>
  </table>
{/if}
