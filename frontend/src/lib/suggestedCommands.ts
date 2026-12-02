/**
 * Run suggested commands: the commands an agent's final reply asks its user to
 * run, and the two ways to run them from the agent's pane.
 *
 * The backend reads each turn's final reply, parses it
 * (`raum_core::suggested_commands`) and emits `agent:commands-suggested`
 * (`src-tauri/src/commands/agent/suggest.rs`). This store keeps one card per
 * agent session; `<SuggestedCommandsCard>` draws it over the pane.
 *
 * - **Run in agent**: `agent_run_suggested` starts a script through the
 *   harness's own shell escape, so the output lands in the agent's context.
 *   Commands that need a terminal go to the shell pane.
 * - **Run in shell**: the agent's runner shell (a shell pane below it, in its
 *   worktree) runs them; a new one is split in when there is none or it is
 *   busy. Once it is back at its prompt, **Send output to agent** pastes what
 *   it printed into the agent's prompt (`agent_send_shell_output`).
 *
 * A card goes away when the agent starts working again (unless its commands
 * are still running in a shell), when a new reply suggests nothing, when it is
 * dismissed, and when its session is removed.
 */

import { invoke } from "@tauri-apps/api/core";
import { type Event, listen } from "@tauri-apps/api/event";
import { createStore, produce } from "solid-js/store";

import type { AgentKind } from "./agentKind";
import { type AgentState, agentStore } from "../stores/agentStore";
import { spawnCommandRunnerPane, takeTabPendingRun } from "../stores/runtimeLayoutStore";
import { terminalStore } from "../stores/terminalStore";

export type ShellDialect = "default" | "bash" | "sh" | "zsh" | "fish" | "ksh";

export interface CommandSpec {
  text: string;
  shell?: ShellDialect;
}

export interface ShellRunRequest {
  runId: string;
  agentSessionId: string;
  commands: CommandSpec[];
}

export interface SuggestedCommand extends CommandSpec {
  origin: "bang" | "block";
  /** Wants a terminal (`sudo`, a login): only a shell can run it. */
  needs_tty: boolean;
  /** Spans lines (a heredoc, a loop). */
  multiline: boolean;
  /** Destructive or hard to undo. */
  risky: boolean;
}

export interface Suggestion {
  session_id: string;
  harness: AgentKind;
  commands: SuggestedCommand[];
  at_ms: number;
}

export type CardPhase = "ready" | "running-agent" | "starting-shell" | "running-shell" | "sending";

export interface SuggestionCard {
  suggestion: Suggestion;
  /** Per command (same order): whether it is selected to run. */
  selected: boolean[];
  phase: CardPhase;
  /** Shell route: the runner the commands went to, once it exists. */
  shellSessionId?: string;
  shellRunId?: string;
  /** Shell route: the runner is back at its prompt. */
  shellDone?: boolean;
  /** The last action's failure, shown on the card. */
  error?: string;
}

const RUNNER_BUSY = "the shell pane is busy with another run";
const RUNNER_UNAVAILABLE = "the shell pane is no longer a managed command runner";
let nextRun = 0;

const [cards, setCards] = createStore<Record<string, SuggestionCard | undefined>>({});

/** Agent session → its runner shell's session. */
const runnerShells = new Map<string, string>();
const deferredSuggestions = new Map<string, Suggestion>();

export function suggestionCard(sessionId: string | undefined): SuggestionCard | undefined {
  return sessionId ? cards[sessionId] : undefined;
}

/** Show `suggestion` as its session's card, or drop the card when it has no
 *  commands. A repeat of the card already shown keeps its selection. */
export function setSuggestion(suggestion: Suggestion): void {
  const id = suggestion.session_id;
  if (!id) return;
  const current = cards[id];
  if (current?.suggestion.at_ms === suggestion.at_ms) return;
  if (current && current.phase !== "ready") {
    deferredSuggestions.set(id, suggestion);
    return;
  }
  if (suggestion.commands.length === 0) {
    clearSuggestion(id);
    return;
  }
  setCards(id, {
    suggestion,
    selected: suggestion.commands.map(() => true),
    phase: "ready",
  });
}

export function clearSuggestion(sessionId: string): void {
  if (cards[sessionId]) setCards(sessionId, undefined);
  const deferred = deferredSuggestions.get(sessionId);
  deferredSuggestions.delete(sessionId);
  if (deferred) setSuggestion(deferred);
}

export function toggleSelected(sessionId: string, index: number): void {
  const card = cards[sessionId];
  if (!card || index < 0 || index >= card.selected.length) return;
  setCards(sessionId, "selected", index, !card.selected[index]);
}

/** The commands of `card` that are selected. */
export function selectedCommands(card: SuggestionCard): SuggestedCommand[] {
  return card.suggestion.commands.filter((_, i) => card.selected[i]);
}

