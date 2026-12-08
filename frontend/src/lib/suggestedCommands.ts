/**
 * Run suggested commands: the commands an agent's final reply asks its user
 * to run, each with a run button right where it shows in the agent's
 * terminal.
 *
 * The backend reads each turn's final reply, parses it
 * (`raum_core::suggested_commands`) and emits `agent:commands-suggested`
 * (`src-tauri/src/commands/agent/suggest.rs`); a pane that mounts later asks
 * for it (`seedSuggestion`), and the backend reads a reply it has not seen
 * (raum started since) from the harness's own transcript. This store keeps
 * the latest suggestion per agent session. The grid snapshot carries its
 * commands with the agent's tab (`gridCommands`), the native grid finds each
 * one in the terminal's text and draws a terminal button after it, and a
 * press comes back as `command-press` (`lib/nativeGrid.ts`, `pressCommand`).
 *
 * A command runs in one of two places:
 *
 * - **In the agent**: `agent_run_suggested` runs it through the harness's
 *   own shell escape (`!`), so the output lands in the agent's context. Not
 *   for a command that needs a terminal, nor while the agent is busy.
 * - **In a terminal**: `terminal_run_command` types it at the prompt of the
 *   agent's runner shell, as if the user had typed it: a shell pane below
 *   the agent, in its worktree, opened for the first command and again
 *   whenever the last one is busy or gone. It stays a shell.
 *
 * The first press opens the menu of where to run it
 * (`terminal-grid/command-menu.tsx`), so a stray click runs nothing. The
 * choice is kept with the agent's tab (`commandRoute`, saved with the
 * layout, as is the runner's link to it): from then on a press runs the
 * command there, and a right-click opens the menu again. Only the buttons run
 * commands: there is no keyboard shortcut. The buttons go away when the agent
 * starts working again, when a new reply suggests nothing, and when its
 * session is removed.
 */

