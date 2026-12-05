<script lang="ts">
  import GanttChart from "@lilydesignsystem/svelte-gantt-chart";
  import type { PageData } from "./$types";
  import { i18n, t } from "#lib/i18n.svelte.js";
  import { appointmentGantt, ganttRange } from "#lib/views.js";

  let { data }: { data: PageData } = $props();
  const tasks = $derived(appointmentGantt(data.appointments, t, data.timeZone));
  const range = $derived(ganttRange(data.appointments, data.today, data.timeZone));
</script>

<svelte:head><title>{t("schedule.title")} – {t("app.name")}</title></svelte:head>
<h1>{t("schedule.heading")}</h1>
{#if tasks.length === 0}
  <p>{t("schedule.empty")}</p>
{:else}
  <!-- Four weeks of days are wider than a phone, so the chart scrolls, not the page. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (the overflowing region must be keyboard-scrollable) -->
  <div class="chart-scroll" role="region" tabindex="0" aria-label={t("schedule.chartLabel")}>
    <GanttChart
      label={t("schedule.chartLabel")}
      {tasks}
      {range}
      today={data.today}
      timeUnit="day"
      locale={i18n.locale}
      readonly
    />
  </div>
{/if}

<style>
  .chart-scroll {
    max-width: 100%;
    overflow-x: auto;
  }
</style>
