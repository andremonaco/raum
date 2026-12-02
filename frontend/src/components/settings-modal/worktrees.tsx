import { Component, Show, createEffect, createResource, createSignal, on } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import { cx } from "~/lib/cva";
import { tildify } from "~/lib/pathDisplay";

import { WORKTREE_PRESETS } from "./constants";
import { SettingsPanel } from "./shared";
import type { ProjectListItem, WorktreePresetKey } from "./types";
import { detectPreset, renderPathPreview } from "./utils";

const PresetRow: Component<{
  checked: boolean;
  disabled?: boolean;
  title: string;
  description: string;
  pattern: string;
  onSelect: () => void;
}> = (props) => {
  return (
    <button
      type="button"
      onClick={() => !props.disabled && props.onSelect()}
      disabled={props.disabled}
      aria-pressed={props.checked}
      class={cx(
        "settings-toggle flex w-full items-start gap-3 px-3.5 py-2.5 text-left disabled:opacity-50",
        props.checked ? "bg-active" : "enabled:hover:bg-hover",
      )}
    >
      <span
        class={cx(
          "mt-0.5 grid size-3.5 shrink-0 place-items-center rounded-full border",
          props.checked ? "border-foreground" : "border-foreground-dim",
        )}
        aria-hidden="true"
      >
        <Show when={props.checked}>
          <span class="size-1.5 rounded-full bg-foreground" />
        </Show>
      </span>
      <div class="min-w-0 flex-1">
        <p class="settings-row-title font-medium">{props.title}</p>
        <p class="settings-description">{props.description}</p>
        <Show when={props.pattern}>
          <p class="settings-description mt-1 break-all">{props.pattern}</p>
        </Show>
      </div>
    </button>
  );
};

export const WorktreesSection: Component<{ active: boolean }> = (props) => {
  const [pattern, setPattern] = createSignal<string>(WORKTREE_PRESETS.nested);
  const [customDraft, setCustomDraft] = createSignal<string>(WORKTREE_PRESETS.nested);
  const [preset, setPreset] = createSignal<WorktreePresetKey>("nested");
  const [saving, setSaving] = createSignal(false);
  const [seeded, setSeeded] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | undefined>(undefined);

  // Seed from config when the section mounts (runs once because the modal
  // keeps sections mounted and toggles visibility via `hidden`).
  void (async () => {
    try {
      const cfg = await invoke<{ worktreeConfig?: { pathPattern?: string } }>("config_get");
      const p = cfg.worktreeConfig?.pathPattern?.trim();
      const effective = p && p.length > 0 ? p : WORKTREE_PRESETS.nested;
      setPattern(effective);
      setCustomDraft(effective);
      setPreset(detectPreset(effective));
    } catch {
      // leave defaults — invalid config shouldn't block the UI.
    } finally {
      setSeeded(true);
    }
  })();

  const [projects, { refetch: refreshProjects }] = createResource<ProjectListItem[]>(async () => {
    try {
      return await invoke<ProjectListItem[]>("project_list");
    } catch {
      return [];
    }
  });

  const previewProject = () => projects()?.[0];
  const previewRoot = () => tildify(previewProject()?.rootPath) || "~/example-project";
  const previewBranch = "feat/new-darkmode";

  const previewPath = () => renderPathPreview(pattern(), previewRoot(), previewBranch);

  async function persist(next: string) {
    setSaving(true);
    setSaveError(undefined);
    try {
      const stored = await invoke<string>("config_set_worktree_path_pattern", {
        pattern: next,
      });
      // Backend echoes the effective pattern (e.g. empty → built-in default).
      // Re-sync if the stored value differs from what the UI sent.
      if (stored !== next) {
        setPattern(stored);
        setCustomDraft(stored);
        setPreset(detectPreset(stored));
      }
    } catch (e) {
      setSaveError(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  }

  function selectPreset(next: WorktreePresetKey) {
    setPreset(next);
    if (next === "custom") {
      // Don't persist yet — wait for the user to edit + blur. Seed the draft
      // from the currently-stored pattern so they can tweak rather than start
      // from scratch.
      setCustomDraft(pattern());
      return;
    }
    const p = WORKTREE_PRESETS[next];
    setPattern(p);
    setCustomDraft(p);
    void persist(p);
  }

  function commitCustom() {
    const next = customDraft().trim();
    if (!next) return;
    if (next === pattern()) return;
    setPattern(next);
    void persist(next);
  }

  // Watch the modal becoming active — re-check projects so a project added
  // while the modal was closed still shows up in the preview.
  createEffect(
    on(
      () => props.active,
      (active) => {
        if (active) void refreshProjects();
      },
    ),
  );

  return (
    <div class="settings-page-content">
      <SettingsPanel title="Worktree location">
        <div class="settings-list overflow-hidden rounded-b-lg">
          <PresetRow
            checked={preset() === "nested"}
            disabled={!seeded() || saving()}
            title="Nested"
            description="Lives under a .raum/ folder at the project root. raum adds .raum/ to .gitignore the first time you use this. This is the default."
            pattern={WORKTREE_PRESETS.nested}
            onSelect={() => selectPreset("nested")}
          />
          <PresetRow
            checked={preset() === "parent"}
            disabled={!seeded() || saving()}
            title="Parent"
            description="Dropped next to the project in a <name>-worktrees/ directory in the parent folder."
            pattern={WORKTREE_PRESETS.parent}
            onSelect={() => selectPreset("parent")}
          />
          <PresetRow
            checked={preset() === "custom"}
            disabled={!seeded() || saving()}
            title="Custom"
            description="Write your own pattern using the tokens below."
            pattern=""
            onSelect={() => selectPreset("custom")}
          />
        </div>
        <Show when={preset() === "custom"}>
          <label class="flex flex-col gap-1.5 border-t border-border-subtle px-3.5 py-3">
            <span class="settings-row-title">Custom pattern</span>
            <input
              type="text"
              class="settings-control w-full"
              placeholder="{repo-root}/.raum/{branch-slug}"
              value={customDraft()}
              onInput={(e) => setCustomDraft(e.currentTarget.value)}
              onBlur={commitCustom}
              disabled={saving()}
            />
            <span class="settings-description">
              Tokens: <code class="rounded bg-muted px-1 py-px font-mono">{"{repo-root}"}</code>,{" "}
              <code class="rounded bg-muted px-1 py-px font-mono">{"{base-folder}"}</code>,{" "}
              <code class="rounded bg-muted px-1 py-px font-mono">{"{parent-dir}"}</code>,{" "}
              <code class="rounded bg-muted px-1 py-px font-mono">{"{branch-slug}"}</code>,{" "}
              <code class="rounded bg-muted px-1 py-px font-mono">{"{branch-name}"}</code>.
            </span>
          </label>
        </Show>
      </SettingsPanel>

      <SettingsPanel title="Path preview">
        <div class="px-3.5 py-3">
          <p class="settings-description">
            Example for branch{" "}
            <code class="rounded bg-muted px-1 py-px font-mono">{previewBranch}</code>
            <Show
              when={previewProject()}
              fallback={<> in a hypothetical project (no projects registered yet)</>}
            >
              {" "}
              in {previewProject()?.name}
            </Show>
            :
          </p>
          <p
            class="mt-2 rounded-md border border-border bg-surface-sunken px-2.5 py-2 text-xs break-all"
            data-testid="worktree-preview"
          >
            {previewPath()}
          </p>
        </div>
      </SettingsPanel>

      <Show when={saveError()}>
        <div class="rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {saveError()}
        </div>
      </Show>
    </div>
  );
};
