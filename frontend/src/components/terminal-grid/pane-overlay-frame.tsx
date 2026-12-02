import { Component, Show, createMemo } from "solid-js";

import { agentStore, markAcknowledged } from "../../stores/agentStore";
import { enteringPaneIds } from "../../lib/paneMotion";
import {
  maxAnimTargetId,
  setFocusedPaneId,
  type RuntimeCell,
} from "../../stores/runtimeLayoutStore";
import { activeProjectSlug } from "../../stores/projectStore";
import { activateView, crossProjectViewMode } from "../../lib/viewActivation";
import { ReviewPickerOverlay } from "./review-picker-overlay";
import { rectStyle } from "./utils";

/**
 * One layout pane's web overlay over the native grid: the review picker. The
 * native grid draws the pane itself (frame, header, tabs, terminal, a file
 * drag's look); this frame paints nothing of its own and takes no pointer
 * events (`.pane-overlay-frame`), only the overlay inside it does. It sits on
 * the pane's rect and moves with the same motion classes as the pane's
 * terminal surfaces (`.leaf-frame`), so the overlay stays on its pane through
 * a reflow, a maximize or an entrance.
 */
export const PaneOverlayFrame: Component<{ cell: RuntimeCell; maximizedPaneId: string | null }> = (
  props,
) => {
  const isMaximized = () => props.maximizedPaneId === props.cell.id;
  // The pane transitioning to/from maximized — kept visible while every
  // other pane's frame is hidden by the maximize rules.
  const isMaxAnimTarget = () => maxAnimTargetId() === props.cell.id;

  const activeSession = createMemo<string | undefined>(
    () => props.cell.tabs.find((t) => t.id === props.cell.activeTabId)?.sessionId,
  );

  // A click or focus inside an overlay (the review picker) claims the pane,
  // through the shared activation helper so it takes the same batch +
  // navigation generation as every other entry point. Spotlight
  // (cross-project) panes just take focus: activating would switch the
  // project underneath the spotlight. An unread completion on the active tab
  // is acknowledged, as a click on the pane does.
  function claimFocus(): void {
    const slug = props.cell.projectSlug ?? activeProjectSlug();
    if (slug && crossProjectViewMode() === null) {
      activateView({ projectSlug: slug, cellId: props.cell.id, source: "mouse" });
    } else setFocusedPaneId(props.cell.id);
    const sessionId = activeSession();
    if (!sessionId) return;
    const state = agentStore.sessions[sessionId]?.state;
    if (state === "completed" || state === "errored") markAcknowledged(sessionId);
  }

  return (
    <div
      data-pane-id={props.cell.activeTabId ?? ""}
      data-cell-id={props.cell.id}
      data-session-id={activeSession() ?? ""}
      class="leaf-frame pane-overlay-frame"
      classList={{
        "pane-maximized": isMaximized(),
        "pane-max-anim-target": isMaxAnimTarget(),
        "pane-entering": enteringPaneIds().has(props.cell.id),
      }}
      style={rectStyle(props.cell)}
      onFocusIn={claimFocus}
      onClick={claimFocus}
    >
      <Show when={props.cell.kind !== "empty" && props.cell.kind !== "shell"}>
        <ReviewPickerOverlay cellId={props.cell.id} />
      </Show>
    </div>
  );
};
