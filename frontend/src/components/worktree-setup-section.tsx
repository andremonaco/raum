import {
  Match,
  Show,
  Switch,
  createEffect,
  createResource,
  createSignal,
  onCleanup,
} from "solid-js";
import type { Component } from "solid-js";

import {
  approveWorktreeSetup,
  discardWorktreeSetup,
  generateWorktreeSetup,
  onWorktreeSetupChanged,
  worktreeSetupStatus,
  type WorktreeSetupState,
} from "../lib/worktreeSetup";
import { StatusPill } from "./settings-modal/shared";
import { Button } from "./ui/button";

export interface WorktreeSetupSectionProps {
  slug: string;
  open: boolean;
  settingsChanged?: boolean;
  onActive?: (hook: string) => void;
  onApproved: (hook: string) => void;
}

const setupStates: Record<
  Exclude<WorktreeSetupState, "none">,
  { label: string; tone: "ok" | "warn" | "error" | "muted" }
> = {
  running: { label: "Writing", tone: "muted" },
  proposed: { label: "Needs review", tone: "warn" },
  active: { label: "Active", tone: "ok" },
  "not-needed": { label: "No script needed", tone: "ok" },
  failed: { label: "Failed", tone: "error" },
};

const ScriptPreview: Component<{ script: string | null }> = (props) => (
  <Show when={props.script}>
    <pre
      class="max-h-48 overflow-auto rounded-md border border-border-subtle bg-surface-sunken p-2.5 font-mono text-[11px] leading-relaxed text-foreground select-text"
      data-testid="worktree-setup-script"
    >
      {props.script}
    </pre>
  </Show>
);

