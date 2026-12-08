import {
  Component,
  For,
  Show,
  createEffect,
  createMemo,
  createResource,
  createSignal,
  createUniqueId,
  onCleanup,
  onMount,
  untrack,
} from "solid-js";
import { Dynamic } from "solid-js/web";
import { invoke } from "@tauri-apps/api/core";

import { cx } from "~/lib/cva";

import { kindDisplayLabel, type AgentKind } from "../../lib/agentKind";
import { forceMaximizedPane, maximizedPaneId } from "../../stores/runtimeLayoutStore";
import { CheckIcon, ChevronDownIcon, HARNESS_ICONS } from "../icons";
import { Button } from "../ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { KIND_LABELS } from "./constants";
import {
  clearReviewPicker,
  pendingReviewPicker,
  type PendingReviewPicker,
} from "./review-picker-store";
import { spawnReview } from "./review-spawn";

/**
 * Wire shape mirroring `raum_core::harness::HarnessModel`.
 */
interface HarnessModel {
  id: string;
  label: string;
  supportedEfforts: string[];
  defaultEffort?: string;
}

/** A segmented choice in the app's control style: a sunken well the height of
 *  a field, the chosen segment on the quiet `selected` fill. */
const SEGMENTED = "flex h-8 gap-0.5 rounded-md border border-input bg-background p-0.5";
const SEGMENT =
  "focus-ring flex min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[5px] px-1.5 text-xs text-muted-foreground transition-colors duration-[var(--motion-fast)] hover:bg-hover hover:text-foreground aria-checked:bg-selected aria-checked:font-medium aria-checked:text-foreground";

/** An effort level as Settings names it. */
const effortLabel = (effort: string): string =>
  effort === "xhigh" ? "Extra high" : effort.charAt(0).toUpperCase() + effort.slice(1);

/** Harnesses that can review, in the order the picker lists them. */
const REVIEWER_KINDS: readonly AgentKind[] = ["claude-code", "codex", "opencode"];

/**
 * Pre-spawn picker for a cross-harness review (`startReview` opens it). It
 * shows over the reviewed pane and lets the user choose the reviewer: its
 * harness (installed ones, defaulting to a different harness than the one
 * under review — that is the point of a cross-harness review), then a model
 * and effort for that harness via `list_harness_models`. Confirm hands the
 * choice to `spawnReview`, which renders the brief and spawns the reviewer
 * next to the reviewed pane; cancel (Esc / backdrop / Cancel) drops the review
 * without leaving artefacts.
 *
 * Mounted from `<PaneOverlayFrame>` on the pane's rect; it declares its own
 * size container (`.review-picker-overlay`), so it sizes itself relative to
 * the pane.
 */
export const ReviewPickerOverlay: Component<{ cellId: string }> = (props) => {
  const active = createMemo<PendingReviewPicker | null>(() => {
    const p = pendingReviewPicker();
    return p && p.cellId === props.cellId ? p : null;
  });

  // Keyed: a new review of this pane starts from a fresh picker.
  return (
    <Show when={active()} keyed>
      {(picker) => <PickerBody picker={picker} />}
    </Show>
  );
};

