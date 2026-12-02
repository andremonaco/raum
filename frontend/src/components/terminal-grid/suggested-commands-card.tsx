/**
 * The card over an agent's pane listing the commands its last reply asked the
 * user to run (`lib/suggestedCommands.ts`), with the two ways to run them:
 * in the agent's own shell escape (`!`), or in a shell pane — and from there,
 * the shell's output back to the agent.
 *
 * Non-modal on purpose: no dialog role and no autofocus, so the keyboard stays
 * with the agent's terminal (`lib/keyboardHandoff.ts`); every action hands it
 * back (`onKeyboardBack`). Opaque and at least 40 px in both directions, so
 * the native grid's overlay scan cuts it out of the terminal it sits on
 * (`findGridOverlays` in `lib/nativeGrid.ts`).
 */

import { Component, For, Show, createEffect, createSignal, on, onCleanup } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import { type AgentKind, kindDisplayLabel } from "../../lib/agentKind";
import { cx } from "../../lib/cva";
import {
  type SuggestedCommand,
  agentRouteBlocker,
  clearSuggestion,
  defaultRoute,
  runInAgent,
  runInShell,
  selectedCommands,
  sendShellOutput,
  setShellDone,
  setShellFailure,
  suggestionCard,
  toggleSelected,
} from "../../lib/suggestedCommands";
import { agentStore } from "../../stores/agentStore";
import { CheckIcon, CopyIcon } from "../icons";

export interface SuggestedCommandsCardProps {
  sessionId: string;
  kind: AgentKind;
  cellId?: string;
  projectSlug?: string;
  worktreeId?: string;
  /** The find box is open in the same corner: sit below it. */
  belowFind?: boolean;
  /** Give the keyboard back to the pane's terminal. */
  onKeyboardBack: () => void;
}

/** How often a running shell is asked whether it is done. */
const SHELL_POLL_MS = 800;

const buttonBase =
  "focus-ring inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-[11px] font-medium transition-colors disabled:cursor-default disabled:opacity-50";
const primaryButton = `${buttonBase} bg-foreground text-background hover:bg-foreground/90`;
const secondaryButton = `${buttonBase} border border-border bg-surface-2 text-foreground hover:bg-surface-3`;
const iconButton =
  "focus-ring flex h-6 w-6 shrink-0 items-center justify-center rounded-sm text-foreground-subtle transition-colors hover:bg-hover hover:text-foreground";

const CommandRow: Component<{
  command: SuggestedCommand;
  selected: boolean;
  selectable: boolean;
  onToggle: () => void;
  /** After a copy: hand the keyboard back to the terminal. */
  onCopied: () => void;
}> = (props) => {
  const [copied, setCopied] = createSignal(false);
  let timer: ReturnType<typeof setTimeout> | null = null;
  onCleanup(() => {
    if (timer !== null) clearTimeout(timer);
  });
  const copy = (): void => {
    props.onCopied();
    void navigator.clipboard
      .writeText(props.command.text)
      .then(() => {
        setCopied(true);
        if (timer !== null) clearTimeout(timer);
        timer = setTimeout(() => setCopied(false), 1200);
      })
      .catch((e) => console.warn("[suggestedCommands] copy failed", e));
  };
  return (
    <li class="flex items-start gap-1.5 py-0.5">
      <Show when={props.selectable}>
        <input
          type="checkbox"
          class="mt-[3px] h-3.5 w-3.5 shrink-0 accent-[var(--foreground)]"
          checked={props.selected}
          onChange={() => props.onToggle()}
          aria-label={`Run ${props.command.text}`}
        />
      </Show>
      <code
        class={cx(
          "min-w-0 flex-1 whitespace-pre-wrap break-all font-mono text-[12px] leading-[1.45] text-foreground",
          props.selectable && !props.selected && "text-foreground-subtle",
        )}
      >
        {props.command.text}
      </code>
      <Show when={props.command.needs_tty}>
        <span
          class="mt-px shrink-0 rounded-sm border border-border-subtle px-1 font-mono text-[10px] leading-4 text-muted-foreground"
          title="Asks for input on a terminal, so it runs in a shell"
        >
          tty
        </span>
      </Show>
      <Show when={props.command.risky}>
        <span
          class="mt-px shrink-0 rounded-sm border border-destructive/40 px-1 font-mono text-[10px] leading-4 text-destructive"
          title="Destructive or hard to undo: read it before running"
        >
          risky
        </span>
      </Show>
      <button
        type="button"
        class={iconButton}
        title="Copy"
        aria-label={`Copy ${props.command.text}`}
        onClick={copy}
      >
        <Show when={copied()} fallback={<CopyIcon class="h-3.5 w-3.5" />}>
          <CheckIcon class="h-3.5 w-3.5" />
        </Show>
      </button>
    </li>
  );
};