export const WorktreeSetupSection: Component<WorktreeSetupSectionProps> = (props) => {
  const [status, { refetch }] = createResource(
    () => props.open && props.slug,
    async (slug) => {
      try {
        return await worktreeSetupStatus(slug);
      } catch {
        return null;
      }
    },
  );
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");

  createEffect(() => {
    if (!props.open) return;
    const slug = props.slug;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void onWorktreeSetupChanged(
      () => slug,
      () => void refetch(),
    )
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });
    onCleanup(() => {
      disposed = true;
      unlisten?.();
    });
  });

  // Use the last status while refetching so an open script preview stays open.
  const current = () => status.latest;
  const stateLabel = () => {
    const state = current()?.state;
    return state && state !== "none" ? setupStates[state] : undefined;
  };
  const failureDetails = () => current()?.message?.split(/\. Transcript: |\n/, 2) ?? [];
  createEffect(() => {
    const setup = current();
    if (setup?.state === "active") props.onActive?.(setup.scriptPath);
  });

  async function act(action: (slug: string) => Promise<unknown>) {
    if (busy()) return;
    setBusy(true);
    setError("");
    try {
      await action(props.slug);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      await refetch();
      setBusy(false);
    }
  }

  const generate = () => act(generateWorktreeSetup);
  const discard = () => act(discardWorktreeSetup);
  async function approveScript(slug: string) {
    props.onApproved(await approveWorktreeSetup(slug));
  }

  return (
    <section class="px-3.5 py-3" data-testid="worktree-setup" aria-label="Managed setup script">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <h4 class="settings-row-title font-semibold">Managed setup script</h4>
        <Show when={stateLabel()}>
          {(state) => <StatusPill tone={state().tone}>{state().label}</StatusPill>}
        </Show>
      </div>
      <Show
        when={current()}
        fallback={
          <div class="mt-1 flex flex-wrap items-center gap-2">
            <p class="settings-description" role="status">
              {status.loading ? "Checking setup…" : "Could not read the setup status."}
            </p>
            <Show when={!status.loading}>
              <Button type="button" size="sm" variant="outline" onClick={() => void refetch()}>
                Retry
              </Button>
            </Show>
          </div>
        }
      >
        {(setup) => (
          <div class="mt-1 flex flex-col gap-2">
            <Switch>
              <Match when={setup().state === "running"}>
                <p class="settings-description" role="status">
                  {setup().harness ?? "An agent"} is reading the project and writing the setup
                  script. raum will notify you when it finishes.
                </p>
              </Match>

              <Match when={setup().state === "proposed"}>
                <p class="settings-description">
                  An agent wrote a replacement for the current Post-create script. Review it before
                  putting it in use. Approval applies immediately.
                </p>
                <ScriptPreview script={setup().script} />
                <div class="flex flex-wrap gap-1.5">
                  <Button
                    type="button"
                    size="sm"
                    disabled={busy()}
                    onClick={() => void act(approveScript)}
                  >
                    Approve
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={busy()}
                    onClick={() => void discard()}
                  >
                    Discard
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    disabled={busy()}
                    onClick={() => void generate()}
                  >
                    Write again
                  </Button>
                </div>
              </Match>

              <Match when={setup().state === "active"}>
                <p class="settings-description">
                  Runs after each new worktree is created. raum can update the script as setup needs
                  change.
                </p>
                <details class="project-settings-disclosure">
                  <summary class="focus-ring w-fit items-center gap-2 rounded-sm pr-1 text-[11px] text-muted-foreground">
                    View script
                  </summary>
                  <div class="mt-2 flex flex-col gap-2">
                    <code class="settings-description select-text">{setup().scriptPath}</code>
                    <ScriptPreview script={setup().script} />
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      disabled={busy()}
                      class="self-start"
                      onClick={() => void generate()}
                    >
                      Have an agent rewrite it
                    </Button>
                  </div>
                </details>
              </Match>

              <Match when={setup().state === "failed"}>
                <p class="settings-description">
                  {failureDetails()[0] || "The agent did not produce a script."}
                </p>
                <Show when={failureDetails().length > 1 || setup().script}>
                  <details class="project-settings-disclosure">
                    <summary class="focus-ring w-fit items-center gap-2 rounded-sm pr-1 text-[11px] text-muted-foreground">
                      View details
                    </summary>
                    <div class="mt-2 flex flex-col gap-2">
                      <p class="settings-description whitespace-pre-wrap select-text">
                        {setup().message}
                      </p>
                      <ScriptPreview script={setup().script} />
                    </div>
                  </details>
                </Show>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={busy()}
                  class="self-start"
                  onClick={() => void generate()}
                >
                  Try again
                </Button>
              </Match>

              <Match when={setup().state === "not-needed"}>
                <p class="settings-description">
                  An agent checked this project and found no additional setup steps.
                </p>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  disabled={busy()}
                  class="-ml-2 self-start"
                  onClick={() => void generate()}
                >
                  Ask again
                </Button>
              </Match>

              <Match when={setup().state === "none"}>
                <p class="settings-description">
                  <Switch>
                    <Match when={setup().ownHook}>
                      Your custom Post-create hook runs after each new worktree is created. You can
                      ask an agent to propose a replacement.
                    </Match>
                    <Match when={setup().needsSetup.length > 0}>
                      New worktrees need to recreate <code>{setup().needsSetup.join(", ")}</code>.
                      raum can have an agent write the script automatically or you can request it
                      now.
                    </Match>
                    <Match when={true}>No additional setup detected for new worktrees.</Match>
                  </Switch>
                </p>
                <Button
                  type="button"
                  size="sm"
                  variant={setup().needsSetup.length > 0 && !setup().ownHook ? "outline" : "ghost"}
                  disabled={busy()}
                  class="self-start"
                  onClick={() => void generate()}
                >
                  {setup().ownHook
                    ? "Propose a replacement"
                    : setup().needsSetup.length > 0
                      ? "Have an agent write it"
                      : "Check for setup steps"}
                </Button>
              </Match>
            </Switch>
            <Show when={props.settingsChanged && setup().state !== "running"}>
              <p class="settings-description">Script actions use saved worktree settings.</p>
            </Show>
          </div>
        )}
      </Show>
      <Show when={error()}>
        <p class="mt-2 text-xs text-destructive [overflow-wrap:anywhere]" role="alert">
          {error()}
        </p>
      </Show>
    </section>
  );
};
