import { Component, Show, createEffect, createSignal } from "solid-js";

import { formatPromptPreview } from "../../lib/promptPreview";
import { resolveDisplayedTabLabel } from "../../lib/terminalTabLabel";
import { agentStore, isAcknowledgedReactive } from "../../stores/agentStore";
import type { AgentState } from "../../stores/agentStore";
import { setActiveTabId, setTabLabel, type CellTab } from "../../stores/runtimeLayoutStore";
import { terminalStore } from "../../stores/terminalStore";
import { HARNESS_ICONS } from "../icons";
import { Tooltip, TooltipPortal, TooltipTrigger } from "../ui/tooltip";
import { CloseGlyph } from "./glyphs";
import { startReview } from "./review-spawn";
import { TabTooltipContent } from "./tab-tooltip";

export const TabItem: Component<{
  cellId: string;
  tab: CellTab;
  kind: string;
  isActive: boolean;
  showClose: boolean;
  onClose: (e: MouseEvent) => void;
}> = (props) => {
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [menuX, setMenuX] = createSignal(0);
  const [menuY, setMenuY] = createSignal(0);
  /** An agent tab with a session can be reviewed (`startReview`). */
  const reviewable = () =>
    props.kind !== "shell" && props.kind !== "empty" && !!props.tab.sessionId;
  const [editing, setEditing] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const tabLabel = () => resolveDisplayedTabLabel(props.tab);

  const tabState = (): AgentState | null =>
    agentStore.sessions[props.tab.sessionId ?? ""]?.state ?? null;

  const [bumping, setBumping] = createSignal(false);
  let prevTabState: AgentState | null = null;
  createEffect(() => {
    const s = tabState();
    const transitioned =
      (s === "waiting" && prevTabState !== "waiting") ||
      (s === "completed" && prevTabState === "working");
    if (transitioned) {
      setBumping(true);
      setTimeout(() => setBumping(false), 400);
    }
    prevTabState = s;
  });

  const harnessAnimating = () => {
    const s = tabState();
    return s === "working" || s === "waiting";
  };

  // True while the harness has completed its turn AND the user hasn't
  // implicitly "read" the result by focusing this tab inside its pane.
  // Drives the calm green chrome — quiet bg differentiation, matching the
  // existing waiting-state pattern.
  const isUnreadCompleted = () => {
    if (tabState() !== "completed") return false;
    const sid = props.tab.sessionId;
    if (!sid) return false;
    return !isAcknowledgedReactive(sid);
  };

  const HarnessIcon = () => {
    const Icon = HARNESS_ICONS[props.kind as keyof typeof HARNESS_ICONS];
    if (!Icon) return null;
    return <Icon class="h-3 w-3 shrink-0" classList={{ "harness-pulse": harnessAnimating() }} />;
  };

  const lastPromptText = (): string | undefined => {
    const sid = props.tab.sessionId;
    if (!sid) return undefined;
    return formatPromptPreview(terminalStore.byId[sid]?.lastPrompt?.text);
  };

  function openMenu(e: MouseEvent) {
    e.preventDefault();
    e.stopPropagation();
    setMenuX(e.clientX);
    setMenuY(e.clientY);
    setMenuOpen(true);
  }

  function closeMenu() {
    setMenuOpen(false);
  }

  function review() {
    closeMenu();
    startReview(props.cellId, props.tab.id);
  }

  function startRename() {
    setDraft(props.tab.label ?? props.tab.autoLabel ?? "");
    setEditing(true);
    closeMenu();
  }

  function commitRename() {
    if (!editing()) return;
    setTabLabel(props.cellId, props.tab.id, draft());
    setEditing(false);
  }

  function cancelRename() {
    setEditing(false);
  }

  return (
    <Tooltip>
      <TooltipTrigger
        as="div"
        data-tab-id={props.tab.id}
        class="pane-header-tab group relative flex h-[22px] min-w-[120px] max-w-[300px] grow basis-[180px] cursor-pointer select-none items-center gap-1.5 rounded-md px-2.5 text-[10px] uppercase leading-none tracking-wide transition-colors duration-150"
        classList={{
          "bg-selected text-foreground font-medium":
            props.isActive && tabState() !== "waiting" && !isUnreadCompleted(),
          "bg-selected text-warning font-medium": props.isActive && tabState() === "waiting",
          "bg-selected text-success font-medium":
            props.isActive && tabState() !== "waiting" && isUnreadCompleted(),
          // Idle tabs still carry a faint resting chip (`bg-hover`) so they
          // read as tabs at rest, not bare text; hover lifts to `bg-active`
          // and the active tab (`bg-selected`) stays the brightest. The
          // focused-pane inverted header overrides these in styles.css.
          "bg-hover text-foreground-subtle hover:bg-active hover:text-foreground":
            !props.isActive && tabState() !== "waiting" && !isUnreadCompleted(),
          "bg-warning/15 text-warning hover:bg-warning/25":
            !props.isActive && tabState() === "waiting",
          "bg-success/15 text-success hover:bg-success/25":
            !props.isActive && tabState() !== "waiting" && isUnreadCompleted(),
          wiggle: bumping(),
        }}
        onClick={(e: MouseEvent) => {
          if (editing()) return;
          e.stopPropagation();
          setActiveTabId(props.cellId, props.tab.id);
        }}
        onContextMenu={openMenu}
        onDblClick={(e: MouseEvent) => {
          e.stopPropagation();
          startRename();
        }}
      >
        <HarnessIcon />
        <Show when={editing()}>
          <input
            type="text"
            class="h-4 w-28 rounded-sm border border-border bg-background px-1 text-[10px] uppercase tracking-wide text-foreground outline-none focus:border-ring"
            value={draft()}
            onInput={(e) => setDraft(e.currentTarget.value)}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                commitRename();
              } else if (e.key === "Escape") {
                e.preventDefault();
                cancelRename();
              }
            }}
            onBlur={commitRename}
            ref={(el) => {
              queueMicrotask(() => {
                el.focus();
                el.select();
              });
            }}
          />
        </Show>
        <Show when={!editing() && tabLabel()}>
          <span class="min-w-0 flex-1 truncate normal-case">{tabLabel()}</span>
        </Show>
        <Show when={props.showClose && !editing()}>
          <button
            type="button"
            aria-label="Close tab"
            class="pane-header-tab-close pointer-events-none ml-auto shrink-0 rounded p-0.5 opacity-0 transition-opacity duration-150 hover:bg-hover hover:text-foreground group-hover:pointer-events-auto group-hover:opacity-100"
            onClick={(e) => {
              props.onClose(e);
            }}
          >
            <CloseGlyph />
          </button>
        </Show>

        <Show when={menuOpen()}>
          <div
            class="floating-surface fixed z-50 w-48 rounded-xl border border-border bg-popover p-1 text-xs normal-case"
            role="menu"
            style={{ left: `${menuX()}px`, top: `${menuY()}px` }}
            onMouseLeave={closeMenu}
            onClick={(e) => e.stopPropagation()}
          >
            <button
              type="button"
              class="block w-full rounded px-2 py-1 text-left hover:bg-accent hover:text-accent-foreground"
              onClick={startRename}
            >
              Rename…
            </button>
            <Show when={reviewable()}>
              <button
                type="button"
                class="block w-full rounded px-2 py-1 text-left hover:bg-accent hover:text-accent-foreground"
                title="Review this session"
                onClick={review}
              >
                Review…
              </button>
            </Show>
          </div>
        </Show>
      </TooltipTrigger>
      <TooltipPortal>
        <TabTooltipContent label={tabLabel()} prompt={lastPromptText()} />
      </TooltipPortal>
    </Tooltip>
  );
};
