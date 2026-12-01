/**
 * The wizard introduces Doppel before the first project, so the choice made
 * there holds before Doppel ever looks at anything.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

const tool = (name: string) => ({
  name,
  found: true,
  version: "9.9",
  meets_minimum: true,
  minimum: "1.0",
  raw: null,
});
const invoke = vi.fn(async (cmd: unknown, ..._args: unknown[]): Promise<unknown> => {
  if (cmd === "prereqs_check") return { tmux: tool("tmux"), git: tool("git") };
  if (cmd === "harnesses_check") return { harnesses: [] };
  if (cmd === "os_info") return { family: "macos", linuxId: null, linuxIdLike: [] };
  return null;
});
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: unknown, ...a: unknown[]) => invoke(cmd, ...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(async () => null) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => undefined) }));

import { OnboardingWizard } from "./onboarding-wizard";
import { __resetDoppelForTests } from "../lib/doppel";

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetDoppelForTests();
});

describe("<OnboardingWizard> Doppel step", () => {
  it("comes after the prerequisites and before the first project", async () => {
    render(() => <OnboardingWizard onDone={() => {}} />);
    const next = () => screen.getByTestId("onboarding-next") as HTMLButtonElement;
    await fireEvent.click(next());
    await waitFor(() => expect(next().disabled).toBe(false));
    expect(screen.getByLabelText("Progress").children).toHaveLength(4);
    await fireEvent.click(next());
    expect(screen.getByTestId("onboarding-doppel").textContent).toContain("2. Doppel");
    // Nothing to fill in: it can be passed straight on.
    expect(next().disabled).toBe(false);
    await fireEvent.click(next());
    expect(screen.getByText("3. First project")).toBeTruthy();
    expect(screen.queryByTestId("onboarding-doppel")).toBeNull();
  });
});