import { invoke } from "@tauri-apps/api/core";
import { type Event, listen } from "@tauri-apps/api/event";
import { createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { toast } from "solid-sonner";

import { type AgentKind, kindDisplayLabel } from "./agentKind";
import type { GridCommand } from "./nativeGrid";
import { type AgentState, agentStore } from "../stores/agentStore";
import {
  commandRouteOf,
  commandRunnerTab,
  setCommandRoute,
  spawnCommandRunnerPane,
  takeTabPendingCommand,
} from "../stores/runtimeLayoutStore";
import { terminalStore } from "../stores/terminalStore";

export type ShellDialect = "default" | "bash" | "sh" | "zsh" | "fish" | "ksh";

export interface CommandSpec {
  text: string;
  shell?: ShellDialect;
}

export interface SuggestedCommand extends CommandSpec {
  origin: "bang" | "block";
  /** Wants a terminal (`sudo`, a login): the agent's `!` cannot run it. */
  needs_tty: boolean;
  /** Spans lines (a heredoc, a loop). */
  multiline: boolean;
}

export interface Suggestion {
  session_id: string;
  harness: AgentKind;
  commands: SuggestedCommand[];
  at_ms: number;
}

/** Where an agent's suggested commands run, once the user chose. */
export type CommandRoute = "agent" | "terminal";

/** A saved route (`command_route`); anything else is no choice yet. */
export function commandRouteFrom(value: unknown): CommandRoute | undefined {
  return value === "agent" || value === "terminal" ? value : undefined;
}

/** Where the agent's pane sits, so a runner shell can open next to it. */
export interface RunnerTarget {
  sessionId: string;
  cellId?: string;
  projectSlug?: string;
  worktreeId?: string;
}

/** A press on a command's run button, and the menu it may open. */
export interface CommandMenuRequest {
  target: RunnerTarget;
  /** The agent's harness, which names the `!` route. */
  kind: AgentKind;
  /** The command's place in the session's suggestion. */
  index: number;
  /** Window CSS pixels: the menu's top-left. */
  x: number;
  y: number;
}

/** How the backend's errors for a terminal that cannot take a command start
 *  (`command_run.rs`): busy with another, or its shell gone. Either way the
 *  command gets a terminal of its own. */
const TERMINAL_UNAVAILABLE = ["the terminal is busy", "the terminal is gone"];
/** A second press on the same button this soon belongs to the first click
 *  (a double-click): it runs the command once. */
const REPEAT_PRESS_MS = 600;

const [suggestions, setSuggestions] = createStore<Record<string, Suggestion | undefined>>({});
const [menu, setMenu] = createSignal<CommandMenuRequest | null>(null);
let lastPress: { sessionId: string; index: number; at: number } | null = null;

/** The command at `index` of a session's latest suggestion. */
export function suggestedCommand(sessionId: string, index: number): SuggestedCommand | undefined {
  return suggestions[sessionId]?.commands[index];
}

/** The command's first nonblank line: what the grid looks for on screen. */
export function firstLine(text: string): string {
  return (
    text
      .split("\n")
      .find((line) => line.trim() !== "")
      ?.trim() ?? ""
  );
}

/** Where a press on the command's button runs it right away, if anywhere:
 *  where the user chose for the agent, unless its `!` cannot take the
 *  command now (then the press opens the menu, which says why). */
function directRoute(sessionId: string, command: SuggestedCommand): CommandRoute | undefined {
  const route = commandRouteOf(sessionId);
  if (route === "agent" && agentRouteBlocker(command, agentStore.sessions[sessionId]?.state)) {
    return undefined;
  }
  return route;
}

/** What `route` does, as a run button's tip says it. */
function routeLabel(route: CommandRoute, kind: AgentKind): string {
  return route === "agent" ? `Run in ${kindDisplayLabel(kind)}` : "Run in a terminal";
}

/** A session's commands as the grid snapshot carries them (contract 10);
 *  `kind` is the agent's harness. */
export function gridCommands(sessionId: string, kind: AgentKind): GridCommand[] | undefined {
  const current = suggestions[sessionId];
  if (!current) return undefined;
  const open = menu();
  return current.commands.map((command, index) => {
    const out: GridCommand = { index, text: firstLine(command.text) };
    if (open?.target.sessionId === sessionId && open.index === index) out.open = true;
    const route = directRoute(sessionId, command);
    if (route) out.run = routeLabel(route, kind);
    return out;
  });
}

/** Show `suggestion`'s commands, or drop them when it has none. A repeat of
 *  the one shown (a reload's seed) changes nothing. */
export function setSuggestion(suggestion: Suggestion): void {
  const id = suggestion.session_id;
  if (!id) return;
  if (suggestions[id]?.at_ms === suggestion.at_ms) return;
  if (suggestion.commands.length === 0) {
    clearSuggestion(id);
    return;
  }
  if (menu()?.target.sessionId === id) setMenu(null);
  setSuggestions(id, suggestion);
}

export function clearSuggestion(sessionId: string): void {
  if (menu()?.target.sessionId === sessionId) setMenu(null);
  if (suggestions[sessionId]) setSuggestions(sessionId, undefined);
}

// ---- a press, and the menu -------------------------------------------------

/** The open menu of where to run a command, if any. */
export const commandMenu = menu;

/** Open the menu for a command's run button (one menu at a time). */
export function openCommandMenu(request: CommandMenuRequest): void {
  if (suggestedCommand(request.target.sessionId, request.index)) setMenu(request);
}

export function closeCommandMenu(): void {
  setMenu(null);
}

/** A command's run button was pressed (`command-press`): run the command
 *  where the user chose for the agent, or open the menu of where to run it —
 *  the first time, and for a right-click (`menu`). */
export function pressCommand(request: CommandMenuRequest, menu: boolean): void {
  const { sessionId } = request.target;
  const command = suggestedCommand(sessionId, request.index);
  if (!command) return;
  const route = menu ? undefined : directRoute(sessionId, command);
  if (!route) {
    openCommandMenu(request);
    return;
  }
  const now = Date.now();
  const repeat =
    lastPress?.sessionId === sessionId &&
    lastPress.index === request.index &&
    now - lastPress.at < REPEAT_PRESS_MS;
  lastPress = { sessionId, index: request.index, at: now };
  if (!repeat) runSuggested(request.target, request.index, route);
}

/** Run the command at `index` where `route` says, and keep that as where
 *  the agent's commands run from now on. */
export function runSuggested(target: RunnerTarget, index: number, route: CommandRoute): void {
  setCommandRoute(target.sessionId, route);
  if (route === "agent") void runSuggestedInAgent(target.sessionId, index);
  else void runSuggestedInTerminal(target, index);
}

// ---- running ---------------------------------------------------------------

function errorText(e: unknown): string {
  if (typeof e === "string" && e !== "") return e;
  if (e instanceof Error && e.message) return e.message;
  return "Something went wrong.";
}

function reportFailure(e: unknown): void {
  toast.error("Could not run the command", { description: errorText(e) });
}

function focusSession(sessionId: string): void {
  window.dispatchEvent(new CustomEvent("terminal-focus-requested", { detail: { sessionId } }));
}

/** Why the agent's `!` cannot run `command` right now, or null when it can. */
export function agentRouteBlocker(
  command: SuggestedCommand,
  agentState: AgentState | undefined,
): string | null {
  if (command.needs_tty) return "It asks for input on a terminal: run it in a terminal";
  if (agentState === "working") return "The agent is still working";
  if (agentState === "waiting") return "The agent is waiting for an answer";
  return null;
}

/** Run the command at `index` through the agent's own shell escape (`!`). */
async function runSuggestedInAgent(sessionId: string, index: number): Promise<void> {
  const command = suggestedCommand(sessionId, index);
  if (!command) return;
  try {
    await invoke("agent_run_suggested", {
      sessionId,
      command: { text: command.text, shell: command.shell },
    });
  } catch (e) {
    reportFailure(e);
  }
}

/** Type the command at `index` at the prompt of the agent's runner shell,
 *  or open a new one below the agent's pane when it has none, or it is busy
 *  or gone. */
async function runSuggestedInTerminal(target: RunnerTarget, index: number): Promise<void> {
  const command = suggestedCommand(target.sessionId, index);
  if (!command) return;
  const runner = commandRunnerTab(target.sessionId);
  if (runner?.pendingCommand !== undefined) {
    reportFailure("The terminal is still starting; try again once it is up");
    return;
  }
  const shell = runner?.sessionId;
  if (shell && terminalStore.byId[shell]) {
    try {
      await invoke("terminal_run_command", {
        sessionId: shell,
        text: command.text,
        newShell: false,
      });
      focusSession(shell);
      return;
    } catch (e) {
      const message = errorText(e);
      if (!TERMINAL_UNAVAILABLE.some((start) => message.startsWith(start))) {
        reportFailure(e);
        return;
      }
    }
  }
  if (!target.cellId) {
    reportFailure("Show this pane in the grid to run commands in a terminal");
    return;
  }
  const spawned = spawnCommandRunnerPane(target.cellId, {
    agentSessionId: target.sessionId,
    projectSlug: target.projectSlug,
    worktreeId: target.worktreeId,
    command: command.text,
  });
  if (!spawned) reportFailure("The agent's pane is gone");
}

/** A runner shell opened by `runSuggestedInTerminal` spawned: it takes the
 *  keyboard (a `sudo` prompt waits there) and, once its shell is at its
 *  prompt, its command. */
export function consumeRunSpawn(
  cellId: string | undefined,
  tabId: string | undefined,
  shellSessionId: string,
): void {
  if (!cellId || !tabId) return;
  const text = takeTabPendingCommand(cellId, tabId);
  if (text === undefined) return;
  focusSession(shellSessionId);
  invoke("terminal_run_command", { sessionId: shellSessionId, text, newShell: true }).catch(
    reportFailure,
  );
}

export function consumeRunSpawnFailure(
  cellId: string | undefined,
  tabId: string | undefined,
  error: unknown,
): void {
  if (!cellId || !tabId) return;
  if (takeTabPendingCommand(cellId, tabId) !== undefined) reportFailure(error);
}

// ---- lifecycle -------------------------------------------------------------

/** Fetch a session's current suggestion, for a pane mounted after it came
 *  (or after raum started: the backend reads the harness's transcript). */
export async function seedSuggestion(sessionId: string): Promise<void> {
  if (suggestions[sessionId]) return;
  try {
    const seeded = await invoke<Suggestion | null>("agent_suggested_commands", { sessionId });
    if (seeded && !suggestions[sessionId]) setSuggestion(seeded);
  } catch (e) {
    console.debug("[suggestedCommands] agent_suggested_commands failed", e);
  }
}

/** The agent's state moved: working again makes its commands stale. */
export function onAgentStateChanged(sessionId: string, to: AgentState, seeded?: boolean): void {
  if (seeded || to !== "working") return;
  clearSuggestion(sessionId);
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
  if (ev.payload.session_id) clearSuggestion(ev.payload.session_id);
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
  for (const id of Object.keys(suggestions)) clearSuggestion(id);
  setMenu(null);
  lastPress = null;
  listening = null;
}
