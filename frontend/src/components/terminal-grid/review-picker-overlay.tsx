import {
  Component,
  For,
  Show,
  createEffect,
  createMemo,
  createResource,
  createSignal,
  onCleanup,
  onMount,
  untrack,
} from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import { kindDisplayLabel, type AgentKind } from "../../lib/agentKind";
import { forceMaximizedPane, maximizedPaneId } from "../../stores/runtimeLayoutStore";
import { CheckIcon, ChevronDownIcon, HARNESS_ICONS } from "../icons";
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

  const [models, { mutate: setModels }] = createResource(reviewerKind, async (kind) => {
    try {
      const out = await invoke<HarnessModel[]>("list_harness_models", { kind });
      return Array.isArray(out) ? out : [];
    } catch (e) {
      console.warn("[review-picker] list_harness_models failed", e);
      return [] as HarnessModel[];
    }
  });

  const [selectedModelId, setSelectedModelId] = createSignal<string | null>(null);
  const [selectedEffort, setSelectedEffort] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  // Whenever a model list lands (first load, another harness, a refresh),
  // select its first model unless the current choice is in it.
  createEffect(() => {
    const list = models();
    if (models.loading || !list || list.length === 0) return;
    const current = untrack(selectedModelId);
    if (current !== null && list.some((m) => m.id === current)) return;
    setSelectedModelId(list[0].id);
    setSelectedEffort(list[0].defaultEffort ?? list[0].supportedEfforts[0] ?? null);
  });

  const currentModel = createMemo<HarnessModel | undefined>(() =>
    models()?.find((m) => m.id === selectedModelId()),
  );

  // Keep the effort consistent with the selected model: when the user picks a
  // different model, snap to its `defaultEffort` (or first supported), so the
  // segmented control never advertises a level the model doesn't accept.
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

  const Icon = createMemo(() => HARNESS_ICONS[reviewerKind() as keyof typeof HARNESS_ICONS]);

  const refresh = async (): Promise<void> => {
    const kind = reviewerKind();
    try {
      const out = await invoke<HarnessModel[]>("list_harness_models_refresh", { kind });
      if (reviewerKind() === kind) setModels(Array.isArray(out) ? out : []);
    } catch (e) {
      console.warn("[review-picker] refresh failed", e);
    }
  };

  return (
    <div
      class="review-picker-overlay absolute inset-0 z-40 flex flex-col items-center justify-center text-center"
      data-testid="review-picker-overlay"
      onClick={(ev) => {
        // Click on the backdrop (this element, not the inner card) cancels.
        if (ev.target === ev.currentTarget) cancel();
      }}
    >
      <div
        ref={(el) => (card = el)}
        class="review-picker-card"
        role="dialog"
        aria-label="Review"
        onClick={(ev) => ev.stopPropagation()}
      >
        <div class="review-picker-header">
          <div class="review-picker-icon">
            {(() => {
              const I = Icon();
              return I ? <I class="review-picker-harness-icon" /> : null;
            })()}
          </div>
          <div class="review-picker-title">
            <div class="review-picker-eyebrow">Review with</div>
            <div class="review-picker-kind">{KIND_LABELS[reviewerKind()] ?? reviewerKind()}</div>
          </div>
        </div>

        <div class="review-picker-row">
          <span class="review-picker-label">Harness</span>
          <div class="review-picker-segmented" role="radiogroup" aria-label="Reviewer harness">
            <For each={kinds()}>
              {(kind) => (
                <button
                  type="button"
                  role="radio"
                  aria-checked={reviewerKind() === kind}
                  class="review-picker-segment"
                  classList={{ "is-selected": reviewerKind() === kind }}
                  onClick={() => setChosenKind(kind)}
                >
                  {kindDisplayLabel(kind)}
                </button>
              )}
            </For>
          </div>
        </div>

        <Show
          when={!models.loading}
          fallback={<div class="review-picker-skeleton">Loading models…</div>}
        >
          <Show
            when={(models()?.length ?? 0) > 0}
            fallback={
              <div class="review-picker-empty">
                <p>No models discovered for {KIND_LABELS[reviewerKind()] ?? reviewerKind()}.</p>
                <button
                  class="review-picker-button"
                  type="button"
                  disabled={busy()}
                  onClick={startWithoutOverride}
                >
                  Use default config
                </button>
              </div>
            }
          >
            <div class="review-picker-row">
              <span class="review-picker-label">Model</span>
              <DropdownMenu>
                <DropdownMenuTrigger
                  as="button"
                  type="button"
                  class="review-picker-select"
                  aria-label="Select model"
                >
                  <span class="review-picker-select-label">
                    {currentModel()?.label ?? "Select a model…"}
                  </span>
                  <ChevronDownIcon class="review-picker-select-chevron" />
                </DropdownMenuTrigger>
                <DropdownMenuPortal>
                  <DropdownMenuContent class="review-picker-menu">
                    <For each={models() ?? []}>
                      {(m) => (
                        <DropdownMenuItem
                          class="review-picker-menu-item"
                          onSelect={() => onChangeModel(m.id)}
                        >
                          <CheckIcon
                            class="review-picker-menu-check"
                            classList={{ "is-current": selectedModelId() === m.id }}
                          />
                          <span>{m.label}</span>
                        </DropdownMenuItem>
                      )}
                    </For>
                  </DropdownMenuContent>
                </DropdownMenuPortal>
              </DropdownMenu>
              <button
                class="review-picker-icon-button"
                type="button"
                aria-label="Refresh models"
                title="Refresh models"
                onClick={() => void refresh()}
              >
                ↻
              </button>
            </div>

            <Show when={(currentModel()?.supportedEfforts.length ?? 0) > 0}>
              <div class="review-picker-row">
                <label class="review-picker-label">Effort</label>
                <div class="review-picker-segmented" role="radiogroup">
                  <For each={currentModel()?.supportedEfforts ?? []}>
                    {(effort) => (
                      <button
                        type="button"
                        role="radio"
                        aria-checked={selectedEffort() === effort}
                        class="review-picker-segment"
                        classList={{ "is-selected": selectedEffort() === effort }}
                        onClick={() => setSelectedEffort(effort)}
                      >
                        {effort}
                      </button>
                    )}
                  </For>
                </div>
              </div>
            </Show>
          </Show>
        </Show>

        <Show when={error()}>
          {(message) => (
            <div class="review-picker-error" role="alert">
              {message()}
            </div>
          )}
        </Show>

        <div class="review-picker-actions">
          <button class="review-picker-button is-ghost" type="button" onClick={cancel}>
            Cancel
          </button>
          <button
            class="review-picker-button is-primary"
            type="button"
            onClick={startReview}
            disabled={busy() || currentModel() === undefined}
          >
            Start review
          </button>
        </div>
      </div>
    </div>
  );
};
