/**
 * §9 — main-worktree branch list + raum logo glyph.
 *
 * Unfolds in the tree beneath the main worktree's row when its branch name is
 * clicked: every local branch, the current one checked. Loads the list via
 * `worktree_branches`, refuses the switch on a dirty tree (surfaces the
 * backend error inline), and closes on success — the `.git/HEAD` watcher will
 * refresh the sidebar. Esc or a click elsewhere folds it again.
 *
 * `RaumLogo` is co-located here because the sidebar's only RaumLogo usages
 * are the `Open in raum` menu items next door.
 */

import { Component, For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import type { BranchListResult, MainBranchPickerProps } from "./types";

export const MainBranchPicker: Component<MainBranchPickerProps> = (props) => {
  const [data, setData] = createSignal<BranchListResult | null>(null);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [submitting, setSubmitting] = createSignal<string | null>(null);
  const [switchError, setSwitchError] = createSignal<string | null>(null);

  onMount(() => {
    void (async () => {
      try {
        const r = await invoke<BranchListResult>("worktree_branches", {
          projectSlug: props.projectSlug,
        });
        setData(r);
      } catch (e) {
        setLoadError(String(e));
      }
    })();
  });

  const switchTo = async (branch: string) => {
    setSubmitting(branch);
    setSwitchError(null);
    try {
      await invoke<void>("git_checkout_branch", {
        projectSlug: props.projectSlug,
        branch,
      });
      props.onClose();
    } catch (e) {
      setSwitchError(String(e));
    } finally {
      setSubmitting(null);
    }
  };

  // Fold on outside click / Esc. The row's branch name carries the same
  // attribute, so clicking it again toggles instead of fold-then-reopen.
  onMount(() => {
    const onDoc = (ev: MouseEvent) => {
      const t = ev.target as Element | null;
      if (t && !t.closest("[data-branch-picker]")) props.onClose();
    };
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") props.onClose();
    };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    onCleanup(() => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    });
  });

  return (
    <div
      data-branch-picker
      class="mt-[3px] pl-3.5 text-[11px]"
      role="menu"
      aria-label="Switch branch"
    >
      <Show when={loadError()}>
        <p class="px-2 py-1 text-destructive">{loadError()}</p>
      </Show>
      <Show when={!loadError() && !data()}>
        <p class="px-2 py-1 text-foreground-dim">Loading branches…</p>
      </Show>
      <Show when={data()}>
        {(d) => (
          <>
            <div class="flex max-h-64 flex-col gap-px overflow-auto">
              <For each={d().branches}>
                {(b) => {
                  const isCurrent = () => b === d().current;
                  const isBusy = () => submitting() === b;
                  return (
                    <button
                      type="button"
                      role="menuitemradio"
                      aria-checked={isCurrent()}
                      class="focus-ring flex h-[26px] w-full shrink-0 items-center gap-2 rounded-lg px-2 text-left text-foreground-dim hover:bg-hover hover:text-foreground disabled:cursor-default disabled:hover:bg-transparent"
                      classList={{ "text-foreground disabled:hover:text-foreground": isCurrent() }}
                      disabled={isCurrent() || submitting() !== null}
                      onClick={() => void switchTo(b)}
                    >
                      <span class="w-3.5 shrink-0 text-center" aria-hidden="true">
                        {isCurrent() ? "✓" : isBusy() ? "…" : ""}
                      </span>
                      <span class="truncate font-mono">{b}</span>
                    </button>
                  );
                }}
              </For>
            </div>
            <Show when={switchError()}>
              <p class="px-2 py-1 text-destructive">{switchError()}</p>
            </Show>
          </>
        )}
      </Show>
    </div>
  );
};

export function RaumLogo(props: { class?: string }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 100 100"
      fill="none"
      stroke="currentColor"
      stroke-width="8"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={props.class}
      aria-hidden="true"
    >
      <rect x="4" y="4" width="92" height="92" />
      <line x1="96" y1="4" x2="4" y2="50" />
      <line x1="96" y1="4" x2="4" y2="96" />
      <line x1="96" y1="4" x2="50" y2="96" />
    </svg>
  );
}
