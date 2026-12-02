import { fireEvent, render, screen } from "@solidjs/testing-library";
import { expect, it, vi } from "vitest";

import { ProjectDiffBar } from "./project-status";

vi.mock("../stores/worktreeStore", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../stores/worktreeStore")>()),
  worktreesByProject: () => ({ raum: [{ path: "/main" }, { path: "/feature" }] }),
  worktreeStatusByPath: () => ({
    "/main": { insertions: 80, deletions: 40 },
    "/feature": { insertions: 9, deletions: 7 },
  }),
}));

it("keeps the project diff bar on hover and shows counts in the tooltip", async () => {
  const { container } = render(() => <ProjectDiffBar projectSlug="raum" />);
  const trigger = container.querySelector(".diff-bar")!;
  fireEvent.pointerEnter(trigger);

  const tooltip = await screen.findByRole("tooltip");
  expect(tooltip).toHaveAccessibleName(
    "Uncommitted changes in all worktrees: 89 added, 47 removed",
  );
  const summary = tooltip.querySelector('span[aria-hidden="true"]');
  expect(summary).toHaveTextContent(/^\+89 −47$/);
  expect(summary?.querySelector("svg")).toBeInTheDocument();
  expect(trigger).not.toHaveClass("diff-bar-reveal");
  expect(trigger.querySelectorAll(".diff-bar-track > i")).toHaveLength(2);
  expect(trigger).not.toHaveTextContent(/[+−]\d/);
});
