/**
 * Pane text from the backend.
 *
 * Every session's output goes from the tmux bridge straight into a native
 * terminal (`native/PLAN.md`); none of it crosses into the webview, so the
 * web holds no session text. tmux does: every session is a tmux pane, and
 * tmux keeps the screen and the `history-limit` scrollback. Text features
 * (cross-pane search, dock snippets) ask it here.
 *
 * Two reads, both batched or bounded and both degrading to "no text" on
 * error — a failed read never throws into a caller:
 *
 * - `grepSessionText` — `terminal_capture_text` with a query: one IPC for any
 *   number of sessions, grepped in Rust, only matching lines come back. Covers
 *   the normal buffer (scrollback + screen, or the history under an alternate
 *   screen) and the alternate-screen frame.
 * - `fetchSessionTail` — the bottom of one session: `terminal_capture_history`
 *   (bounded, ~`depth` rows plus the screen), and only when the session is on
 *   the alternate screen (that command answers `null` then) a second read,
 *   `terminal_capture_text` without a query, for the frame itself.
 */

import { invoke } from "@tauri-apps/api/core";

/** One matching line, as `commands::search::PaneLineMatch` serialises it. */
export interface BackendLineMatch {
  /** Index of the line within its capture, counting from the top. */
  row: number;
  /** UTF-16 offset of the match in `line`. */
  col: number;
  length: number;
  line: string;
  /** `tmux-history`: normal buffer. `tmux-live`: the alternate-screen frame. */
  buffer: "tmux-history" | "tmux-live";
}

/** `commands::search::PaneTextHit`. */
interface PaneTextHit {
  sessionId: string;
  normal: string;
  alternate: string | null;
  matches: BackendLineMatch[];
}

/**
 * A repeated query (typing back over the same prefix, reopening the dock on
 * the last query) within this window reuses the previous grep, or joins it
 * while it is still running. Search output a second old is still what the
 * user is looking for; the debounce in front of the search is shorter than
 * this, so a burst of keystrokes costs at most one grep per distinct query.
 */
export const GREP_CACHE_TTL_MS = 1_000;
const GREP_CACHE_MAX = 8;

interface GrepEntry {
  at: number;
  result: Promise<Map<string, BackendLineMatch[]>>;
}

const grepCache = new Map<string, GrepEntry>();

/**
 * Server-side grep of every session in `sessionIds` for `query` (ASCII
 * case-insensitive, newest-first, at most 8 lines per session — see
 * `commands::search`). Sessions the backend could not read are absent from
 * the map; a failed call yields an empty map and is not cached.
 */
export function grepSessionText(
  sessionIds: readonly string[],
  query: string,
): Promise<Map<string, BackendLineMatch[]>> {
  if (sessionIds.length === 0 || query.length === 0) return Promise.resolve(new Map());
  const key = `${query}\u0000${sessionIds.join("\u0001")}`;
  const now = Date.now();
  const cached = grepCache.get(key);
  if (cached && now - cached.at < GREP_CACHE_TTL_MS) return cached.result;

  let request: Promise<PaneTextHit[]>;
  try {
    request = Promise.resolve(
      invoke<PaneTextHit[]>("terminal_capture_text", { sessionIds, query }),
    );
  } catch (error) {
    request = Promise.reject(error);
  }
  const entry: GrepEntry = {
    at: now,
    result: request
      .then((hits) => {
        const byId = new Map<string, BackendLineMatch[]>();
        for (const hit of hits) byId.set(hit.sessionId, hit.matches ?? []);
        return byId;
      })
      .catch(() => {
        // Never cache a failure: the next keystroke asks again.
        if (grepCache.get(key) === entry) grepCache.delete(key);
        return new Map<string, BackendLineMatch[]>();
      }),
  };
  grepCache.delete(key);
  grepCache.set(key, entry);
  for (const [oldKey, old] of grepCache) {
    if (grepCache.size <= GREP_CACHE_MAX && now - old.at < GREP_CACHE_TTL_MS) break;
    grepCache.delete(oldKey);
  }
  return entry.result;
}

/** The bottom rows of one session, as plain-ish text lines. */
export interface SessionTextTail {
  /** The rows the user sees: the alternate-screen frame when one is up,
   *  otherwise the bottom `depth` rows of the normal buffer. */
  active: string[];
  /** The bottom `depth` rows of the normal buffer. The same array as
   *  `active` when the session is not on the alternate screen. */
  normal: string[];
}

/** Split a capture into rows, dropping the empty string after the final
 *  newline, and keep the last `depth`. */
function tailRows(text: string, depth: number): string[] {
  const rows = text.split("\n");
  if (rows.length > 0 && rows[rows.length - 1] === "") rows.pop();
  return rows.length > depth ? rows.slice(rows.length - depth) : rows;
}

/**
 * The bottom of `sessionId` from tmux, or `null` when the backend could not
 * read it (session gone, socket down, command missing).
 *
 * Normal screen: one bounded `terminal_capture_history` (`depth` rows of
 * history plus the screen, SGR escapes included — the caller strips them).
 * Alternate screen: that command answers `null`, so the frame comes from
 * `terminal_capture_text` without a query (plain text), bounded to `depth`
 * history rows.
 */
export async function fetchSessionTail(
  sessionId: string,
  depth: number,
): Promise<SessionTextTail | null> {
  try {
    const history = await invoke<string | null>("terminal_capture_history", {
      sessionId,
      lines: depth,
    });
    if (typeof history === "string") {
      const rows = tailRows(history, depth);
      return { active: rows, normal: rows };
    }
    // Only the bottom is wanted: `lines` keeps tmux from capturing (and IPC
    // from shipping) the whole history under the frame — up to 100 000 rows
    // for a shell sitting in `less` or `vim`.
    const hits = await invoke<PaneTextHit[]>("terminal_capture_text", {
      sessionIds: [sessionId],
      lines: depth,
    });
    const hit = hits.find((h) => h.sessionId === sessionId);
    if (!hit) return null;
    const normal = tailRows(hit.normal, depth);
    // The program may have left the alternate screen between the two reads.
    if (hit.alternate === null || hit.alternate === undefined) return { active: normal, normal };
    return { active: tailRows(hit.alternate, depth), normal };
  } catch {
    return null;
  }
}

/** Test-only: forget cached greps. */
export function __resetTerminalTextSourceForTests(): void {
  grepCache.clear();
}
