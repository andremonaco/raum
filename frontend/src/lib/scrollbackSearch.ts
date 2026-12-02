/**
 * Scrollback search used by the spotlight dock (⌘F).
 *
 * Every live harness session's text lives in tmux (the native terminals that
 * draw it never hand it to the webview), so the search is one
 * `terminal_capture_text` grep in Rust for every session the frontend knows
 * about — including harnesses belonging to inactive projects. Only matching
 * lines cross IPC; the captures themselves are up to 100k lines per pane.
 * Hits come from the normal buffer (`tmux-history`) or the alternate-screen
 * frame (`tmux-live`).
 *
 * Activating a hit (`revealScrollbackMatch`) focuses its pane and lands the
 * native terminal on a match through a native search (`landOnNativeMatch`).
 *
 * Shell kinds are excluded; the dock is intentionally focused on harness
 * history. Results are capped per-session and globally so a noisy harness
 * can't swamp the list.
 */

import type { AgentKind } from "./agentKind";
import { resolveSessionTabLabel } from "./harnessTabLabel";
import { landOnNativeMatch } from "./nativeGrid";
import { grepSessionText } from "./terminalTextSource";
import { harnessIds, terminalStore, type TerminalRecord } from "../stores/terminalStore";

export type ScrollbackBuffer = "tmux-history" | "tmux-live";

export interface ScrollbackMatch {
  sessionId: string;
  kind: AgentKind;
  projectSlug: string | null;
  /** Label shown in the terminal grid tab strip — reused here verbatim so
   * users recognise the row without squinting at kebab-case kinds. */
  tabLabel: string;
  row: number;
  col: number;
  length: number;
  line: string;
  buffer: ScrollbackBuffer;
}

/** Hard cap per harness to avoid any one chatty pane swamping the panel. */
const MAX_MATCHES_PER_SESSION = 8;
/** Hard cap across all panes. Spotlight scrolls but still shouldn't balloon. */
const MAX_MATCHES_TOTAL = 60;

export interface RunScrollbackSearchArgs {
  query: string;
  cancel: { aborted: boolean };
}

export async function runScrollbackSearch(
  args: RunScrollbackSearchArgs,
): Promise<ScrollbackMatch[]> {
  const { query, cancel } = args;
  if (!query) return [];

  // Restrict to harness sessions that the frontend knows about. The
  // `harnessIds` index already excludes shells and null-slug sessions, so
  // we skip the `Object.values(byId).filter(...)` scan.
  const harnesses: TerminalRecord[] = [];
  for (const id of harnessIds()) {
    const record = terminalStore.byId[id];
    if (record) harnesses.push(record);
  }
  if (harnesses.length === 0) return [];

  // One grep for every session — see `commands::search`. Already matched,
  // bounded and newest-first on the Rust side.
  const tmuxById = await grepSessionText(
    harnesses.map((t) => t.session_id),
    query,
  );
  if (cancel.aborted) return [];

  const out: ScrollbackMatch[] = [];
  for (const term of harnesses) {
    if (out.length >= MAX_MATCHES_TOTAL) break;
    const tabLabel = resolveSessionTabLabel(term.session_id);
    const seen = new Set<string>();
    let perSession = 0;
    for (const hit of tmuxById.get(term.session_id) ?? []) {
      if (perSession >= MAX_MATCHES_PER_SESSION || out.length >= MAX_MATCHES_TOTAL) break;
      const key = `${hit.col}\x00${hit.line}`;
      if (seen.has(key)) continue;
      seen.add(key);
      out.push({
        sessionId: term.session_id,
        kind: term.kind,
        projectSlug: term.project_slug,
        tabLabel,
        row: hit.row,
        col: hit.col,
        length: hit.length,
        line: hit.line,
        buffer: hit.buffer,
      });
      perSession += 1;
    }
  }
  return out;
}

/**
 * Show the search hit `m` (found for `query`) in its pane: focus the pane
 * (`terminal-focus-requested`) and run a native search for `query` so its
 * terminal lands on a match and highlights it for a few seconds
 * (`landOnNativeMatch`; a pane this jump shows is searched once the grid draws
 * it). tmux numbers lines differently from the terminal, so this lands on the
 * newest match in the pane, not necessarily the one picked when the pane has
 * several.
 *
 * Call it after any project switch the jump needs, once the switch has
 * applied (the dock defers it by a microtask).
 */
export function revealScrollbackMatch(m: ScrollbackMatch, query: string): void {
  try {
    window.dispatchEvent(
      new CustomEvent("terminal-focus-requested", {
        detail: { sessionId: m.sessionId },
      }),
    );
  } catch {
    /* non-DOM env (tests / SSR) */
  }
  const needle = query.trim();
  if (needle !== "") landOnNativeMatch(m.sessionId, needle);
}

export interface PreviewParts {
  leadingEllipsis: boolean;
  before: string;
  match: string;
  after: string;
  trailingEllipsis: boolean;
}

/** Slice a match's line into {before, match, after} with ~`ctx` chars of
 * surrounding context and ellipses when truncated. */
export function buildPreviewParts(
  line: string,
  col: number,
  length: number,
  ctx = 36,
): PreviewParts {
  const safeCol = Math.max(0, Math.min(col, line.length));
  const safeEnd = Math.max(safeCol, Math.min(col + length, line.length));
  const start = Math.max(0, safeCol - ctx);
  const end = Math.min(line.length, safeEnd + ctx);
  return {
    leadingEllipsis: start > 0,
    before: line.slice(start, safeCol),
    match: line.slice(safeCol, safeEnd),
    after: line.slice(safeEnd, end),
    trailingEllipsis: end < line.length,
  };
}
