/**
 * The onboarding step that introduces doppel: what it does, that it is a
 * preview, what it costs, a switch that turns it on (it is off until then),
 * and once on, the one-time setup of how much it does in each stage of the
 * work. Seeing it counts as the intro.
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
  it("says what it is, that it is a preview and what it costs", () => {
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    const step = screen.getByTestId("onboarding-doppel");
    expect(step.textContent).toContain("2. doppel");
    expect(screen.getByTestId("doppel-preview").textContent).toBe("Preview");
    expect(step.textContent).toContain("takes work off your hands while you work");
    expect(step.textContent).toContain("only what it cannot settle reaches you");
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
    expect(step.textContent).toContain("It is off until you switch it on");
    // The setup waits for the switch.
    expect(screen.queryByTestId("onboarding-doppel-setup")).toBeNull();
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

  describe("the setup", () => {
    const stages = () =>
      screen.getAllByTestId("doppel-lifecycle-stage").map((b) => b.textContent ?? "");
    const choices = () =>
      screen.getAllByTestId("doppel-lifecycle-level").map((b) => ({
        level: b.getAttribute("data-level"),
        checked: b.getAttribute("aria-checked") === "true",
      }));
    const on = async () => {
      render(() => <OnboardingDoppelStep heading="2. doppel" />);
      await waitFor(() => expect(called("config_get")).toHaveLength(1));
      await fireEvent.click(screen.getByRole("switch"));
      return screen.findByTestId("onboarding-doppel-setup");
    };

    it("asks once doppel is on, each stage of the work with what is suggested", async () => {
      await on();
      expect(stages()).toEqual([
        "PlanGet it ready",
        "BuildHandle it",
        "ReviewGet it ready",
        "TestHandle it",
        "ReleaseGet it ready",
        "DeployTell me",
        "OperateGet it ready",
        "MaintainMerge it",
      ]);
      // Requests are other people's words: at most prepared.
      expect(choices()).toEqual([
        { level: "tell", checked: false },
        { level: "prepare", checked: true },
      ]);
      expect(screen.getByTestId("doppel-lifecycle-never").textContent).toContain(
        "Answering anyone in your name",
      );
      expect(screen.getByTestId("doppel-lifecycle").textContent).toContain(
        "Change it any time in the chat",
      );
      // Nothing is saved by passing the screen.
      expect(called("doppel_lifecycle_set")).toHaveLength(0);
    });

    it("shows what the developer would see at the level they pick, and saves on a click", async () => {
      await on();
      await fireEvent.click(screen.getAllByTestId("doppel-lifecycle-stage")[1]!);
      expect(choices().map((c) => c.level)).toEqual(["tell", "prepare", "handle", "merge"]);
      const see = () => screen.getByText(/fix\/booking/).textContent ?? "";
      expect(see()).toContain("yours to merge");
      await fireEvent.click(screen.getAllByTestId("doppel-lifecycle-level")[3]!);
      expect(see()).toContain("merged #54 once its checks passed");
      expect(stages()[1]).toBe("BuildMerge it");
      await fireEvent.click(screen.getAllByTestId("doppel-lifecycle-level")[0]!);
      expect(see()).toContain("stopped without testing");
      expect(stages()[1]).toBe("BuildTell me");
      await fireEvent.click(screen.getByTestId("doppel-lifecycle-save"));
      await waitFor(() => expect(called("doppel_lifecycle_set")).toHaveLength(1));
      expect(called("doppel_lifecycle_set")[0]).toEqual({
        levels: {
          plan: "prepare",
          build: "tell",
          review: "prepare",
          test: "handle",
          release: "prepare",
          deploy: "tell",
          operate: "prepare",
          maintain: "merge",
        },
      });
      expect(screen.getByTestId("doppel-lifecycle-save").textContent).toBe("Saved");
    });

    it("starts from the levels already saved", async () => {
      invoke.mockImplementation(async (cmd: unknown) =>
        cmd === "config_get"
          ? {
              doppel: {
                enabled: true,
                lifecycle: {
                  plan: "tell",
                  build: "tell",
                  review: "tell",
                  test: "tell",
                  release: "tell",
                  deploy: "tell",
                  operate: "tell",
                  maintain: "handle",
                },
              },
            }
          : null,
      );
      render(() => <OnboardingDoppelStep heading="2. doppel" />);
      await screen.findByTestId("onboarding-doppel-setup");
      expect(stages()[0]).toBe("PlanTell me");
      expect(stages()[7]).toBe("MaintainHandle it");
    });

    it("offers merging only where a merge lands code", async () => {
      invoke.mockImplementation(async (cmd: unknown) =>
        cmd === "config_get"
          ? {
              doppel: {
                enabled: true,
                lifecycle: {
                  plan: "merge",
                  build: "merge",
                  review: "merge",
                  test: "merge",
                  release: "merge",
                  deploy: "merge",
                  operate: "merge",
                  maintain: "merge",
                },
              },
            }
          : null,
      );
      render(() => <OnboardingDoppelStep heading="2. doppel" />);
      await screen.findByTestId("onboarding-doppel-setup");
      expect(stages()).toEqual([
        "PlanGet it ready",
        "BuildMerge it",
        "ReviewGet it ready",
        "TestMerge it",
        "ReleaseHandle it",
        "DeployGet it ready",
        "OperateHandle it",
        "MaintainMerge it",
      ]);
      await fireEvent.click(screen.getAllByTestId("doppel-lifecycle-stage")[4]!);
      expect(choices().map((c) => c.level)).toEqual(["tell", "prepare", "handle"]);
    });

    it("walks the stages with Next", async () => {
      await on();
      await fireEvent.click(screen.getByTestId("doppel-lifecycle-next"));
      expect(screen.getByTestId("doppel-lifecycle-next").textContent).toBe("Next: Review");
      const selected = screen
        .getAllByTestId("doppel-lifecycle-stage")
        .findIndex((b) => b.getAttribute("aria-selected") === "true");
      expect(selected).toBe(1);
    });
  });
});
