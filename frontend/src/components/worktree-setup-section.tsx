/**
 * "Setup script" block of the project settings dialog.
 *
 * Hydration makes most worktrees ready to run by itself. Where it cannot (it
 * leaves Python virtual environments out, for instance), an agent reads the
 * project and writes a script, which raum puts in use and keeps up to date.
 * This block shows the script and where a run stands, and is where the user
 * approves a script that would replace one of their own.
 */

import { Component, Match, Show, Switch, createResource, onCleanup } from "solid-js";

import {
  approveWorktreeSetup,
  discardWorktreeSetup,
  generateWorktreeSetup,
  onWorktreeSetupChanged,
  worktreeSetupStatus,
} from "../lib/worktreeSetup";
import { Button } from "./ui/button";

export interface WorktreeSetupSectionProps {
  slug: string;
  /** The dialog is open — the status is only fetched (it runs git) while it is. */
  open: boolean;
  /** The script was approved; `hook` is the `postCreate` value now set. */
  onApproved: (hook: string) => void;
  onError: (message: string) => void;
}

const ScriptPreview: Component<{ script: string | null }> = (props) => (
  <Show when={props.script}>
    <pre
      class="max-h-48 overflow-auto rounded-md bg-background p-2 font-mono text-[10px] leading-relaxed text-foreground ring-1 ring-white/5"
      data-testid="worktree-setup-script"
    >
      {props.script}
    </pre>
  </Show>
);

export const WorktreeSetupSection: Component<WorktreeSetupSectionProps> = (props) => {
  const [status, { refetch }] = createResource(
    () => (props.open ? props.slug : null),
    async (slug) => {
      if (!slug) return null;
      try {
        return await worktreeSetupStatus(slug);
      } catch {
        return null;
      }
    },
  );

  let disposed = false;
  let unlisten: (() => void) | undefined;
  void onWorktreeSetupChanged(
    () => props.slug,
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

  async function act(action: () => Promise<unknown>) {
    try {
      await action();
    } catch (e) {
      props.onError(e instanceof Error ? e.message : String(e));
    }
    void refetch();
  }

  const generate = () => act(() => generateWorktreeSetup(props.slug));
  const approve = () =>
    act(async () => {
      props.onApproved(await approveWorktreeSetup(props.slug));
    });
  const discard = () => act(() => discardWorktreeSetup(props.slug));

  const leftOut = () => (status()?.needsSetup ?? []).join(", ");

  return (
    <section class="flex flex-col gap-2.5" data-testid="worktree-setup">
      <h4 class="text-xs font-medium text-muted-foreground">Setup script</h4>
      <Show when={status()} fallback={<p class="text-[11px] text-muted-foreground">Loading…</p>}>
        {(current) => (
          <Switch>
            <Match when={current().state === "running"}>
              <p class="text-[11px] leading-relaxed text-muted-foreground">
                <span class="animate-pulse">●</span> {current().harness ?? "An agent"} is reading
                the project and writing the script. You can close this dialog; raum tells you when
                it is done.
              </p>
            </Match>

            <Match when={current().state === "proposed"}>
              <p class="text-[11px] leading-relaxed text-muted-foreground">
                An agent wrote this script. You have your own Post-create script, or changed the one
                in use, so it does not replace that until you approve it.
              </p>
              <ScriptPreview script={current().script} />
              <div class="flex items-center gap-1.5">
                <Button type="button" size="sm" onClick={() => void approve()}>
                  Approve
                </Button>
                <Button type="button" size="sm" variant="ghost" onClick={() => void discard()}>
                  Discard
                </Button>
                <Button type="button" size="sm" variant="ghost" onClick={() => void generate()}>
                  Write again
                </Button>
              </div>
            </Match>

            <Match when={current().state === "active"}>
              <p class="text-[11px] leading-relaxed text-muted-foreground">
                Written by an agent. Runs after every new worktree is created, with your user's
                permissions, and is rewritten when the project needs more. To stop using it, clear
                Post-create below.
              </p>
              <ScriptPreview script={current().script} />
              <Button
                type="button"
                size="sm"
                variant="ghost"
                class="self-start"
                onClick={() => void generate()}
              >
                Have an agent rewrite it
              </Button>
            </Match>

            <Match when={current().state === "failed"}>
              <p class="text-[11px] leading-relaxed text-destructive/85 [word-break:break-word]">
                {current().message ?? "The agent did not produce a script."}
              </p>
              <ScriptPreview script={current().script} />
              <Button
                type="button"
                size="sm"
                variant="outline"
                class="self-start"
                onClick={() => void generate()}
              >
                Try again
              </Button>
            </Match>

            <Match when={current().state === "not-needed"}>
              <p class="text-[11px] leading-relaxed text-muted-foreground">
                An agent looked at the project and found nothing to set up beyond hydration.
              </p>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                class="self-start"
                onClick={() => void generate()}
              >
                Ask again
              </Button>
            </Match>

            <Match when={current().state === "none"}>
              <p class="text-[11px] leading-relaxed text-muted-foreground">
                <Show
                  when={current().needsSetup.length > 0}
                  fallback={
                    <>
                      Hydration carries over everything this project's worktrees need. If they need
                      more, an agent can read the project and write the script.
                    </>
                  }
                >
                  Hydration cannot carry over <code class="font-mono text-[10px]">{leftOut()}</code>
                  : it has to be recreated in each worktree. raum has an agent write the script that
                  does it when the next worktree is created, or now.
                </Show>
                <Show when={current().ownHook}>
                  {" "}
                  You have your own Post-create script, so raum does not start an agent by itself.
                </Show>
              </p>
              <Button
                type="button"
                size="sm"
                variant="outline"
                class="self-start"
                onClick={() => void generate()}
              >
                Have an agent write it
              </Button>
            </Match>
          </Switch>
        )}
      </Show>
    </section>
  );
};
