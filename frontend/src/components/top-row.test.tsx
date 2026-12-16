import { fireEvent, render, screen } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, expect, it, vi } from "vitest";

import { __resetAgentStoreForTests, updateSessionState } from "../stores/agentStore";
import type { ProjectListItem } from "../stores/projectStore";
import {
  __resetTerminalStoreForTests,
  applyAgentStateToTerminal,
  setTerminals,
} from "../stores/terminalStore";
import { ProjectTab } from "./top-row";

const project: ProjectListItem = {
  slug: "raum",
  name: "raum",
  color: "#50d4ed",
  sigil: "τ",
  rootPath: "/raum",
  inRepoSettings: false,
  hasRaumToml: false,
  hidden: false,
};

/** The close button, when it shows: a compact tab has none until it is
 *  selected, an expanded one keeps its place (hidden) so the tab's width
 *  does not change with the selection. */
function shownCloseButton(): HTMLElement | null {
  const button = screen.queryByTestId("hide-project-raum");
  return button && button.style.visibility !== "hidden" ? button : null;
}

it.each(["expanded", "compact"])(
  "shows the close button only while the %s tab is active",
  (mode) => {
    const [active, setActive] = createSignal(false);
    const onHide = vi.fn();
    render(() => (
      <ProjectTab
        project={project}
        active={active()}
        compact={mode === "compact"}
        onSelect={vi.fn()}
        onRemove={vi.fn()}
        onHide={onHide}
      />
    ));

    expect(shownCloseButton()).toBeNull();
    setActive(true);

    const closeButton = shownCloseButton();
    expect(closeButton).not.toBeNull();
    fireEvent.click(closeButton!);
    expect(onHide).toHaveBeenCalledOnce();

    setActive(false);
    expect(shownCloseButton()).toBeNull();
  },
);

it("selects an unselected tab from its sigil, its name or anywhere else on it", () => {
  const onSelect = vi.fn();
  const { container } = render(() => (
    <ProjectTab
      project={project}
      active={false}
      compact={false}
      onSelect={onSelect}
      onRemove={vi.fn()}
      onHide={vi.fn()}
    />
  ));

  fireEvent.click(screen.getByText("τ"));
  fireEvent.click(screen.getByText("raum"));
  fireEvent.click(container.querySelector("[data-project-slug]")!);
  expect(onSelect).toHaveBeenCalledTimes(3);
  // The sigil's color picker belongs to the selected tab.
  expect(screen.queryByText("Color")).not.toBeInTheDocument();
});

/** A session of the project waiting on the user, as the stores hold it. */
function waitOnUser(): void {
  setTerminals([
    {
      session_id: "waiting-1",
      project_slug: "raum",
      worktree_id: "/raum",
      kind: "claude-code",
      created_unix: 1,
    },
  ]);
  updateSessionState("waiting-1", "claude-code", "waiting");
  applyAgentStateToTerminal("waiting-1", "waiting");
}

afterEach(() => {
  __resetTerminalStoreForTests();
  __resetAgentStoreForTests();
});

it("marks an unselected tab whose project waits on the user, undimmed", () => {
  waitOnUser();
  render(() => (
    <ProjectTab
      project={project}
      active={false}
      compact={false}
      onSelect={vi.fn()}
      onRemove={vi.fn()}
      onHide={vi.fn()}
    />
  ));

  expect(screen.getByText("1")).toHaveClass("bg-warning");
  const name = screen.getByText("raum").closest("button")!;
  expect(name).toHaveClass("text-foreground");
  expect(name).not.toHaveClass("text-muted-foreground");
});

it("counts the waiting sessions on a compact tab too", () => {
  waitOnUser();
  render(() => (
    <ProjectTab
      project={project}
      active={false}
      compact={true}
      onSelect={vi.fn()}
      onRemove={vi.fn()}
      onHide={vi.fn()}
    />
  ));

  const mark = screen.getByTestId("needs-you-raum");
  expect(mark).toHaveTextContent("1");
  expect(mark).toHaveClass("bg-warning");
});
