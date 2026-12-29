<script lang="ts">
  import DataGrid from "@lilydesignsystem/svelte-data-grid";
  import type { DataGridColumn } from "@lilydesignsystem/svelte-data-grid";
  import type { PageData } from "./$types";
  import ListCut from "#lib/ListCut.svelte";
  import { i18n, t } from "#lib/i18n.svelte.js";
  import { localizePath } from "#lib/locales.js";

  let { data }: { data: PageData } = $props();
  const columns = $derived<DataGridColumn[]>([
    { id: "name", header: t("col.name"), sortable: true, type: "link" },
    // Only when someone listed goes by another name than their first (FR-283).
    ...(data.rows.some((r) => r.goesBy) ? [{ id: "goesBy", header: t("col.goesBy"), sortable: true }] : []),
    { id: "birthDate", header: t("col.birthDate"), sortable: true },
    { id: "id", header: t("col.patientId") },
  ]);
  // A name opens the patient's enquiry: everything held about them on one page (WPAS-3).
  const rows = $derived(
    data.rows.map((r) => ({
      ...r,
      name: {
        href: localizePath(`/enquiry?patient=${encodeURIComponent(String(r.id))}`, i18n.locale),
        label: String(r.name ?? "").trim() || String(r.id),
      },
    })),
  );
</script>

<svelte:head><title>{t("patients.title")} – {t("app.name")}</title></svelte:head>
<h1>{t("patients.title")}</h1>
<form method="GET" role="search">
  <label for="q">{t("patients.search")}</label>
  <input id="q" name="q" type="text" value={data.q} />
  <button class="button" type="submit">{t("patients.searchButton")}</button>
</form>
{#if data.q}
  {#if data.rows.length === 0}
    <p>{t("patients.none", { q: data.q })}</p>
  {:else}
    <!-- Before the list: someone who does not find a person here must know that the search was cut short (FND-38). -->
    <ListCut at={data.cutAt} />
    <DataGrid
      label={t("patients.gridLabel")}
      {columns}
      {rows}
      rowId={(r) => String(r.id)}
      locale={i18n.locale}
      exportFilename="patients"
    />
  {/if}
{/if}
