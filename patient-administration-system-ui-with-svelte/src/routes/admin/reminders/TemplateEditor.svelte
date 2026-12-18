<script lang="ts">
  // One message template: what it says now, and a button that opens it in Lily's record editor (FR-6). The editor
  // holds a local draft; nothing is sent until Save, and a save the server refuses keeps what was typed.
  import { applyAction, deserialize } from "$app/forms";
  import { invalidateAll } from "$app/navigation";
  import {
    RecordEditor,
    RecordEditorDialog,
    createRecordDraft,
    itemsOf,
    required,
    valueOf,
    type RecordDraft,
    type RecordField,
  } from "@lilydesignsystem/svelte-record-editor";
  import { onMount } from "svelte";
  import { CHANNELS } from "#lib/channels.js";
  import { t } from "#lib/i18n.svelte.js";
  import type { PageData } from "./$types";

  type Template = PageData["templates"][number];
  type Key = "subject" | "body_tera" | "channels" | "active";

  let { template, saved = false }: { template: Template; saved?: boolean } = $props();

  const uid = $props.id();
  // The button does nothing until the page's script runs, so it says so.
  let ready = $state(false);
  onMount(() => {
    ready = true;
  });

  let open = $state(false);
  let busy = $state(false);
  let errorKey = $state("");
  // The template as it was when the editor opened. Its version goes with the save, so a change someone else made
  // meanwhile is refused, not overwritten (OFH-11).
  let opened = $state.raw<Template>();
  let draft = $state.raw<RecordDraft<Key>>();

  function fields(): RecordField<Key>[] {
    return [
      { key: "subject", kind: "text", label: t("admin.subject"), validate: required(t("admin.error.required")) },
      { key: "body_tera", kind: "paragraph", label: t("admin.message"), validate: required(t("admin.error.required")) },
      {
        key: "channels",
        kind: "set",
        label: t("admin.channels"),
        options: CHANNELS.map((c) => ({ value: c.id, label: t(`channel.${c.id}`) })),
        validate: required(t("admin.error.channelRequired")),
      },
      { key: "active", kind: "custom", label: t("admin.active"), ownLabel: true },
    ];
  }

  function edit() {
    opened = template;
    errorKey = "";
    draft = createRecordDraft(fields(), {
      subject: template.subject,
      body_tera: template.body_tera,
      channels: valueOf(template.channels),
      active: template.active ? "on" : "",
    });
    open = true;
  }

  const close = () => {
    open = false;
  };

  async function save(patch: Partial<Record<Key, string>>) {
    if (!opened || !draft) return;
    if (Object.keys(patch).length === 0) return close();
    const form = new FormData();
    form.set("id", opened.id);
    form.set("updated_at", opened.updated_at);
    form.set("subject", draft.draft.subject);
    form.set("body_tera", draft.draft.body_tera);
    // The order is the order they are tried in, so channels nobody changed go back exactly as they were stored.
    for (const c of patch.channels === undefined ? opened.channels : itemsOf(patch.channels))
      form.append("channels", c);
    if (draft.draft.active) form.set("active", "on");

    busy = true;
    errorKey = "";
    try {
      const response = await fetch("?/save", {
        method: "POST",
        body: form,
        headers: { accept: "application/json", "x-sveltekit-action": "true" },
      });
      const result = deserialize(await response.text());
      if (result.type === "failure") {
        errorKey = String(result.data?.messageKey ?? "admin.error.rejected");
        return;
      }
      if (result.type === "success") await invalidateAll();
      await applyAction(result);
      close();
    } catch {
      errorKey = "admin.error.rejected";
    } finally {
      busy = false;
    }
  }
</script>

<section class="template" aria-labelledby={`${uid}-name`}>
  <h2 id={`${uid}-name`}>{template.name} <span lang={template.locale.split("-")[0]}>({template.locale})</span></h2>
  {#if saved}<p role="status">{t("admin.saved")}</p>{/if}
  <dl>
    <dt>{t("admin.subject")}</dt>
    <dd>{template.subject}</dd>
    <dt>{t("admin.message")}</dt>
    <dd class="template-body">{template.body_tera}</dd>
    <dt>{t("admin.channels")}</dt>
    <dd>
      <ol>
        {#each template.channels as c (c)}<li>{t(`channel.${c}`)}</li>{/each}
      </ol>
    </dd>
  </dl>
  <p>{template.active ? t("admin.active") : t("admin.inactive")}</p>
  <p>
    <button
      class="button"
      type="button"
      id={`${uid}-edit`}
      aria-labelledby={`${uid}-edit ${uid}-name`}
      disabled={!ready}
      onclick={edit}
    >
      {t("admin.edit")}
    </button>
  </p>
</section>

<RecordEditorDialog
  bind:open
  heading={template.name}
  closeLabel={t("admin.close")}
  placement="side"
  {busy}
  onrequestclose={close}
>
  {#if errorKey}<p class="error" role="alert">{t(errorKey)}</p>{/if}
  {#if draft}
    <RecordEditor
      {draft}
      {busy}
      label={template.name}
      confirmLabel={t("admin.save")}
      cancelLabel={t("admin.cancel")}
      onconfirm={({ patch }) => void save(patch)}
      oncancel={close}
    >
      {#snippet custom({ id, value, change, label })}
        <label for={id}>
          <input
            {id}
            type="checkbox"
            checked={value === "on"}
            onchange={(e) => change(e.currentTarget.checked ? "on" : "")}
          />
          {label}
        </label>
      {/snippet}
    </RecordEditor>
  {/if}
</RecordEditorDialog>
