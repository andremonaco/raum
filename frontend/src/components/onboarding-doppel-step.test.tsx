/**
 * The onboarding step that introduces Doppel: what it does, that it is a
 * preview, what it costs (as configured), that what acts waits for a click,
 * and a switch that really turns it off. Seeing it counts as the intro.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => undefined) }));

import {
  DOPPEL_DEFAULT_FACTS,
  OnboardingDoppelStep,
  doppelOnboardingFacts,
} from "./onboarding-doppel-step";
import { __resetDoppelForTests, doppelIntroRead } from "../lib/doppel";

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetDoppelForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
});

describe("doppelOnboardingFacts", () => {
  it("quotes the configured caps, else the shipped defaults", () => {
    expect(doppelOnboardingFacts(undefined)).toEqual(DOPPEL_DEFAULT_FACTS);
    expect(DOPPEL_DEFAULT_FACTS).toEqual({
      enabled: true,
      dailyRunCap: 96,
      dailyScoutCap: 12,
      dailyStrongCap: 6,
      planCeilingPercent: 85,
    });
    expect(doppelOnboardingFacts({ enabled: false, daily_run_cap: 40 })).toMatchObject({
      enabled: false,
      dailyRunCap: 40,
      dailyScoutCap: 12,
    });
  });
});

describe("<OnboardingDoppelStep>", () => {
  it("says what it is, that it is a preview, what it costs and what waits for a click", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "config_get" ? { onboarded: false, doppel: { daily_run_cap: 40 } } : null,
    );
    render(() => <OnboardingDoppelStep heading="2. Doppel" />);
    const step = screen.getByTestId("onboarding-doppel");
    expect(step.textContent).toContain("2. Doppel");
    expect(screen.getByTestId("doppel-preview").textContent).toBe("Preview");
    expect(step.textContent).toContain("keeps a short list of what nobody is handling");
    expect(step.textContent).toContain("It is a preview");
    await waitFor(() =>
      expect(screen.getByTestId("onboarding-doppel-costs").textContent).toContain(
        "At most 40 background looks a day across all projects, 12 dependency lookups a day, and 6 investigations",
      ),
    );
    expect(step.textContent).toContain("holds back once 85% of your plan is used");
    expect(step.textContent).toContain("Anything that acts waits for your click");
    // Seeing this is the introduction; the popover does not repeat it.
    expect(doppelIntroRead()).toBe(true);
  });

  it("is on by default, and its switch turns Doppel off and the face to sleep", async () => {
    render(() => <OnboardingDoppelStep heading="2. Doppel" />);
    const input = screen.getByRole("switch") as HTMLInputElement;
    expect(input.checked).toBe(true);
    expect(screen.getByText("Doppel is on")).toBeTruthy();
    const face = () =>
      screen
        .getByTestId("onboarding-doppel")
        .querySelector('[data-testid="doppel-figure"]')!
        .getAttribute("data-mood");
    expect(face()).toBe("idle");
    await fireEvent.click(input);
    expect(called("doppel_set_enabled")).toEqual([{ enabled: false }]);
    expect(screen.getByText("Doppel is off")).toBeTruthy();
    expect(face()).toBe("asleep");
    await fireEvent.click(input);
    expect(called("doppel_set_enabled")).toEqual([{ enabled: false }, { enabled: true }]);
  });

  it("shows the state the config already has", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "config_get" ? { doppel: { enabled: false } } : null,
    );
    render(() => <OnboardingDoppelStep heading="2. Doppel" />);
    await waitFor(() => expect(screen.getByText("Doppel is off")).toBeTruthy());
    expect(called("doppel_set_enabled")).toHaveLength(0);
  });
});
