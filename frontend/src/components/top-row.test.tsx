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

    expect(screen.queryByTestId("hide-project-raum")).not.toBeInTheDocument();
    setActive(true);

    const closeButton = screen.getByRole("button", { name: "Hide raum" });
    expect(closeButton).toBeVisible();
    fireEvent.click(closeButton);
    expect(onHide).toHaveBeenCalledOnce();

    setActive(false);
    expect(screen.queryByTestId("hide-project-raum")).not.toBeInTheDocument();
  },
);