/** Why "Run in agent" cannot take `commands` right now, or null when it can. */
export function agentRouteBlocker(
  commands: readonly SuggestedCommand[],
  agentState: AgentState | undefined,
): string | null {
  if (commands.length === 0) return "Select a command to run";
  const tty = commands.find((c) => c.needs_tty);
  if (tty) return `${tty.text} asks for input on a terminal, so it runs in a shell`;
  if (agentState === "working") return "The agent is still working";
  if (agentState === "waiting") return "The agent is waiting for an answer";
  return null;
}

/** The action the card's highlighted button and ⌘⇧↵ run. */
export function defaultRoute(card: SuggestionCard, agentState: AgentState | undefined) {
  return agentRouteBlocker(selectedCommands(card), agentState) === null ? "agent" : "shell";
}

function errorText(e: unknown): string {
  if (typeof e === "string" && e !== "") return e;
  if (e instanceof Error && e.message) return e.message;
  return "Something went wrong.";
}

function patch(sessionId: string, fields: Partial<SuggestionCard>): void {
  if (!cards[sessionId]) return;
  setCards(
    sessionId,
    produce((card) => {
      if (card) Object.assign(card, fields);
    }),
  );
}

/** Run the selected commands in the agent's own shell escape (`!`). */
export async function runInAgent(sessionId: string): Promise<void> {
  const card = cards[sessionId];
  if (!card || card.phase !== "ready") return;
  const commands = selectedCommands(card).map(({ text, shell }) => ({ text, shell }));
  patch(sessionId, { phase: "running-agent", error: undefined });
  try {
    await invoke("agent_run_suggested", { sessionId, commands });
    // The agent runs it and answers; its next reply brings the next card.
    if (cards[sessionId]?.suggestion.at_ms === card.suggestion.at_ms) clearSuggestion(sessionId);
  } catch (e) {
    if (cards[sessionId]?.suggestion.at_ms === card.suggestion.at_ms) {
      patch(sessionId, { phase: "ready", error: errorText(e) });
    }
  }
}

/** Where the agent's pane sits, so a runner shell can open next to it. */
export interface RunnerTarget {
  sessionId: string;
  cellId?: string;
  projectSlug?: string;
  worktreeId?: string;
}

function focusSession(sessionId: string): void {
  window.dispatchEvent(new CustomEvent("terminal-focus-requested", { detail: { sessionId } }));
}

/** Run the selected commands in the agent's runner shell, splitting a new
 *  one in below the agent's pane when it has none or it is busy. */
export async function runInShell(target: RunnerTarget): Promise<void> {
  const id = target.sessionId;
  const card = cards[id];
  if (!card || card.phase !== "ready") return;
  const commands = selectedCommands(card).map(({ text, shell }) => ({ text, shell }));
  if (commands.length === 0) {
    patch(id, { error: "Select a command to run" });
    return;
  }
  const run: ShellRunRequest = {
    runId: `${Date.now()}-${++nextRun}`,
    agentSessionId: id,
    commands,
  };
  patch(id, {
    phase: "starting-shell",
    shellRunId: run.runId,
    shellSessionId: undefined,
    shellDone: false,
    error: undefined,
  });

  const runner = runnerShells.get(id);
  if (runner && terminalStore.byId[runner]) {
    try {
      await invoke("terminal_run_in_shell", { sessionId: runner, run });
      if (cards[id]?.shellRunId !== run.runId) return;
      patch(id, { phase: "running-shell", shellSessionId: runner });
      focusSession(runner);
      return;
    } catch (e) {
      if (cards[id]?.shellRunId !== run.runId) return;
      if (![RUNNER_BUSY, RUNNER_UNAVAILABLE].includes(errorText(e))) {
        setShellFailure(id, run.runId, e);
        return;
      }
    }
  }

  if (!target.cellId) {
    setShellFailure(id, run.runId, "Show this pane in the grid to run commands in a shell");
    return;
  }
  const spawned = spawnCommandRunnerPane(target.cellId, {
    projectSlug: target.projectSlug,
    worktreeId: target.worktreeId,
    run,
  });
  if (!spawned) {
    setShellFailure(id, run.runId, "The agent's pane is gone");
  }
}

/** A shell tab opened by `runInShell` spawned: it is now the agent's runner,
 *  and it takes the keyboard (a `sudo` prompt waits there). */
export function consumeRunSpawn(
  cellId: string | undefined,
  tabId: string | undefined,
  shellSessionId: string,
): void {
  if (!cellId || !tabId) return;
  const pending = takeTabPendingRun(cellId, tabId);
  if (!pending) return;
  runnerShells.set(pending.agentSessionId, shellSessionId);
  const card = cards[pending.agentSessionId];
  if (card?.phase === "starting-shell" && card.shellRunId === pending.runId) {
    patch(pending.agentSessionId, { phase: "running-shell", shellSessionId });
  }
  focusSession(shellSessionId);
}

export function consumeRunSpawnFailure(
  cellId: string | undefined,
  tabId: string | undefined,
  error: unknown,
): void {
  if (!cellId || !tabId) return;
  const pending = takeTabPendingRun(cellId, tabId);
  if (pending) setShellFailure(pending.agentSessionId, pending.runId, error);
}

