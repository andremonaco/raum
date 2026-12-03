import { Dialog as DialogPrimitive } from "@kobalte/core/dialog";
import { invoke } from "@tauri-apps/api/core";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { For, Show, createResource, createSignal, untrack, type Component } from "solid-js";
import { PROJECT_COLOR_PALETTE } from "../lib/projectColors";
import { PROJECT_SIGIL_PALETTE, SIGIL_RESET, deriveSigilFromSlug } from "../lib/projectSigils";
import { removeProject, upsertProject, type ProjectListItem } from "../stores/projectStore";
import { clearWorktreeListCache } from "../stores/worktreeStore";
import { ProjectHydrationSettings, type ProjectHydration } from "./project-hydration-settings";
import { DoppelProjectKnowledge } from "./settings-modal/doppel-project";
import { SECTIONS } from "./settings-modal/nav";
import { SettingsCloseIcon, SettingsPanel } from "./settings-modal/shared";
import { Button } from "./ui/button";
import { Dialog, DialogContent, DialogPortal, DialogTitle } from "./ui/dialog";
import { Select } from "./ui/select";
import { UnlinkProjectModal } from "./unlink-project-modal";
import { WorktreeSetupSection } from "./worktree-setup-section";
import "./settings-modal/settings.css";
import "./project-settings.css";

interface EffectiveProjectDto {
  color: string;
  sigil: string;
  hydration: Omit<ProjectHydration, "mode" | "exclude"> &
    Partial<Pick<ProjectHydration, "mode" | "exclude">>;
  hydrationFromRepository: boolean;
  worktreeFromRepository: boolean;
  worktree: {
    pathStrategy: "sibling-group" | "nested" | "custom";
    pathPattern: string;
    branchPrefixMode: "none" | "username" | "custom";
    branchPrefixCustom: string | null;
    hooks: { preCreate: string | null; postCreate: string | null; timeoutSecs: number };
  };
}

export interface ProjectSettingsDialogProps {
  project: ProjectListItem;
  open: boolean;
  onClose: () => void;
}

const PROJECT_SECTION_IDS = ["worktrees", "appearance", "doppel"];
const projectSections = SECTIONS.filter(({ id }) => PROJECT_SECTION_IDS.includes(id)).sort(
  (a, b) => PROJECT_SECTION_IDS.indexOf(a.id) - PROJECT_SECTION_IDS.indexOf(b.id),
);
const projectName = (project: ProjectListItem) => project.name || project.slug;
const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));

const HookField: Component<{
  label: string;
  placeholder: string;
  value: string;
  disabled: boolean;
  onChange: (path: string) => void;
  onBrowse: () => void;
}> = (props) => (
  <div class="flex items-end gap-2">
    <label class="flex min-w-0 flex-1 flex-col gap-1.5 text-xs">
      <span>{props.label}</span>
      <input
        type="text"
        class="settings-control w-full"
        placeholder={props.placeholder}
        value={props.value}
        disabled={props.disabled}
        onInput={(e) => props.onChange(e.currentTarget.value)}
      />
    </label>
    <Show when={!props.disabled}>
      <Button
        type="button"
        variant="outline"
        aria-label={`Browse for ${props.label.toLowerCase()} script`}
        onClick={() => props.onBrowse()}
      >
        Browse…
      </Button>
    </Show>
  </div>
);

const ProjectSettingsForm: Component<
  ProjectSettingsDialogProps & { effective: EffectiveProjectDto }
