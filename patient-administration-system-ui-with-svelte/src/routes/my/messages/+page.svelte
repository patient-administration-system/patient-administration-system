<script lang="ts">
  import type { PageData } from "./$types";
  import { i18n, t } from "#lib/i18n.svelte.js";
  import { shownIn } from "#lib/views.js";
  let { data }: { data: PageData } = $props();
</script>

<svelte:head>
  <title>{t("myMessages.title")} – {t("app.name")}</title>
  <link rel="stylesheet" href="/assets/themes/patient.css" />
</svelte:head>

<h1>{t("myMessages.title")}</h1>
{#if data.messages.length === 0}
  <p>{t("myMessages.empty")}</p>
{:else}
  <ul class="messages">
    {#each data.messages as m (m.id)}
      <!-- In the language it was written in, which need not be the page's: a screen reader takes its voice from `lang`. -->
      <li>
        <h2 lang={m.locale} dir="auto">{m.rendered_subject}</h2>
        <p><time datetime={m.created_at}>{shownIn(data.timeZone, i18n.locale, m.created_at, "date")}</time></p>
        <p class="body" lang={m.locale} dir="auto">{m.rendered_body}</p>
      </li>
    {/each}
  </ul>
  {#if data.olderHref}
    <p><a href={data.olderHref}>{t("myMessages.older")}</a></p>
  {/if}
{/if}

<style>
  /* The line breaks are part of the message. */
  .body {
    white-space: pre-line;
  }
</style>