export function setShellDone(sessionId: string, runId: string): void {
  if (cards[sessionId]?.shellRunId === runId) patch(sessionId, { shellDone: true });
}

export function setShellFailure(sessionId: string, runId: string, error: unknown): void {
  if (cards[sessionId]?.shellRunId !== runId) return;
  patch(sessionId, {
    phase: "ready",
    shellSessionId: undefined,
    shellRunId: undefined,
    shellDone: false,
    error: errorText(error),
  });
}

/** Paste what the runner shell printed for the commands into the agent. */
export async function sendShellOutput(sessionId: string): Promise<void> {
  const card = cards[sessionId];
  if (
    !card ||
    card.phase !== "running-shell" ||
    !card.shellSessionId ||
    !card.shellRunId ||
    !card.shellDone
  ) {
    return;
  }
  const state = agentStore.sessions[sessionId]?.state;
  if (state === "working" || state === "waiting") return;
  const shellSessionId = card.shellSessionId;
  const runId = card.shellRunId;
  patch(sessionId, { phase: "sending", error: undefined });
  try {
    await invoke("agent_send_shell_output", {
      agentSessionId: sessionId,
      shellSessionId,
      runId,
    });
    if (cards[sessionId]?.shellRunId === runId) clearSuggestion(sessionId);
  } catch (e) {
    if (cards[sessionId]?.shellRunId === runId) {
      patch(sessionId, { phase: "running-shell", error: errorText(e) });
    }
  }
}

/** Run the card's default action (⌘⇧↵). */
export function runDefault(target: RunnerTarget): void {
  const card = cards[target.sessionId];
  if (!card) return;
  if (card.phase === "running-shell" && card.shellDone) {
    void sendShellOutput(target.sessionId);
    return;
  }
  if (card.phase !== "ready") return;
  const state = agentStore.sessions[target.sessionId]?.state;
  if (defaultRoute(card, state) === "agent") void runInAgent(target.sessionId);
  else void runInShell(target);
}

/** Fetch a session's current suggestion, for a pane mounted after it came. */
export async function seedSuggestion(sessionId: string): Promise<void> {
  if (cards[sessionId]) return;
  try {
    const suggestion = await invoke<Suggestion | null>("agent_suggested_commands", { sessionId });
    if (suggestion && !cards[sessionId]) setSuggestion(suggestion);
  } catch (e) {
    console.debug("[suggestedCommands] agent_suggested_commands failed", e);
  }
}

/** The agent's state moved: working again makes the card stale, unless its
 *  commands are still running in a shell (their output may still go back). */
export function onAgentStateChanged(sessionId: string, to: AgentState, seeded?: boolean): void {
  if (seeded || to !== "working") return;
  const card = cards[sessionId];
  if (card?.phase === "ready") clearSuggestion(sessionId);
}

/** A session went away: its card, and any card or runner pointing at it. */
export function onSessionRemoved(sessionId: string): void {
  deferredSuggestions.delete(sessionId);
  clearSuggestion(sessionId);
  runnerShells.delete(sessionId);
  for (const [agent, shell] of runnerShells) {
    if (shell !== sessionId) continue;
    runnerShells.delete(agent);
    if (cards[agent]?.shellSessionId === sessionId) {
      patch(agent, {
        phase: "ready",
        shellSessionId: undefined,
        shellRunId: undefined,
        shellDone: undefined,
      });
    }
  }
}

let listening: Promise<void> | null = null;

interface StateChangedPayload {
  session_id: string;
  to: AgentState;
  seeded?: boolean;
}

function handleSuggested(ev: Event<Suggestion>): void {
  setSuggestion(ev.payload);
}

function handleStateChanged(ev: Event<StateChangedPayload>): void {
  if (typeof ev.payload.session_id === "string") {
    onAgentStateChanged(ev.payload.session_id, ev.payload.to, ev.payload.seeded);
  }
}

function handleSessionRemoved(ev: Event<{ session_id: string }>): void {
  if (ev.payload.session_id) onSessionRemoved(ev.payload.session_id);
}

/** Subscribe to the backend's events once per app. */
export function ensureSuggestedCommandsListener(): Promise<void> {
  listening ??= (async () => {
    await listen<Suggestion>("agent:commands-suggested", handleSuggested);
    await listen<StateChangedPayload>("agent-state-changed", handleStateChanged);
    await listen<{ session_id: string }>("agent-session-removed", handleSessionRemoved);
  })().catch((e) => {
    listening = null;
    console.warn("[suggestedCommands] listen failed", e);
  });
  return listening;
}

export function __resetSuggestedCommandsForTests(): void {
  for (const id of Object.keys(cards)) setCards(id, undefined);
  runnerShells.clear();
  deferredSuggestions.clear();
  listening = null;
}

export function __setRunnerShellForTests(agentSessionId: string, shellSessionId: string): void {
  runnerShells.set(agentSessionId, shellSessionId);
}
