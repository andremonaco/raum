/**
 * In-pane find box (⌘F while a pane's terminal has the keyboard).
 *
 * A small floating control mounted inside a `<TerminalPane>` that drives the
 * pane's native terminal's own search (`native/PLAN.md`, contract 7). It is
 * deliberately scoped to ONE terminal: the global cross-pane spotlight dock
 * owns the app-wide ⌘F search, but when the focused pane's terminal hands the
 * chord back the pane opens this local box instead (see `terminal-pane.tsx`),
 * so the keystroke acts like a browser's find-in-page on that terminal.
 *
 * The search starts at the newest match and steps towards older ones,
 * highlights in the native terminal, and reports its count back as a
 * `search-result` event. It has no case, regex or whole-word options, so the
 * box shows none; closing it clears the search.
 *
 * While open, the box owns that terminal's search. A dock jump to a search
 * hit in the pane (`landOnNativeMatch`) made while it is open puts its query
 * into the box, which searches it as its own: the box shows what the
 * terminal highlights, and the highlight is not cleared behind its back. The
 * box shows a count only for the query it ran itself.
 */

import { Component, createEffect, createSignal, onCleanup, onMount, untrack } from "solid-js";

import { cx } from "~/lib/cva";
import type { NativeSearchDirection } from "~/lib/nativeGrid";
import { SearchIcon } from "../icons";

/** `native_grid_search` directions (contract 7). */
const NATIVE_SEARCH_START: NativeSearchDirection = 0;
const NATIVE_SEARCH_OLDER: NativeSearchDirection = 1;
const NATIVE_SEARCH_NEWER: NativeSearchDirection = -1;

/** The native terminal's search for the pane's session. */
export interface PaneNativeSearch {
  /** Run `native_grid_search` for the pane's session. An empty `query`
   *  clears the search. */
  run(query: string, direction: NativeSearchDirection): void;
  /** The latest `search-result` for the pane's session (`index` 0-based, -1
   *  for none), or null. Reactive. `query` is the query it answers; `jump`
   *  is the id of the dock jump that ran it (`nativeSearchResult`). */
  result(): { total: number; index: number; query?: string; jump?: number } | null;
}

export interface PaneFindOverlayProps {
  /** The pane's native search. */
  search: PaneNativeSearch;
  /** Close the box and hand the keyboard back to the terminal. */
  onClose: () => void;
}

/**
 * The find box. Self-focuses its input on mount; ⌘F is handled by the parent
 * pane (which toggles the box's mounted state), so this component only owns the
 * in-box keys: Enter / Shift+Enter to step matches, Esc to close.
 */