> = (props) => {
  // The keyed form is recreated when the loaded settings change.
  const initial = untrack(() => props.effective);
  const [section, setSection] = createSignal("worktrees");
  const [hex, setHex] = createSignal(initial.color);
  const [sigilOverride, setSigilOverride] = createSignal<string | null>(null);
  const initialHydration: ProjectHydration = {
    ...initial.hydration,
    mode: initial.hydration.mode ?? "auto",
    exclude: initial.hydration.exclude ?? [],
  };
  const [hydration, setHydration] = createSignal(initialHydration);
  const [preCreate, setPreCreate] = createSignal(initial.worktree.hooks.preCreate ?? "");
  const [activePostCreate, setActivePostCreate] = createSignal(
    initial.worktree.hooks.postCreate ?? "",
  );
  const [postCreateDraft, setPostCreateDraft] = createSignal<string | null>(null);
  const [timeoutSecs, setTimeoutSecs] = createSignal(initial.worktree.hooks.timeoutSecs);
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal("");
  const [unlinkOpen, setUnlinkOpen] = createSignal(false);
  let pageScroll: HTMLDivElement | undefined;

  const hexValid = () =>
    hex() === initial.color ||
    /^#(?:[\da-f]{3}|[\da-f]{4}|[\da-f]{6}|[\da-f]{8})$/i.test(hex().trim());
  const color = () => (hexValid() ? hex().trim() : initial.color);
  const derivedSigil = () => deriveSigilFromSlug(props.project.slug);
  const sigil = () => {
    const override = sigilOverride();
    return override === SIGIL_RESET ? derivedSigil() : (override ?? initial.sigil);
  };
  const hooksChanged = () =>
    !initial.worktreeFromRepository &&
    (preCreate().trim() !== (initial.worktree.hooks.preCreate ?? "") ||
      postCreateDraft() !== null ||
      timeoutSecs() !== initial.worktree.hooks.timeoutSecs);
  const hydrationChanged = () =>
    !initial.hydrationFromRepository &&
    JSON.stringify(hydration()) !== JSON.stringify(initialHydration);
  const changed = () =>
    color() !== initial.color || sigilOverride() !== null || hooksChanged() || hydrationChanged();

  function selectSection(id: string) {
    setSection(id);
    if (pageScroll) pageScroll.scrollTop = 0;
  }

  async function pickHookScript(setter: (value: string) => void) {
    try {
      const selection = await openDialog({
        multiple: false,
        directory: false,
        title: "Select hook script",
      });
      if (typeof selection === "string") setter(selection);
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function save() {
    if (saving() || !changed() || !hexValid()) return;

    setSaving(true);
    setError("");
    try {
      const override = sigilOverride();
      const updated = await invoke<ProjectListItem>("project_update", {
        update: {
          slug: props.project.slug,
          ...(color() !== initial.color ? { color: color() } : {}),
          ...(override !== null ? { sigil: override } : {}),
          ...(hydrationChanged() ? { hydration: hydration() } : {}),
          ...(hooksChanged()
            ? {
                worktree: {
                  ...initial.worktree,
                  hooks: {
                    preCreate: preCreate().trim() || null,
                    postCreate: (postCreateDraft() ?? activePostCreate()).trim() || null,
                    timeoutSecs: timeoutSecs(),
                  },
                },
                preservePostCreateHook: postCreateDraft() === null,
              }
            : {}),
        },
      });
      upsertProject(updated);
      props.onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <>
      <div class="settings-compact-nav shrink-0 border-b border-border-subtle px-4 py-2">
        <Select
          aria-label="Project settings section"
          class="w-full"
          value={section()}
          options={projectSections.map((item) => ({ value: item.id, label: item.label }))}
          onChange={selectSection}
        />
      </div>

      <div class="flex min-h-0 flex-1">
        <nav
          aria-label="Project settings sections"
          class="settings-rail flex flex-col gap-0.5 overflow-y-auto p-2.5 py-4"
        >
          <div class="mb-4 min-w-0 px-2.5">
            <p class="truncate text-[13px] font-semibold" title={projectName(props.project)}>
              {projectName(props.project)}
            </p>
            <p
              class="mt-1 truncate text-[11px] text-muted-foreground"
              title={props.project.rootPath}
            >
              {props.project.rootPath}
            </p>
          </div>
          <For each={projectSections}>
            {(item) => (
              <button
                type="button"
                aria-current={section() === item.id ? "page" : undefined}
                class="settings-nav-item focus-ring"
                onClick={() => selectSection(item.id)}
              >
                {item.icon()}
                {item.label}
              </button>
            )}
          </For>
        </nav>

        <div
          ref={(node) => (pageScroll = node)}
          class="settings-scroll min-w-0 flex-1 overflow-y-auto"
        >
          <div class="settings-page" hidden={section() !== "worktrees"}>
            <header class="mb-5">
              <h2 class="settings-page-title">Worktrees</h2>
              <p class="settings-description mt-1.5">
                Choose what new worktrees inherit and how they’re set up.
              </p>
            </header>
            <div class="settings-page-content">
              <ProjectHydrationSettings
                value={hydration()}
                fromRepository={initial.hydrationFromRepository}
                onChange={setHydration}
              />
              <SettingsPanel title="Environment setup">
                <div class="settings-list">
                  <WorktreeSetupSection
                    slug={props.project.slug}
                    open={props.open}
                    settingsChanged={hydrationChanged() || hooksChanged()}
                    onActive={setActivePostCreate}
                    onApproved={(path) => {
                      setActivePostCreate(path);
                      setPostCreateDraft(null);
                    }}
                  />
                  <details class="project-settings-disclosure">
                    <summary class="settings-row focus-ring">
                      <span>
                        <span class="settings-row-title block font-semibold">Custom hooks</span>
                        <span class="settings-description mt-0.5 block">
                          {initial.worktreeFromRepository
                            ? "Managed by .raum.toml."
                            : "Run your own scripts around worktree creation."}
                        </span>
                      </span>
                    </summary>
                    <div class="flex flex-col gap-3 px-3.5 pb-3.5">
                      <HookField
                        label="Pre-create"
                        placeholder="scripts/pre-worktree.sh"
                        value={preCreate()}
                        disabled={initial.worktreeFromRepository}
                        onChange={setPreCreate}
                        onBrowse={() => void pickHookScript(setPreCreate)}
                      />
                      <HookField
                        label="Post-create"
                        placeholder="scripts/post-worktree.sh"
                        value={postCreateDraft() ?? activePostCreate()}
                        disabled={initial.worktreeFromRepository}
                        onChange={setPostCreateDraft}
                        onBrowse={() => void pickHookScript(setPostCreateDraft)}
                      />
                      <label class="flex flex-wrap items-center gap-2 text-xs">
                        <span>Hook timeout</span>
                        <input
                          type="number"
                          min="0"
                          max="4294967295"
                          step="1"
                          class="settings-control w-22"
                          value={timeoutSecs()}
                          disabled={initial.worktreeFromRepository}
                          onInput={(e) =>
                            setTimeoutSecs(
                              Math.min(
                                4294967295,
                                Math.max(0, Math.floor(e.currentTarget.valueAsNumber || 0)),
                              ),
                            )
                          }
                        />
                        <span class="text-muted-foreground">seconds (0 for no limit)</span>
                      </label>
                      <p class="settings-description">
                        Scripts run with your permissions. Relative paths resolve from the project
                        root.
                      </p>
                    </div>
                  </details>
                </div>
              </SettingsPanel>
            </div>
          </div>

          <div class="settings-page" hidden={section() !== "appearance"}>
            <header class="mb-5">
              <h2 class="settings-page-title">Appearance</h2>
              <p class="settings-description mt-1.5">
                Choose how this project appears in the tab bar.
              </p>
            </header>
            <div class="settings-page-content">
              <SettingsPanel title="Project tab">
                <div class="settings-list">
                  <div class="settings-row">
                    <div
                      class="flex min-w-0 items-center gap-2 rounded-md border border-border-subtle bg-active px-2.5 py-1.5 text-xs"
                      role="group"
                      aria-label="Project tab preview"
                    >
                      <span
                        aria-hidden="true"
                        class="shrink-0 text-[15px]"
                        style={{ color: color() }}
                      >
                        {sigil()}
                      </span>
                      <span class="truncate">{projectName(props.project)}</span>
                    </div>
                  </div>
                  <div class="project-settings-appearance-controls">
                    <div class="px-3.5 py-3">
                      <h4 class="settings-row-title font-semibold">Color</h4>
                      <div
                        class="mt-2 grid w-fit grid-cols-5 gap-2"
                        role="group"
                        aria-label="Project colors"
                      >
                        <For each={PROJECT_COLOR_PALETTE}>
                          {(item) => (
                            <button
                              type="button"
                              class="focus-ring size-6 rounded-md border border-border-subtle"
                              style={{ "background-color": item }}
                              aria-label={`Color ${item}`}
                              aria-pressed={hexValid() && color().toLowerCase() === item}
                              onClick={() => setHex(item)}
                            />
                          )}
                        </For>
                      </div>
                      <label class="mt-3 flex items-center gap-2 text-xs">
                        <span>Hex</span>
                        <input
                          class="settings-control w-28"
                          type="text"
                          spellcheck={false}
                          value={hex()}
                          aria-invalid={!hexValid()}
                          onInput={(e) => setHex(e.currentTarget.value)}
                        />
                      </label>
                      <Show when={!hexValid()}>
                        <p class="mt-1.5 text-xs text-destructive" role="alert">
                          Enter a hex color such as #22d3ee.
                        </p>
                      </Show>
                    </div>
                    <div class="px-3.5 py-3">
                      <h4 class="settings-row-title font-semibold">Sigil</h4>
                      <div
                        class="mt-2 grid max-w-80 grid-cols-8 gap-1"
                        role="group"
                        aria-label="Project sigils"
                      >
                        <For each={PROJECT_SIGIL_PALETTE}>
                          {(glyph) => (
                            <button
                              type="button"
                              class="focus-ring h-7 rounded-md text-xs hover:bg-hover"
                              style={{ color: color() }}
                              aria-label={`Pick sigil ${glyph}`}
                              aria-pressed={glyph === sigil()}
                              onClick={() => setSigilOverride(glyph)}
                            >
                              {glyph}
                            </button>
                          )}
                        </For>
                      </div>
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        class="mt-2"
                        onClick={() => setSigilOverride(SIGIL_RESET)}
                      >
                        Reset to derived ({derivedSigil()})
                      </Button>
                    </div>
                  </div>
                </div>
              </SettingsPanel>

              <SettingsPanel title="Project folder">
                <div class="settings-row">
                  <code class="min-w-0 text-xs text-muted-foreground [overflow-wrap:anywhere]">
                    {props.project.rootPath}
                  </code>
                  <Button
                    type="button"
                    variant="ghost"
                    class="text-destructive hover:bg-destructive/10 hover:text-destructive"
                    onClick={() => setUnlinkOpen(true)}
                  >
                    Unlink project…
                  </Button>
                </div>
              </SettingsPanel>
            </div>
          </div>

          <Show when={section() === "doppel"}>
            <div class="settings-page">
              <header class="mb-5">
                <h2 class="settings-page-title">doppel</h2>
                <p class="settings-description mt-1.5">
                  What doppel knows about this project. Read it, correct it, or add to it; changes
                  here apply at once.
                </p>
              </header>
              <div class="settings-page-content">
                <DoppelProjectKnowledge slug={props.project.slug} />
              </div>
            </div>
          </Show>
        </div>
      </div>

      <div class="shrink-0 border-t border-border-subtle px-4 py-3">
        <Show when={error()}>
          <p
            class="mb-2 max-h-24 overflow-auto rounded-md bg-destructive/10 p-2 text-xs text-destructive [overflow-wrap:anywhere]"
            role="alert"
          >
            {error()}
          </p>
        </Show>
        <div class="flex justify-end gap-2">
          <Button type="button" variant="outline" disabled={saving()} onClick={props.onClose}>
            Cancel
          </Button>
          <Button
            type="button"
            disabled={saving() || !hexValid() || !changed()}
            onClick={() => void save()}
          >
            {saving() ? "Saving…" : "Save changes"}
          </Button>
        </div>
      </div>
      <UnlinkProjectModal
        open={unlinkOpen()}
        project={props.project}
        onClose={() => setUnlinkOpen(false)}
        onUnlinked={() => {
          removeProject(props.project.slug);
          clearWorktreeListCache(props.project.slug);
          props.onClose();
        }}
      />
    </>
  );
};

export const ProjectSettingsDialog: Component<ProjectSettingsDialogProps> = (props) => {
  const [effective, { refetch }] = createResource(
    () => props.open && props.project.slug,
    async (slug) => {
      try {
        const value = await invoke<EffectiveProjectDto | null>("project_config_effective", {
          slug,
        });
        return value ? { value } : { error: "This project is no longer registered." };
      } catch (e) {
        return { error: errorText(e) };
      }
    },
  );

  return (
    <Dialog open={props.open} onOpenChange={(open) => !open && props.onClose()}>
      <DialogPortal>
        <DialogContent
          showCloseButton={false}
          class="settings-window project-settings-window flex h-[min(610px,calc(100dvh-24px))] w-[min(860px,calc(100vw-24px))] max-w-none flex-col gap-0 p-0 duration-150 sm:max-w-none"
        >
          <div class="settings-header">
            <span class="text-[15px]" style={{ color: props.project.color }} aria-hidden="true">
              {props.project.sigil}
            </span>
            <DialogTitle class="settings-header-title">Project settings</DialogTitle>
            <span class="project-settings-header-name min-w-0 truncate text-xs text-muted-foreground">
              {projectName(props.project)}
            </span>
            <DialogPrimitive.CloseButton
              class="focus-ring ml-auto grid size-7 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-hover hover:text-foreground"
              aria-label="Close project settings"
            >
              <SettingsCloseIcon />
            </DialogPrimitive.CloseButton>
          </div>
          <Show
            when={!effective.loading && effective()?.value}
            keyed
            fallback={
              <div class="settings-page">
                <Show
                  when={!effective.loading && effective()?.error}
                  fallback={
                    <p class="settings-description" role="status">
                      Loading project settings…
                    </p>
                  }
                >
                  {(error) => (
                    <>
                      <p class="settings-description" role="alert">
                        {error()}
                      </p>
                      <Button
                        type="button"
                        variant="outline"
                        class="mt-3"
                        onClick={() => void refetch()}
                      >
                        Retry
                      </Button>
                    </>
                  )}
                </Show>
              </div>
            }
          >
            {(value) => <ProjectSettingsForm {...props} effective={value} />}
          </Show>
        </DialogContent>
      </DialogPortal>
    </Dialog>
  );
};
