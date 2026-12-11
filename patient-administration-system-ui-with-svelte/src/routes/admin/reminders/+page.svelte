<script lang="ts">
  import { enhance } from "$app/forms";
  import type { ActionData, PageData } from "./$types";
  import { CHANNELS } from "#lib/channels.js";
  import { i18n, t } from "#lib/i18n.svelte.js";
  import { actorShown } from "#lib/views.js";

  let { data, form }: { data: PageData; form: ActionData } = $props();

  const when = (iso: string) =>
    new Intl.DateTimeFormat(i18n.locale, { dateStyle: "medium", timeStyle: "short", timeZone: data.timeZone }).format(
      new Date(iso),
    );
</script>

<svelte:head><title>{t("admin.title")} – {t("app.name")}</title></svelte:head>
<h1>{t("admin.title")}</h1>

<!-- FR-248: one switch that stops every outgoing message to patients, for an incident. -->
<section class="messaging-pause" aria-labelledby="pause-heading">
  <h2 id="pause-heading">{t("admin.pause.heading")}</h2>
  {#if form && "pauseForm" in form && form.messageKey}
    <p class="error" role="alert">{t(form.messageKey)}</p>
  {/if}
  {#if !data.pause}
    <p class="error" role="alert">{t("admin.pause.unknown")}</p>
  {:else if data.pause.paused}
    <p class="warning"><strong>{t("admin.pause.paused")}</strong></p>
    {#if data.pause.paused_at}
      <p>{t("admin.pause.since", { when: when(data.pause.paused_at), who: actorShown(data.pause.paused_by) })}</p>
    {/if}
    {#if data.pause.reason}
      <p>{t("admin.pause.reason")}: {data.pause.reason}</p>
    {/if}
    <form method="POST" action="?/resume" use:enhance>
      <p>{t("admin.pause.resumeNote")}</p>
      <p><button class="button" type="submit">{t("admin.pause.resume")}</button></p>
    </form>
  {:else}
    <p>{t("admin.pause.running")}</p>
    <form method="POST" action="?/pause" use:enhance>
      <label for="pause-reason">{t("admin.pause.reasonLabel")}</label>
      <textarea id="pause-reason" name="reason" required maxlength="500"
        >{form && "reason" in form ? (form.reason ?? "") : ""}</textarea
      >
      <p><button class="button" type="submit">{t("admin.pause.pause")}</button></p>
    </form>
  {/if}
</section>

<p>{t("admin.intro")}</p>
<p>
  {t("admin.variables")}
  <code>{"{{ patient.name.given }}"}</code>, <code>{"{{ appointment.when }}"}</code>,
  <code>{"{{ appointment.start }}"}</code>,
  <code>{"{{ appointment.reason }}"}</code>, <code>{"{{ portal_url }}"}</code>
</p>

{#each data.templates as t0 (t0.id)}
  <form method="POST" action="?/save" use:enhance>
    <fieldset>
      <legend>{t0.name} <span lang={t0.locale.split("-")[0]}>({t0.locale})</span></legend>
      {#if form?.id === t0.id && form?.messageKey}<p class="error" role="alert">{t(form.messageKey)}</p>{/if}
      {#if form?.id === t0.id && form?.saved}<p role="status">{t("admin.saved")}</p>{/if}
      <input type="hidden" name="id" value={t0.id} />
      <input type="hidden" name="updated_at" value={t0.updated_at} />
      <label for={`subject-${t0.id}`}>{t("admin.subject")}</label>
      <input id={`subject-${t0.id}`} name="subject" type="text" value={t0.subject} required />
      <label for={`body-${t0.id}`}>{t("admin.message")}</label>
      <textarea id={`body-${t0.id}`} name="body_tera" required>{t0.body_tera}</textarea>
      <fieldset>
        <legend>{t("admin.channels")}</legend>
        {#each CHANNELS as c (c.id)}
          <label>
            <input type="checkbox" name="channels" value={c.id} checked={t0.channels.includes(c.id)} />
            {t(`channel.${c.id}`)}
          </label>
        {/each}
      </fieldset>
      <label><input type="checkbox" name="active" checked={t0.active} /> {t("admin.active")}</label>
      <p><button class="button" type="submit">{t("admin.save")}</button></p>
    </fieldset>
  </form>
{:else}
  <p>{t("admin.none")}</p>
{/each}
