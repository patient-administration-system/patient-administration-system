<script lang="ts">
  import CalendarView from "@lilydesignsystem/svelte-calendar";
  import type { CalendarEventField, CalendarView as Mode, DayArgs } from "@lilydesignsystem/svelte-calendar";
  import { untrack } from "svelte";
  import type { PageData } from "./$types";
  import { calendarLabels } from "#lib/calendar-labels.js";
  import { i18n, t } from "#lib/i18n.svelte.js";
  import { appointmentEvents } from "#lib/views.js";

  let { data }: { data: PageData } = $props();

  let view = $state<Mode>("month");
  // From the server, so the first HTML shows this month, with or without JavaScript.
  let anchorDate = $state(untrack(() => data.today));
  let search = $state("");

  const events = $derived(appointmentEvents(data.appointments, t, data.noshow, data.adjustments, data.timeZone));
  const fields = $derived<CalendarEventField[]>([
    { id: "time", header: t("col.time"), type: "text" },
    { id: "status", header: t("col.status"), type: "text" },
    // Only when the score is on and an appointment has one (CAP-12): the flag and why, beside the appointment.
    ...(data.adjustments.length > 0
      ? [{ id: "adjustments", header: t("adjustments.col"), type: "text" } as CalendarEventField]
      : []),
    ...(data.noshow.length > 0 ? [{ id: "support", header: t("noshow.col"), type: "text" } as CalendarEventField] : []),
  ]);
  const labels = $derived(calendarLabels(t, i18n.locale));
</script>

<svelte:head><title>{t("appointments.title")} – {t("app.name")}</title></svelte:head>
<h1>{t("appointments.title")}</h1>
{#if data.incompleteSupport}
  <p role="alert">{t("adjustments.col")} / {t("noshow.col")} — {t("error.502")}</p>
{/if}
<!-- The calendar draws nothing but the date in its grids unless the page draws the day. -->
{#snippet dayCell({ date, events: onDay, fieldText }: DayArgs)}
  <span class="day-number">{Number(date.slice(8))}</span>
  {#if onDay.length > 0}
    <ul class="day-events">
      {#each onDay as event (event.id)}
        <li>{event.title} <span class="day-status">{fieldText(event, "status")}</span></li>
      {/each}
    </ul>
  {/if}
{/snippet}

<CalendarView
  day={view === "agenda" ? undefined : dayCell}
  label={t("appointments.calendarLabel")}
  bind:view
  bind:anchorDate
  bind:search
  {events}
  today={data.today}
  locale={i18n.locale}
  messages={labels}
  eventFields={fields}
  exportFilename="appointments"
/>

<style>
  .day-events {
    margin: 0.25rem 0 0;
    padding: 0;
    list-style: none;
    font-size: 0.8125rem;
    overflow-wrap: anywhere;
  }
  .day-status {
    display: block;
    font-weight: 600;
  }
</style>
