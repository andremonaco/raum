import { fireEvent, render, screen } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { expect, it, vi } from "vitest";

import type { ProjectListItem } from "../stores/projectStore";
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
