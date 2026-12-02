/**
 * Which sessions have a mounted pane. `<TerminalPane>` registers on mount (and
 * again when its session id changes) and unregisters on unmount; the dock
 * reads it to tell a session shown in some pane from an orphan. Kept
 * deliberately framework-free: no Solid signals here, readers materialise the
 * set when they need it.
 */

import type { AgentKind } from "./agentKind";

export interface RegisteredTerminal {
  paneId: string;
  sessionId: string | null;
  kind: AgentKind;
  projectSlug: string | null;
  worktreeId: string | null;
}

const entries = new Map<string, RegisteredTerminal>();

export function registerTerminal(entry: RegisteredTerminal): void {
  entries.set(entry.paneId, entry);
}

export function unregisterTerminal(paneId: string): void {
  entries.delete(paneId);
}

export function listTerminals(): RegisteredTerminal[] {
  return Array.from(entries.values());
}

/** Test-only helper: wipe the registry between tests. */
export function __clearRegistryForTests(): void {
  entries.clear();
}
