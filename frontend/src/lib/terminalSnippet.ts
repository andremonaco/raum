/**
 * The one-line snippet a minimized pane's dock chip shows.
 *
 * Called at minimize time (lazy, zero ongoing cost). Scans the bottom of the
 * session's tmux pane (`fetchSessionTail`: the alternate-screen frame as the
 * active buffer when one is up, the normal buffer's tail otherwise) for the
 * most meaningful single line:
 *
 *   - shell  → last line that matches a shell-prompt pattern (`$ cmd`, `❯ cmd`,
 *              `% cmd`, `# cmd`) — returns the command part only.
 *   - AI harnesses → last non-empty line that isn't a box-drawing / status-bar
 *              chrome character (╭ │ ╰ ┌ ├ └ ┤ ─ ━ and plain spaces).
 *   - fallback → last 3 non-empty lines joined with " ↵ ".
 *
 * Output is capped at 80 characters to fit dock chips.
 *
 * The read is asynchronous while `extractSnippet` is not (both minimize paths
 * call it and store the result in the same tick), so it answers from a
 * snippet read in the last `BACKEND_SNIPPET_TTL_MS` or with "", and when the
 * read lands, writes the snippet into the minimized pane that shows the
 * session — the same `setLastSnippet` the caller made, keeping its activity
 * time. The dock chip reads that field reactively.
 */

import type { AgentKind } from "./agentKind";
import { fetchSessionTail } from "./terminalTextSource";
import { minimizedPaneIds, runtimeLayoutStore, setLastSnippet } from "../stores/runtimeLayoutStore";

/** Strips ANSI CSI, OSC (BEL- or ST-terminated) and two-byte escapes: tmux's
 *  `capture-pane -e` yields SGR colours, and OSC 8 hyperlinks ended by
 *  `ESC \`. */
// eslint-disable-next-line no-control-regex
const ANSI_RE = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()][012AB]|[=>78])/g;

function stripAnsi(s: string): string {
  return s.replace(ANSI_RE, "").replace(/\r/g, "");
}

/** Matches `$ cmd`, `❯ cmd`, `% cmd`, `# cmd` — captures the command part. */
const SHELL_PROMPT_RE = /[$❯%#]\s+(.+)/;

/** Lines starting with these characters are TUI chrome, not meaningful content. */
const AI_CHROME_RE = /^[╭│╰┌├└┤─━ ]/;

/** How many lines to scan backward from the bottom of the buffer. */
const SCAN_DEPTH = 150;

/** Maximum character length of the returned snippet. */
const MAX_LEN = 80;

/** How long a snippet read from the backend answers `extractSnippet` without
 *  a new read. Minimize → restore → minimize inside this window shows the
 *  same pane text; anything older is read again. */
export const BACKEND_SNIPPET_TTL_MS = 2_000;

/** The last ≤30 non-empty rows within `SCAN_DEPTH` of the bottom, oldest
 *  first, escapes stripped and trimmed. */
function collectLines(length: number, rowAt: (row: number) => string): string[] {
  const startLine = Math.max(0, length - SCAN_DEPTH);
  const lines: string[] = [];
  for (let i = length - 1; i >= startLine; i--) {
    const line = stripAnsi(rowAt(i)).trim();
    if (line) lines.unshift(line);
    if (lines.length >= 30) break;
  }
  return lines;
}

/** Pick the snippet out of the active buffer's lines and the normal buffer's
 *  lines (the same array when the active buffer is the normal one). */
function selectSnippet(lines: string[], historyLines: string[], kind: AgentKind): string {
  if (kind === "shell") {
    // Walk backward through collected lines; return the command after the last
    // visible shell prompt.
    for (let i = historyLines.length - 1; i >= 0; i--) {
      const m = SHELL_PROMPT_RE.exec(historyLines[i]);
      if (m) return m[1].slice(0, MAX_LEN);
    }
  } else {
    // AI harness: skip box-drawing and spinner chrome lines; return the last
    // meaningful content line (e.g. user prompt, agent response heading).
    for (let i = lines.length - 1; i >= 0; i--) {
      const line = lines[i];
      if (!AI_CHROME_RE.test(line)) return line.slice(0, MAX_LEN);
    }
    for (let i = historyLines.length - 1; i >= 0; i--) {
      const line = historyLines[i];
      if (!AI_CHROME_RE.test(line)) return line.slice(0, MAX_LEN);
    }
  }

  // Fallback: join the last three non-empty lines.
  return historyLines.slice(-3).join(" ↵ ").slice(0, MAX_LEN);
}

const backendSnippets = new Map<string, { text: string; at: number }>();
const backendReads = new Map<string, Promise<string>>();

const snippetKey = (sessionId: string, kind: AgentKind): string => `${kind}\u0000${sessionId}`;

/** Read the snippet from tmux. Joins a read already in flight for the same
 *  session; never rejects ("" when the backend could not answer). */
function readBackendSnippet(sessionId: string, kind: AgentKind): Promise<string> {
  const key = snippetKey(sessionId, kind);
  const pending = backendReads.get(key);
  if (pending) return pending;
  const read = fetchSessionTail(sessionId, SCAN_DEPTH)
    .then((tail) => {
      if (!tail) return "";
      const rowsOf = (rows: string[]): string[] => collectLines(rows.length, (i) => rows[i]);
      const lines = rowsOf(tail.active);
      const historyLines = tail.normal === tail.active ? lines : rowsOf(tail.normal);
      const text = selectSnippet(lines, historyLines, kind);
      backendSnippets.set(key, { text, at: Date.now() });
      return text;
    })
    .catch(() => "")
    .finally(() => backendReads.delete(key));
  backendReads.set(key, read);
  return read;
}

/** Put a late snippet on the minimized pane showing `sessionId`, unless its
 *  snippet changed since `placeholder` was handed out (a newer minimize). */
function fillMinimizedPane(sessionId: string, placeholder: string, text: string): void {
  for (const paneId of minimizedPaneIds()) {
    const pane = runtimeLayoutStore.panes[paneId];
    if (!pane) continue;
    const activeTab = pane.tabs.find((t) => t.id === pane.activeTabId);
    if (activeTab?.sessionId !== sessionId) continue;
    if ((pane.lastSnippet ?? "") !== placeholder) continue;
    setLastSnippet(paneId, text, pane.lastActivityMs ?? Date.now());
  }
}

function backendSnippetNow(sessionId: string, kind: AgentKind): string {
  const key = snippetKey(sessionId, kind);
  const now = Date.now();
  for (const [k, cached] of backendSnippets) {
    if (now - cached.at >= BACKEND_SNIPPET_TTL_MS) backendSnippets.delete(k);
  }
  const fresh = backendSnippets.get(key);
  if (fresh) return fresh.text;
  void readBackendSnippet(sessionId, kind).then((text) => {
    try {
      if (text) fillMinimizedPane(sessionId, "", text);
    } catch {
      /* the pane went away mid-read: nothing to fill */
    }
  });
  return "";
}

/** The snippet of `sessionId` (see the header). */
export function extractSnippet(sessionId: string | null | undefined, kind: AgentKind): string {
  if (!sessionId) return "";
  return backendSnippetNow(sessionId, kind);
}

/** Test-only: forget cached backend snippets and reads in flight. */
export function __resetTerminalSnippetForTests(): void {
  backendSnippets.clear();
  backendReads.clear();
}
