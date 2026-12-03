/**
 * The wizard introduces doppel before the first project, so the choice made
 * there holds before doppel ever looks at anything. doppel is opt-in: off
 * until the user switches it on there.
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

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetDoppelForTests();
  invoke.mockClear();
});

describe("<OnboardingWizard> doppel step", () => {
  it("comes after the prerequisites and before the first project", async () => {
    render(() => <OnboardingWizard onDone={() => {}} />);
    const next = () => screen.getByTestId("onboarding-next") as HTMLButtonElement;
    await fireEvent.click(next());
    await waitFor(() => expect(next().disabled).toBe(false));
    expect(screen.getByLabelText("Progress").children).toHaveLength(4);
    await fireEvent.click(next());
    expect(screen.getByTestId("onboarding-doppel").textContent).toContain("2. doppel");
    // Nothing to fill in: it can be passed straight on, and doppel stays off.
    expect(next().disabled).toBe(false);
    await fireEvent.click(next());
    expect(screen.getByText("3. First project")).toBeTruthy();
    expect(screen.queryByTestId("onboarding-doppel")).toBeNull();
    expect(called("doppel_set_enabled")).toEqual([]);
  });

  it("leaves doppel off and asleep until its switch turns it on", async () => {
    render(() => <OnboardingWizard onDone={() => {}} />);
    const next = () => screen.getByTestId("onboarding-next") as HTMLButtonElement;
    await fireEvent.click(next());
    await waitFor(() => expect(next().disabled).toBe(false));
    await fireEvent.click(next());
    const step = screen.getByTestId("onboarding-doppel");
    const face = () =>
      step.querySelector('[data-testid="doppel-figure"]')!.getAttribute("data-mood");
    const input = screen.getByRole("switch") as HTMLInputElement;
    expect(input.checked).toBe(false);
    expect(step.textContent).toContain("doppel is off");
    expect(face()).toBe("asleep");
    await fireEvent.click(input);
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }]);
    expect(step.textContent).toContain("doppel is on");
    expect(face()).toBe("idle");
  });
});
