/**
 * The terminals' font: the app-wide font-zoom level (⌘+ / ⌘- / ⌘0), the line
 * metrics the native grid's terminals take (`currentTerminalAppearance` in
 * `lib/nativeGrid.ts`), and the cols/rows a pane's box holds at a font size.
 */

import { createSignal } from "solid-js";

/** Default pane font size (px). Single source of truth for the font zoom
 *  (⌘+ / ⌘- / ⌘0) — `⌘0` resets back to this. */
const DEFAULT_FONT_SIZE = 13;
/** Zoom bounds. Below ~8px the cells collapse; above ~32px a single pane eats
 *  the whole grid — both extremes are deliberately unreachable. */
const MIN_FONT_SIZE = 8;
const MAX_FONT_SIZE = 32;

/** Line height as a multiple of the font's. */
export const TERMINAL_LINE_HEIGHT = 1.1;
/** Bold text in the bright palette colors. */
export const TERMINAL_BOLD_IS_BRIGHT = true;

/** Clamp a (possibly user-nudged) font size into the supported zoom range. */
function clampFontSize(size: number): number {
  if (!Number.isFinite(size)) return DEFAULT_FONT_SIZE;
  return Math.max(MIN_FONT_SIZE, Math.min(MAX_FONT_SIZE, Math.round(size)));
}

/**
 * App-wide terminal font-zoom level (⌘+ / ⌘- / ⌘0). Kept app-wide (not
 * per-session) as the simplest model: the native grid sends one size to every
 * terminal, so a zoom change in one focused pane resizes all of them.
 * Persisted to `localStorage` so the level survives reloads — this is a pure
 * appearance preference, not session state, so it intentionally lives outside
 * the recoverable `sessions.toml`/snapshot machinery.
 */
const FONT_SIZE_STORAGE_KEY = "raum.terminal.fontSize";

function readPersistedFontSize(): number {
  if (typeof localStorage === "undefined") return DEFAULT_FONT_SIZE;
  try {
    const raw = localStorage.getItem(FONT_SIZE_STORAGE_KEY);
    if (raw === null) return DEFAULT_FONT_SIZE;
    return clampFontSize(Number.parseInt(raw, 10));
  } catch {
    return DEFAULT_FONT_SIZE;
  }
}

const [terminalFontSize, setTerminalFontSizeInternal] = createSignal(readPersistedFontSize());

/** Reactive accessor for the font-zoom level. */
export { terminalFontSize };

function persistFontSize(size: number): void {
  if (typeof localStorage === "undefined") return;
  try {
    localStorage.setItem(FONT_SIZE_STORAGE_KEY, String(size));
  } catch {
    /* private-mode / quota — zoom still works in-memory for this session. */
  }
}

/** Set the app-wide terminal font size, clamped + persisted. */
function setTerminalFontSize(size: number): number {
  const next = clampFontSize(size);
  setTerminalFontSizeInternal(next);
  persistFontSize(next);
  return next;
}

/** Nudge the font size by `delta` px (⌘+ / ⌘-). Returns the applied size. */
export function nudgeTerminalFontSize(delta: number): number {
  return setTerminalFontSize(terminalFontSize() + delta);
}

/** Reset to the default font size (⌘0). */
export function resetTerminalFontSize(): number {
  return setTerminalFontSize(DEFAULT_FONT_SIZE);
}

/**
 * Per-cell pixel metrics for a monospace font at `fontSize`. Used to convert
 * a pixel viewport into cols/rows without measuring the DOM.
 */
export function terminalMetrics(fontSize: number): { cellWidth: number; cellHeight: number } {
  return {
    cellWidth: Math.max(6, Math.floor(fontSize * 0.6)),
    cellHeight: Math.max(10, Math.floor(fontSize * TERMINAL_LINE_HEIGHT)),
  };
}

/**
 * Convert a pixel viewport into cols/rows, clamped to raum's PTY bounds
 * (`MIN/MAX_COLS`, `MIN/MAX_ROWS` in `src-tauri/src/commands/terminal/`).
 */
export function calculateTerminalDimensions(
  widthPx: number,
  heightPx: number,
  fontSize: number,
): { cols: number; rows: number } {
  const metrics = terminalMetrics(fontSize);
  return {
    cols: Math.max(20, Math.min(500, Math.floor(widthPx / metrics.cellWidth))),
    rows: Math.max(5, Math.min(200, Math.floor(heightPx / metrics.cellHeight))),
  };
}
