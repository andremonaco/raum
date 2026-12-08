import { Show, type Component } from "solid-js";

import type { NativeLibraryStatus } from "../lib/nativeGrid";

/**
 * The whole window when raum cannot draw terminals (`native_grid_status`,
 * `native/PLAN.md` contract 9). raum has no other way to draw them, so it
 * shows this instead of the app: what is wrong, why (`reason`), and what to
 * do. Two cases:
 *
 *   - `missing`: the native terminal library did not load. The installation
 *     is damaged; reinstalling repairs it.
 *   - `unchecked`: the window could not ask its backend. That is no verdict
 *     on the installation; reloading the window asks again.
 *
 * The tmux sessions are untouched; the backend refuses to spawn or attach
 * while the library is missing, and nothing behind this screen mounts a pane.
 */
export const NativeLibraryError: Component<{
  status: Exclude<NativeLibraryStatus, { state: "loaded" }>;
}> = (props) => {
  const missing = (): boolean => props.status.state === "missing";
  return (
    <div class="flex h-full w-full flex-col bg-canvas font-mono text-foreground">
      {/* The window has no title bar of its own (the traffic lights float
          over the content): this strip keeps it movable. */}
      <div data-tauri-drag-region class="h-10 shrink-0" />
      <div class="flex min-h-0 flex-1 items-center justify-center px-6 pb-10">
        <div role="alert" class="flex w-full max-w-lg flex-col gap-4">
          <h1 class="text-sm font-medium">
            {missing() ? "raum can't show its terminals" : "raum couldn't check its terminals"}
          </h1>
          <p class="text-xs leading-relaxed text-muted-foreground">
            {missing()
              ? "Its installation is damaged: the native terminal library didn't load. Reinstall raum to repair it."
              : "The window couldn't ask raum's backend whether its native terminal library loaded. Reloading the window asks again."}
          </p>
          <p
            class="select-text rounded-md border border-border-subtle bg-surface-2 px-3 py-2 text-[11px] leading-relaxed break-words whitespace-pre-wrap text-foreground-subtle"
            data-testid="native-library-error-reason"
          >
            {props.status.reason}
          </p>
          <Show when={!missing()}>
            <button
              type="button"
              class="focus-ring self-start rounded-md border border-border px-3 py-1 text-xs text-foreground hover:bg-hover"
              onClick={() => window.location.reload()}
            >
              Reload
            </button>
          </Show>
          <p class="text-xs leading-relaxed text-muted-foreground">
            {missing()
              ? "Your sessions are safe. They keep running in tmux, and raum picks them up again once it is reinstalled."
              : "Your sessions are safe. They keep running in tmux."}
          </p>
        </div>
      </div>
    </div>
  );
};
