import { Component, Show, createEffect, createSignal } from "solid-js";

import { formatPromptPreview } from "../../lib/promptPreview";
import { copySessionReference } from "../../lib/sessionReference";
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
  /** Only tab in its pane — rendered as a plain title, not a chip. */
  solo?: boolean;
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

  // Two distinct motion cues so the states can't be confused at a glance:
  // working = the three-dot wave after the label, waiting = the icon pulse.
  const isWorking = () => tabState() === "working";
  const harnessAnimating = () => tabState() === "waiting";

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

  function copyReference() {
    closeMenu();
    void copySessionReference(props.tab.sessionId);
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
        class="pane-header-tab group relative flex h-[22px] max-w-[300px] cursor-pointer select-none items-center gap-1.5 rounded-md px-2 text-[11px] leading-none transition-colors duration-150"
        classList={{
          // Text tone carries the tab's state on every tab.
          "text-foreground font-medium":
            props.isActive && tabState() !== "waiting" && !isUnreadCompleted(),
          "text-warning font-medium": props.isActive && tabState() === "waiting",
          "text-success font-medium":
            props.isActive && tabState() !== "waiting" && isUnreadCompleted(),
          "text-foreground-subtle hover:text-foreground":
            !props.isActive && tabState() !== "waiting" && !isUnreadCompleted(),
          "text-warning": !props.isActive && tabState() === "waiting",
          "text-success": !props.isActive && tabState() !== "waiting" && isUnreadCompleted(),
          // Chips only exist to tell tabs apart. A pane with a single tab
          // shows it as a plain title on the pane's own sheet — no chip, so
          // the header never reads as a separate bar.
          // A lone title hugs its text (the "+" sits right after it); chips
          // share the strip evenly.
          "min-w-0 shrink": props.solo === true,
          "min-w-[120px] grow basis-[180px]": !props.solo,
          "bg-selected": !props.solo && props.isActive,
          "bg-hover hover:bg-active":
            !props.solo && !props.isActive && tabState() !== "waiting" && !isUnreadCompleted(),
          "bg-warning/15 hover:bg-warning/25":
            !props.solo && !props.isActive && tabState() === "waiting",
          "bg-success/15 hover:bg-success/25":
            !props.solo && !props.isActive && tabState() !== "waiting" && isUnreadCompleted(),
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
            class="h-4 w-28 rounded-sm border border-border bg-background px-1 text-[11px] text-foreground outline-none focus:border-ring"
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
          <span class="min-w-0 flex-1 truncate">{tabLabel()}</span>
        </Show>
        <Show when={isWorking() && !editing()}>
          <span class="tab-working-dots" role="status" aria-label="Working">
            <i />
            <i />
            <i />
          </span>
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
            <Show when={props.kind !== "shell" && props.kind !== "empty"}>
              <button
                type="button"
                class="block w-full rounded px-2 py-1 text-left hover:bg-accent hover:text-accent-foreground"
                onClick={copyReference}
                title="Copy a reference you can paste into another agent so it can read or message this session"
              >
                Copy session reference
              </button>
            </Show>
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