const PickerBody: Component<{ picker: PendingReviewPicker }> = (props) => {
  // Auto-expand the host pane for the duration of the picker so the card
  // has full room to render even on short panes. Restore on unmount, but
  // only if our maximize is still in effect — bail out if the user toggled
  // max manually mid-picker so we never clobber a deliberate choice.
  const prevMaxId = untrack(maximizedPaneId);
  const cellId = untrack(() => props.picker.cellId);
  if (prevMaxId !== cellId) {
    forceMaximizedPane(cellId);
  }
  onCleanup(() => {
    if (maximizedPaneId() === cellId) {
      forceMaximizedPane(prevMaxId);
    }
    // The picker's pane left the view (closed, minimized, another project or
    // the spotlight in front) with the picker still open: that cancels it.
    // Left pending, it would keep the native grid without a focused pane
    // (`nativeGrid.ts` hands the keyboard to the webview while a picker is
    // pending), so no terminal could take the keyboard again. A new picker
    // that replaced this one is left alone.
    if (pendingReviewPicker() === props.picker) clearReviewPicker();
  });

  // Installed harnesses (`harnesses_check`); every reviewer harness when the
  // check fails or finds none, so the picker never offers nothing.
  const [installed] = createResource(async (): Promise<readonly AgentKind[]> => {
    try {
      const report = await invoke<{ harnesses?: { kind: string; found: boolean }[] }>(
        "harnesses_check",
      );
      const found = new Set((report?.harnesses ?? []).filter((h) => h.found).map((h) => h.kind));
      const kinds = REVIEWER_KINDS.filter((kind) => found.has(kind));
      return kinds.length > 0 ? kinds : REVIEWER_KINDS;
    } catch {
      return REVIEWER_KINDS;
    }
  });
  const kinds = (): readonly AgentKind[] => installed() ?? REVIEWER_KINDS;

  const [chosenKind, setChosenKind] = createSignal<AgentKind | null>(null);
  const reviewerKind = createMemo<AgentKind>(() => {
    const chosen = chosenKind();
    const offered = kinds();
    if (chosen && offered.includes(chosen)) return chosen;
    return offered.find((kind) => kind !== props.picker.reviewedKind) ?? offered[0];
  });

  // Every offered harness's models, fetched once when the picker opens (the
  // backend answers from its cache). Switching the harness then reads a list
  // that is already here: no loading state in between, so the sheet does not
  // collapse and grow again.
  const [lists, setLists] = createSignal<Partial<Record<AgentKind, HarnessModel[]>>>({});
  createEffect(() => {
    for (const kind of kinds()) {
      if (untrack(lists)[kind]) continue;
      void invoke<HarnessModel[]>("list_harness_models", { kind })
        .then((out) => (Array.isArray(out) ? out : []))
        .catch((e) => {
          console.warn("[review-picker] list_harness_models failed", e);
          return [] as HarnessModel[];
        })
        .then((out) => setLists((prev) => (prev[kind] ? prev : { ...prev, [kind]: out })));
    }
  });
  /** The chosen harness's models; undefined until its list has arrived. */
  const models = (): HarnessModel[] | undefined => lists()[reviewerKind()];

  const [selectedModelId, setSelectedModelId] = createSignal<string | null>(null);
  const [selectedEffort, setSelectedEffort] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  // Whenever a model list lands (first load, another harness, a refresh),
  // select its first model unless the current choice is in it.
  createEffect(() => {
    const list = models();
    if (!list || list.length === 0) return;
    const current = untrack(selectedModelId);
    if (current !== null && list.some((m) => m.id === current)) return;
    setSelectedModelId(list[0].id);
    setSelectedEffort(list[0].defaultEffort ?? list[0].supportedEfforts[0] ?? null);
  });

  const currentModel = createMemo<HarnessModel | undefined>(() =>
    models()?.find((m) => m.id === selectedModelId()),
  );

  const efforts = (): string[] => currentModel()?.supportedEfforts ?? [];
  /** Where the slider stands: the chosen effort, or the model's first. */
  const effortIndex = (): number => Math.max(0, efforts().indexOf(selectedEffort() ?? ""));
  const effortId = createUniqueId();

  // Keep the effort consistent with the selected model: when the user picks a
  // different model, snap to its `defaultEffort` (or first supported), so the
  // slider never advertises a level the model doesn't accept.
  const onChangeModel = (id: string): void => {
    setSelectedModelId(id);
    const m = models()?.find((x) => x.id === id);
    if (!m) return;
    setSelectedEffort(m.defaultEffort ?? m.supportedEfforts[0] ?? null);
  };

  const spawn = async (modelOverride?: { model: string; effort?: string }): Promise<void> => {
    if (busy()) return;
    setBusy(true);
    setError(null);
    const failure = await spawnReview(props.picker, { kind: reviewerKind(), modelOverride });
    setBusy(false);
    setError(failure);
  };

  const startReview = (): void => {
    const m = currentModel();
    if (!m) return;
    const effort = selectedEffort();
    void spawn({
      model: m.id,
      effort: effort && m.supportedEfforts.includes(effort) ? effort : undefined,
    });
  };

  // Spawn without an override — used by the "use default" recovery path when
  // discovery fails (e.g. opencode binary missing on PATH).
  const startWithoutOverride = (): void => {
    void spawn();
  };

  const cancel = (): void => {
    clearReviewPicker();
  };

  // Esc cancels, Enter confirms.
  const onKey = (ev: KeyboardEvent): void => {
    if (ev.key === "Escape") {
      ev.preventDefault();
      cancel();
    } else if (ev.key === "Enter") {
      ev.preventDefault();
      startReview();
    }
  };

  let card: HTMLDivElement | undefined = undefined;

  onMount(() => {
    window.addEventListener("keydown", onKey);
    onCleanup(() => window.removeEventListener("keydown", onKey));
    // Take keyboard focus: the picker usually opens from a header button, so
    // focus is still on the pane (with the native grid, on its terminal — the
    // grid hands the keyboard to the webview once the snapshot names no
    // focused pane, see `nativeGrid.ts`). The first control is the chosen
    // harness.
    const first =
      card?.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]') ??
      card?.querySelector<HTMLElement>("button");
    first?.focus({ preventScroll: true });
  });

  const kindLabel = (): string => KIND_LABELS[reviewerKind()] ?? reviewerKind();

  return (
    <div
      class="review-picker-overlay absolute inset-0 z-40 flex items-center justify-center"
      data-testid="review-picker-overlay"
      onClick={(ev) => {
        // Click on the backdrop (this element, not the inner card) cancels.
        if (ev.target === ev.currentTarget) cancel();
      }}
    >
      {/* The app's dialog sheet (`DialogContent`), sized to the pane. */}
      <div
        ref={(el) => (card = el)}
        class="review-picker-card floating-surface grid gap-4 overflow-y-auto rounded-xl border border-border-subtle bg-popover p-5 text-left text-popover-foreground [&>*]:min-w-0"
        role="dialog"
        aria-label="Review"
        onClick={(ev) => ev.stopPropagation()}
      >
        <div class="flex flex-col gap-1">
          <h2 class="text-xs font-medium">Review this session</h2>
          <p class="text-[11px] text-foreground-subtle">
            A second agent reads the changes and reports back.
          </p>
        </div>

        <div class="space-y-3">
          <div class="space-y-1">
            <span class="block text-xs text-muted-foreground">Harness</span>
            <div class={SEGMENTED} role="radiogroup" aria-label="Reviewer harness">
              <For each={kinds()}>
                {(kind) => {
                  const Icon = HARNESS_ICONS[kind as keyof typeof HARNESS_ICONS];
                  return (
                    <button
                      type="button"
                      role="radio"
                      aria-checked={reviewerKind() === kind}
                      class={SEGMENT}
                      onClick={() => setChosenKind(kind)}
                    >
                      <Show when={Icon}>
                        <Dynamic component={Icon} class="size-3.5 shrink-0" />
                      </Show>
                      <span class="truncate">{kindDisplayLabel(kind)}</span>
                    </button>
                  );
                }}
              </For>
            </div>
          </div>

          <Show
            when={models() !== undefined}
            fallback={
              <p class="flex h-[6.75rem] items-center justify-center text-xs text-muted-foreground">
                Loading models…
              </p>
            }
          >
            <Show
              when={(models()?.length ?? 0) > 0}
              fallback={
                <div class="flex flex-col items-center gap-2 py-2 text-center">
                  <p class="text-xs text-muted-foreground">No models found for {kindLabel()}.</p>
                  <Button
                    variant="outline"
                    size="sm"
                    type="button"
                    disabled={busy()}
                    onClick={startWithoutOverride}
                  >
                    Use default config
                  </Button>
                </div>
              }
            >
              <div class="space-y-1">
                <span class="block text-xs text-muted-foreground">Model</span>
                <div class="flex">
                  <DropdownMenu>
                    <DropdownMenuTrigger
                      as="button"
                      type="button"
                      class="flex h-8 min-w-0 flex-1 items-center justify-between gap-2 rounded-md border border-input bg-background px-2 text-left text-xs text-foreground transition-colors hover:bg-muted focus:border-ring focus:outline-none"
                      aria-label="Select model"
                    >
                      <span class="truncate">{currentModel()?.label ?? "Select a model…"}</span>
                      <ChevronDownIcon
                        class="size-3 shrink-0 text-muted-foreground"
                        aria-hidden="true"
                      />
                    </DropdownMenuTrigger>
                    <DropdownMenuPortal>
                      <DropdownMenuContent class="max-h-72 max-w-md min-w-[var(--kb-popper-anchor-width)] overflow-y-auto">
                        <For each={models() ?? []}>
                          {(m) => (
                            <DropdownMenuItem class="text-xs" onSelect={() => onChangeModel(m.id)}>
                              <CheckIcon
                                class={cx(
                                  "size-3.5 shrink-0",
                                  selectedModelId() === m.id ? "" : "invisible",
                                )}
                              />
                              <span class="truncate">{m.label}</span>
                            </DropdownMenuItem>
                          )}
                        </For>
                      </DropdownMenuContent>
                    </DropdownMenuPortal>
                  </DropdownMenu>
                </div>
              </div>

              <Show when={efforts().length > 0}>
                <div class="space-y-1">
                  <div class="flex items-baseline justify-between text-xs">
                    <label for={effortId} class="text-muted-foreground">
                      Effort
                    </label>
                    <span class="font-medium text-foreground">
                      {effortLabel(efforts()[effortIndex()])}
                    </span>
                  </div>
                  <Show
                    when={efforts().length > 1}
                    fallback={<p class="text-[11px] text-foreground-subtle">The only level.</p>}
                  >
                    {/* The range input takes pointer and keyboard; the track,
                        fill, step dots and thumb under it are drawn. */}
                    <div
                      class="raum-slider"
                      style={{ "--slider-at": String(effortIndex() / (efforts().length - 1)) }}
                    >
                      <input
                        id={effortId}
                        type="range"
                        min={0}
                        max={efforts().length - 1}
                        step={1}
                        value={effortIndex()}
                        aria-valuetext={effortLabel(efforts()[effortIndex()])}
                        onInput={(ev) =>
                          setSelectedEffort(efforts()[Number(ev.currentTarget.value)])
                        }
                      />
                      <div class="raum-slider-rail" />
                      <div class="raum-slider-fill" />
                      <For each={efforts()}>
                        {(_, i) => (
                          <span
                            class="raum-slider-dot"
                            classList={{ "is-passed": i() <= effortIndex() }}
                            style={{ "--slider-step": String(i() / (efforts().length - 1)) }}
                          />
                        )}
                      </For>
                      <div class="raum-slider-thumb" />
                    </div>
                  </Show>
                </div>
              </Show>
            </Show>
          </Show>
        </div>

        <Show when={error()}>
          {(message) => (
            <p
              class="text-[11px] leading-relaxed text-destructive [overflow-wrap:anywhere]"
              role="alert"
            >
              {message()}
            </p>
          )}
        </Show>

        <div class="flex justify-end gap-2">
          <Button variant="outline" size="sm" type="button" onClick={cancel}>
            Cancel
          </Button>
          <Button
            size="sm"
            type="button"
            onClick={startReview}
            disabled={busy() || currentModel() === undefined}
          >
            Start review
          </Button>
        </div>
      </div>
    </div>
  );
};
