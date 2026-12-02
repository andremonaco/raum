import { fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => undefined),
}));

import { WorktreeSetupSection } from "./worktree-setup-section";
import type { WorktreeSetupStatus } from "../lib/worktreeSetup";

const SCRIPT_PATH = "/cfg/projects/demo/worktree-setup.sh";

function status(overrides: Partial<WorktreeSetupStatus>): WorktreeSetupStatus {
  return {
    state: "none",
    script: null,
    scriptPath: SCRIPT_PATH,
    harness: null,
    message: null,
    ownHook: null,
    needsSetup: [],
    ...overrides,
  };
}

function renderSection(handlers: { onApproved?: (hook: string) => void } = {}) {
  return render(() => (
    <WorktreeSetupSection
      slug="demo"
      open={true}
      onApproved={handlers.onApproved ?? (() => undefined)}
    />
  ));
}

describe("<WorktreeSetupSection>", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  it("names what hydration leaves out and offers an agent", async () => {
    mockInvoke.mockResolvedValue(status({ needsSetup: [".venv", "api/.venv"] }));
    renderSection();

    const section = await screen.findByTestId("worktree-setup");
    await waitFor(() => expect(section.textContent).toContain(".venv, api/.venv"));

    fireEvent.click(screen.getByText("Have an agent write it"));
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("worktree_setup_generate", { slug: "demo" }),
    );
  });

  it("shows the active script an agent wrote", async () => {
    mockInvoke.mockResolvedValue(
      status({ state: "active", script: "#!/bin/sh\nuv sync --frozen\n" }),
    );
    renderSection();

    fireEvent.click(await screen.findByText("View script"));
    const script = await screen.findByTestId("worktree-setup-script");
    expect(script).toBeVisible();
    expect(script.textContent).toContain("uv sync --frozen");
    expect(screen.getByTestId("worktree-setup").textContent).toContain(
      "Runs after each new worktree",
    );
    // Nothing to approve: it is already in use.
    expect(screen.queryByText("Approve")).toBeNull();
  });

  it("keeps a rewrite as a proposal until it is approved", async () => {
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "worktree_setup_approve") return Promise.resolve(SCRIPT_PATH);
      return Promise.resolve(
        status({ state: "proposed", script: "#!/bin/sh\nuv sync --frozen\n" }),
      );
    });
    const onApproved = vi.fn();
    renderSection({ onApproved });

    const script = await screen.findByTestId("worktree-setup-script");
    expect(script.textContent).toContain("uv sync --frozen");
    expect(mockInvoke).not.toHaveBeenCalledWith("worktree_setup_approve", expect.anything());

    fireEvent.click(screen.getByText("Approve"));
    // The dialog's Post-create field has to follow, or saving it would undo the approval.
    await waitFor(() => expect(onApproved).toHaveBeenCalledWith(SCRIPT_PATH));
  });

  it("says who is writing while an agent runs", async () => {
    mockInvoke.mockResolvedValue(status({ state: "running", harness: "Codex" }));
    renderSection();

    const section = await screen.findByTestId("worktree-setup");
    await waitFor(() => expect(section.textContent).toContain("Codex is reading the project"));
    expect(screen.queryByText("Approve")).toBeNull();
  });

  it("shows why a run failed and lets the user retry", async () => {
    mockInvoke.mockResolvedValue(
      status({
        state: "failed",
        message:
          "Codex finished without a script. Transcript: /cfg/projects/demo/worktree-setup.log",
      }),
    );
    renderSection();

    const section = await screen.findByTestId("worktree-setup");
    await waitFor(() => expect(section.textContent).toContain("finished without a script"));
    expect(screen.getByText("Try again")).toBeTruthy();
    const transcript = screen.getByText(/worktree-setup.log/);
    expect(transcript).not.toBeVisible();
    fireEvent.click(screen.getByText("View details"));
    expect(transcript).toBeVisible();
  });
});
