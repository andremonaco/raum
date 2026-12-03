/**
 * The onboarding step that introduces doppel: what it does, that it is a
 * preview, what it costs, that what acts waits for a click, and a switch
 * that turns it on (it is off until then). Seeing it counts as the intro.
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

import { OnboardingDoppelStep } from "./onboarding-doppel-step";
import { DOPPEL_USAGE_DISCLAIMER, __resetDoppelForTests, doppelIntroRead } from "../lib/doppel";

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
/** Lets a pending config read land. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
const face = () =>
  screen
    .getByTestId("onboarding-doppel")
    .querySelector('[data-testid="doppel-figure"]')!
    .getAttribute("data-mood");

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetDoppelForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
});

describe("<OnboardingDoppelStep>", () => {
  it("says what it is, that it is a preview, what it costs and what waits for a click", () => {
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    const step = screen.getByTestId("onboarding-doppel");
    expect(step.textContent).toContain("2. doppel");
    expect(screen.getByTestId("doppel-preview").textContent).toBe("Preview");
    expect(step.textContent).toContain("keeps a short list of what nobody is handling");
    expect(step.textContent).toContain("It is a preview");
    // What it costs: a small model, a budget it paces itself in, only while raum is open.
    // No run caps are quoted any more.
    const costs = screen.getByTestId("onboarding-doppel-costs");
    const items = [...costs.querySelectorAll("li")].map((li) => li.textContent ?? "");
    expect(items).toHaveLength(3);
    expect(items[0]).toContain("small model");
    expect(items[0]).toContain("plan or API credit");
    expect(items[1]).toContain("budget in Settings → doppel");
    expect(items[1]).toContain("paces itself");
    expect(items[2]).toBe("It only runs while raum is open.");
    expect(costs.textContent).not.toMatch(/At most|background looks/);
    // That nobody knows yet how much it uses comes before the list.
    const disclaimer = screen.getByTestId("doppel-disclaimer");
    expect(disclaimer.textContent).toBe(DOPPEL_USAGE_DISCLAIMER);
    expect(
      disclaimer.compareDocumentPosition(costs) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(step.textContent).toContain("Anything that acts waits for your click");
    // It learns to ask once instead of every time.
    expect(step.textContent).toContain("it asks once whether to do that on its own");
    expect(step.textContent).toContain("It is off until you switch it on");
    // Seeing this is the introduction; the chat does not repeat it.
    expect(doppelIntroRead()).toBe(true);
  });

  it("is off by default, and its switch turns doppel on and wakes the face", async () => {
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    const input = screen.getByRole("switch") as HTMLInputElement;
    expect(input.checked).toBe(false);
    expect(screen.getByText("doppel is off")).toBeTruthy();
    expect(face()).toBe("asleep");
    // Nothing is written until the user flips it.
    await waitFor(() => expect(called("config_get")).toHaveLength(1));
    expect(called("doppel_set_enabled")).toHaveLength(0);
    await fireEvent.click(input);
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }]);
    expect(input.checked).toBe(true);
    expect(screen.getByText("doppel is on")).toBeTruthy();
    expect(face()).toBe("idle");
    await fireEvent.click(input);
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }, { enabled: false }]);
    expect(screen.getByText("doppel is off")).toBeTruthy();
    expect(face()).toBe("asleep");
  });

  it("stays off when the config says nothing about doppel", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "config_get" ? { onboarded: false } : null,
    );
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    await waitFor(() => expect(called("config_get")).toHaveLength(1));
    await settle();
    expect((screen.getByRole("switch") as HTMLInputElement).checked).toBe(false);
    expect(screen.getByText("doppel is off")).toBeTruthy();
  });

  it("shows the state the config already has", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "config_get" ? { doppel: { enabled: true } } : null,
    );
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    await waitFor(() => expect(screen.getByText("doppel is on")).toBeTruthy());
    expect((screen.getByRole("switch") as HTMLInputElement).checked).toBe(true);
    expect(face()).toBe("idle");
    expect(called("doppel_set_enabled")).toHaveLength(0);
  });

  it("keeps the user's choice when the config answers late", async () => {
    let answer: (cfg: unknown) => void = () => {};
    invoke.mockImplementation((cmd: unknown) =>
      cmd === "config_get" ? new Promise((resolve) => (answer = resolve)) : Promise.resolve(null),
    );
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    await fireEvent.click(screen.getByRole("switch"));
    expect(screen.getByText("doppel is on")).toBeTruthy();
    answer({ doppel: { enabled: false } });
    await settle();
    expect(screen.getByText("doppel is on")).toBeTruthy();
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }]);
  });

  it("turns the switch back when saving fails", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_set_enabled") throw "config.toml is read-only";
      return null;
    });
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    await fireEvent.click(screen.getByRole("switch"));
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }]);
    await waitFor(() => expect(screen.getByText("doppel is off")).toBeTruthy());
    expect(face()).toBe("asleep");
  });
});