export const SuggestedCommandsCard: Component<SuggestedCommandsCardProps> = (props) => {
  const card = () => suggestionCard(props.sessionId);
  const agentState = () => agentStore.sessions[props.sessionId]?.state;
  const canSend = () => agentState() !== "working" && agentState() !== "waiting";
  const agentName = () => kindDisplayLabel(props.kind);
  const target = () => ({
    sessionId: props.sessionId,
    cellId: props.cellId,
    projectSlug: props.projectSlug,
    worktreeId: props.worktreeId,
  });

  // While the commands run in a shell, ask it now and then whether it is done:
  // "Send output" waits for that.
  createEffect(
    on(
      () => {
        const c = card();
        return c?.phase === "running-shell" && !c.shellDone && c.shellSessionId && c.shellRunId
          ? { shell: c.shellSessionId, runId: c.shellRunId }
          : null;
      },
      (running) => {
        if (!running) return;
        let stopped = false;
        const tick = async (): Promise<void> => {
          try {
            const done = await invoke<boolean>("terminal_commands_finished", {
              sessionId: running.shell,
              runId: running.runId,
            });
            if (!stopped && done) setShellDone(props.sessionId, running.runId);
          } catch (e) {
            if (!stopped) setShellFailure(props.sessionId, running.runId, e);
          }
        };
        const interval = setInterval(() => void tick(), SHELL_POLL_MS);
        onCleanup(() => {
          stopped = true;
          clearInterval(interval);
        });
      },
    ),
  );

  // Every action hands the keyboard back to the terminal: the click that
  // triggered it took it.
  const dismiss = (): void => {
    clearSuggestion(props.sessionId);
    props.onKeyboardBack();
  };
  const toggle = (index: number): void => {
    toggleSelected(props.sessionId, index);
    props.onKeyboardBack();
  };
  const runAgent = (): void => {
    void runInAgent(props.sessionId);
    props.onKeyboardBack();
  };
  const runShell = (): void => {
    void runInShell(target());
    props.onKeyboardBack();
  };
  const sendOutput = (): void => {
    void sendShellOutput(props.sessionId);
    props.onKeyboardBack();
  };

  return (
    <Show when={card()}>
      {(c) => {
        const blocker = () => agentRouteBlocker(selectedCommands(c()), agentState());
        const route = () => defaultRoute(c(), agentState());
        const commands = () => c().suggestion.commands;
        return (
          <div
            role="group"
            aria-label="Suggested commands"
            data-testid="suggested-commands-card"
            class={cx(
              "floating-surface absolute right-3 z-30 flex w-[min(26rem,calc(100%-1.5rem))] min-w-[14rem] flex-col gap-1.5 rounded-lg border border-border-subtle bg-popover px-2.5 py-2 text-popover-foreground shadow-[var(--shadow-md)]",
              props.belowFind ? "top-14" : "top-3",
            )}
            // Clicks inside the card must not reach the pane underneath.
            onMouseDown={(e) => e.stopPropagation()}
          >
            <div class="flex items-center justify-between gap-2">
              <span class="select-none text-[11px] text-muted-foreground">
                {commands().length === 1 ? "Suggested command" : "Suggested commands"}
              </span>
              <button
                type="button"
                class={iconButton}
                title="Dismiss"
                aria-label="Dismiss suggested commands"
                onClick={dismiss}
              >
                <span aria-hidden="true" class="text-[13px] leading-none">
                  &times;
                </span>
              </button>
            </div>

            <ul class="max-h-48 overflow-y-auto">
              <For each={commands()}>
                {(command, i) => (
                  <CommandRow
                    command={command}
                    selected={c().selected[i()] ?? false}
                    selectable={commands().length > 1 && c().phase === "ready"}
                    onToggle={() => toggle(i())}
                    onCopied={props.onKeyboardBack}
                  />
                )}
              </For>
            </ul>

            <Show when={c().error}>
              <p class="text-[11px] leading-snug text-destructive" role="alert">
                {c().error}
              </p>
            </Show>

            <div class="flex flex-wrap items-center gap-1.5 pt-0.5">
              <Show
                when={
                  c().phase === "starting-shell" ||
                  c().phase === "running-shell" ||
                  c().phase === "sending"
                }
                fallback={
                  <>
                    <button
                      type="button"
                      class={route() === "agent" ? primaryButton : secondaryButton}
                      disabled={blocker() !== null || c().phase !== "ready"}
                      title={blocker() ?? `Run with ! in ${agentName()}; the output goes to it`}
                      onClick={runAgent}
                    >
                      <span aria-hidden="true" class="font-mono">
                        !
                      </span>
                      {c().phase === "running-agent" ? "Running…" : `Run in ${agentName()}`}
                    </button>
                    <button
                      type="button"
                      class={route() === "shell" ? primaryButton : secondaryButton}
                      disabled={c().phase !== "ready" || selectedCommands(c()).length === 0}
                      title="Run in a shell pane below, in this worktree"
                      onClick={runShell}
                    >
                      Run in shell
                    </button>
                  </>
                }
              >
                <button
                  type="button"
                  class={primaryButton}
                  disabled={!c().shellDone || c().phase === "sending" || !canSend()}
                  title={
                    !canSend()
                      ? "Wait for the agent to be ready"
                      : c().shellDone
                        ? `Paste what the shell printed into ${agentName()}'s prompt`
                        : "Waiting for the commands to finish in the shell"
                  }
                  onClick={sendOutput}
                >
                  {c().phase === "sending"
                    ? "Sending…"
                    : c().shellDone
                      ? `Send output to ${agentName()}`
                      : "Running in shell…"}
                </button>
              </Show>
            </div>
          </div>
        );
      }}
    </Show>
  );
};