export const PaneFindOverlay: Component<PaneFindOverlayProps> = (props) => {
  let input: HTMLInputElement | undefined;
  const [query, setQuery] = createSignal("");
  // The query this box last ran ("" = none, or cleared). The count is shown
  // only for it, so a result still standing from an earlier query (or from a
  // search the box did not run) is never shown as this one's.
  const [ranQuery, setRanQuery] = createSignal("");
  // A query the box took over from a dock jump and already searched: the
  // query effect must not search it a second time.
  let adopted: string | null = null;

  const run = (q: string, direction: NativeSearchDirection): void => {
    setRanQuery(q);
    props.search.run(q, direction);
  };

  // Every edit starts a new search at the newest match, debounced so a burst
  // of keystrokes costs one search; an empty query clears the search this box
  // ran (one it did not run is left).
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  const cancelPendingSearch = (): void => {
    if (searchTimer !== null) clearTimeout(searchTimer);
    searchTimer = null;
  };
  createEffect(() => {
    const q = query();
    if (adopted !== null && q === adopted) {
      adopted = null;
      return;
    }
    cancelPendingSearch();
    if (q.length === 0) {
      if (untrack(ranQuery) !== "") run("", NATIVE_SEARCH_START);
      return;
    }
    searchTimer = setTimeout(() => {
      searchTimer = null;
      run(q, NATIVE_SEARCH_START);
    }, 150);
  });
  onCleanup(cancelPendingSearch);

  // A dock jump searched this pane's terminal while the box is open. The box
  // takes the jump's query and searches it as its own — at the newest match,
  // where the jump landed — so it shows what the terminal highlights, and that
  // search (now the box's) ends the jump and its timed clear.
  // (Also when the box already shows that query: the jump's search would
  // otherwise be cleared under it.)
  // A jump that ran before the box opened is not the box's: the box starts
  // empty and leaves that jump to end on its own.
  const jumpBeforeOpen = untrack(() => props.search.result()?.jump);
  createEffect(() => {
    const result = props.search.result();
    const q = result?.jump && result.jump !== jumpBeforeOpen ? result.query : undefined;
    if (!q) return;
    untrack(() => {
      cancelPendingSearch();
      if (query() !== q) {
        adopted = q;
        setQuery(q);
      }
      run(q, NATIVE_SEARCH_START);
    });
  });

  // Enter steps to the next (older) match, Shift+Enter to the previous (newer)
  // one; either starts the search first when the debounced run for this query
  // has not happened yet.
  const step = (direction: NativeSearchDirection): void => {
    const q = query();
    cancelPendingSearch();
    if (q.length === 0) return;
    run(q, ranQuery() === q ? direction : NATIVE_SEARCH_START);
  };
  const findOlder = (): void => step(NATIVE_SEARCH_OLDER);
  const findNewer = (): void => step(NATIVE_SEARCH_NEWER);

  const onInputKeyDown = (e: KeyboardEvent): void => {
    // Keep terminal-bound shortcuts from leaking out of the box while the user
    // is typing a query; the box owns the keyboard until it closes.
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      props.onClose();
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      e.stopPropagation();
      if (e.shiftKey) findNewer();
      else findOlder();
      return;
    }
    // ⌘F again while the box is open is a no-op (the box is already here);
    // swallow it so it doesn't bubble to the global dock.
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f" && !e.shiftKey) {
      e.preventDefault();
      e.stopPropagation();
    }
  };

  onMount(() => {
    // Closing the box ends its search: the native terminal drops the
    // highlights and the pane's result.
    onCleanup(() => {
      if (untrack(ranQuery) !== "") props.search.run("", NATIVE_SEARCH_START);
    });
    // Defer focus a frame so the box is laid out before it takes the keyboard.
    requestAnimationFrame(() => input?.focus());
  });

  /** The count to show: `index` -1 = no current match. Null: nothing to show
   *  yet (before this box ran a search for the current query). */
  const results = (): { index: number; count: number } | null => {
    if (ranQuery() !== query()) return null;
    const result = props.search.result();
    // Only an answer to this box's query (not a jump's still standing).
    if (!result || (result.query !== undefined && result.query !== query())) return null;
    return { index: result.index, count: result.total };
  };

  const countLabel = (): string => {
    if (query().length === 0) return "";
    const current = results();
    if (!current) return "";
    if (current.count === 0) return "0/0";
    // No match selected: show just the total.
    if (current.index < 0) return `${current.count}`;
    return `${current.index + 1}/${current.count}`;
  };

  const hasNoMatch = (): boolean => query().length > 0 && results()?.count === 0;

  // The search runs from the newest match up, so its "next" is the match
  // above: the up arrow steps to older matches (Enter), the down arrow back to
  // newer ones (Shift+Enter).
  return (
    <div
      class="floating-surface absolute right-3 top-3 z-30 flex items-center gap-1 rounded-lg border border-border-subtle bg-popover px-1.5 py-1 text-popover-foreground shadow-[var(--shadow-md)]"
      data-testid="pane-find-overlay"
      // Clicks inside the box must not bubble to the pane underneath.
      onMouseDown={(e) => e.stopPropagation()}
    >
      <SearchIcon class="ml-1 h-3.5 w-3.5 text-muted-foreground" />
      <input
        ref={(el) => {
          input = el;
        }}
        type="text"
        value={query()}
        onInput={(e) => setQuery(e.currentTarget.value)}
        onKeyDown={onInputKeyDown}
        placeholder="Find in pane"
        spellcheck={false}
        autocapitalize="off"
        autocomplete="off"
        class={cx(
          "focus-ring w-40 rounded-sm bg-transparent px-1 py-0.5 font-mono text-[12px] text-foreground placeholder:text-foreground-subtle",
          hasNoMatch() && "text-destructive",
        )}
      />
      <span class="min-w-[3.5rem] select-none px-1 text-right font-mono text-[11px] tabular-nums text-muted-foreground">
        {countLabel()}
      </span>
      <button
        type="button"
        class="focus-ring flex h-6 w-6 items-center justify-center rounded-sm text-foreground-subtle transition-colors hover:bg-hover hover:text-foreground"
        title="Older match (Enter)"
        aria-label="Older match"
        onClick={findOlder}
      >
        <span aria-hidden="true" class="text-[13px] leading-none">
          &uarr;
        </span>
      </button>
      <button
        type="button"
        class="focus-ring flex h-6 w-6 items-center justify-center rounded-sm text-foreground-subtle transition-colors hover:bg-hover hover:text-foreground"
        title="Newer match (Shift+Enter)"
        aria-label="Newer match"
        onClick={findNewer}
      >
        <span aria-hidden="true" class="text-[13px] leading-none">
          &darr;
        </span>
      </button>
      <button
        type="button"
        class="focus-ring flex h-6 w-6 items-center justify-center rounded-sm text-foreground-subtle transition-colors hover:bg-hover hover:text-foreground"
        title="Close (Esc)"
        aria-label="Close find"
        onClick={() => props.onClose()}
      >
        <span aria-hidden="true" class="text-[13px] leading-none">
          &times;
        </span>
      </button>
    </div>
  );
};
