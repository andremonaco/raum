/**
 * The onboarding step that introduces doppel: what it does, that it is a
 * preview, what it costs, a switch that turns it on (it is off until then),
 * and the setup of how much it does in each stage of the work. The first
 * time, the switch only opens the setup: doppel switches on with the
 * setup's confirmation, and Cancel leaves it off. Seeing it counts as the
 * intro.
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
import {
  DOPPEL_USAGE_DISCLAIMER,
  type DoppelLifecycle,
  __resetDoppelForTests,
  doppelIntroRead,
} from "../lib/doppel";
import type { DoppelSetupDraft } from "../lib/doppelPolicy";
import {
  type ContextFixture,
  doppelFakePreview,
  doppelSetupContextFixture as context,
} from "../lib/doppelSetup.testkit";

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
/** Lets a pending config read land. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
const face = () =>
  screen
    .getByTestId("onboarding-doppel")
    .querySelector('[data-testid="doppel-figure"]')!
    .getAttribute("data-mood");
const state = () => screen.getByTestId("onboarding-doppel-state").textContent;

const SAVED: DoppelLifecycle = {
  plan: "tell",
  build: "tell",
  review: "tell",
  test: "tell",
  release: "tell",
  deploy: "tell",
  operate: "tell",
  maintain: "handle",
};

/** A backend with the setup commands: `config_get` answers `cfg`, the setup
 *  starts from `saved`, and a reviewed draft saves. */
function backend(cfg: unknown, saved: ContextFixture = {}) {
  invoke.mockImplementation(async (cmd: unknown, args?: unknown) => {
    const draft = (args as { draft?: DoppelSetupDraft } | undefined)?.draft;
    if (cmd === "config_get") return cfg;
    if (cmd === "doppel_setup_context") return context(saved);
    if (cmd === "doppel_setup_preview") return doppelFakePreview(context(saved), draft!);
    if (cmd === "doppel_setup_apply") {
      const p = doppelFakePreview(context(saved), draft!);
      return { scope: p.scope, changes: p.changes, budget: p.budget, unchanged: p.unchanged };
    }
    return null;
  });
}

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

  it("is off by default; the first time, its switch only opens the setup", async () => {
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    const input = screen.getByRole("switch") as HTMLInputElement;
    expect(input.checked).toBe(false);
    expect(screen.getByText("doppel is off")).toBeTruthy();
    expect(face()).toBe("asleep");
    // Nothing is written until the user flips it, and nothing waits for the
    // config read: the switch opens the setup at once.
    expect(called("doppel_set_enabled")).toHaveLength(0);
    await fireEvent.click(input);
    // A draft: the setup decides, and doppel stays off and asleep until then.
    expect(input.checked).toBe(true);
    expect(state()).toBe("doppel switches on once you confirm the setup below");
    expect(face()).toBe("asleep");
    expect(screen.getByTestId("onboarding-doppel-setup")).toBeTruthy();
    expect(called("doppel_set_enabled")).toHaveLength(0);
    // Switching it off again drops the draft; nothing was written for it.
    await fireEvent.click(input);
    expect(state()).toBe("doppel is off");
    expect(screen.queryByTestId("onboarding-doppel-setup")).toBeNull();
    expect(called("doppel_set_enabled")).toHaveLength(0);
    expect(called("doppel_setup_apply")).toHaveLength(0);
  });

  it("switches doppel on and off directly once the setup ran", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "config_get" ? { doppel: { enabled: false, lifecycle: SAVED } } : null,
    );
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    await waitFor(() => expect(called("config_get")).toHaveLength(1));
    await settle();
    const input = screen.getByRole("switch") as HTMLInputElement;
    await fireEvent.click(input);
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }]);
    expect(input.checked).toBe(true);
    expect(state()).toBe("doppel is on");
    expect(face()).toBe("idle");
    await fireEvent.click(input);
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }, { enabled: false }]);
    expect(state()).toBe("doppel is off");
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
    expect(state()).toBe("doppel switches on once you confirm the setup below");
    // The setup is there before the config answers.
    expect(screen.getByTestId("onboarding-doppel-setup")).toBeTruthy();
    answer({ doppel: { enabled: false } });
    await settle();
    expect(state()).toBe("doppel switches on once you confirm the setup below");
    expect((screen.getByRole("switch") as HTMLInputElement).checked).toBe(true);
    expect(called("doppel_set_enabled")).toEqual([]);
  });

  it("turns the switch back when saving fails", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "config_get") return { doppel: { enabled: false, lifecycle: SAVED } };
      if (cmd === "doppel_set_enabled") throw "config.toml is read-only";
      return null;
    });
    render(() => <OnboardingDoppelStep heading="2. doppel" />);
    await waitFor(() => expect(called("config_get")).toHaveLength(1));
    await settle();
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
    /** A new owner flips the switch: the setup opens as a draft. */
    const on = async () => {
      backend(null);
      render(() => <OnboardingDoppelStep heading="2. doppel" />);
      await fireEvent.click(screen.getByRole("switch"));
      const setup = screen.getByTestId("onboarding-doppel-setup");
      await waitFor(() => expect(screen.getByTestId("doppel-lifecycle-review")).not.toBeDisabled());
      return setup;
    };
    const confirm = async () => {
      await fireEvent.click(screen.getByTestId("doppel-lifecycle-review"));
      const button = await screen.findByTestId("doppel-setup-confirm");
      await waitFor(() => expect(button).not.toBeDisabled());
      await fireEvent.click(button);
    };

    it("asks once doppel is switched on, each stage with Get it ready suggested", async () => {
      await on();
      expect(stages()).toEqual([
        "PlanGet it ready",
        "BuildGet it ready",
        "ReviewGet it ready",
        "TestGet it ready",
        "ReleaseGet it ready",
        "DeployTell me",
        "OperateGet it ready",
        "MaintainGet it ready",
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
      expect(called("doppel_setup_apply")).toHaveLength(0);
      expect(called("doppel_lifecycle_set")).toHaveLength(0);
    });

    it("shows what the developer would see, and switches on with the confirmed review", async () => {
      await on();
      await fireEvent.click(screen.getAllByTestId("doppel-lifecycle-stage")[1]!);
      expect(choices().map((c) => c.level)).toEqual(["tell", "prepare", "handle", "merge"]);
      const see = () => screen.getByText(/fix\/booking/).textContent ?? "";
      expect(see()).toContain("pushing it waits for you");
      await fireEvent.click(screen.getAllByTestId("doppel-lifecycle-level")[3]!);
      expect(see()).toContain("merged #54 once its checks passed");
      expect(stages()[1]).toBe("BuildMerge it");
      await fireEvent.click(screen.getAllByTestId("doppel-lifecycle-level")[0]!);
      expect(see()).toContain("stopped without testing");
      expect(stages()[1]).toBe("BuildTell me");
      expect(state()).toBe("doppel switches on once you confirm the setup below");

      await confirm();
      await waitFor(() => expect(state()).toBe("doppel is on"));
      expect(face()).toBe("idle");
      const [applied] = called("doppel_setup_apply") as { draft: DoppelSetupDraft }[];
      // The suggested starting point, the stage set here, and the switch.
      expect(applied!.draft).toEqual({
        scope: { kind: "global" },
        preset: "get_it_ready",
        stages: [{ stage: "build", to: { set: "tell" } }],
        enable: true,
      });
      // Switched on by the reviewed change, never by a separate write.
      expect(called("doppel_set_enabled")).toEqual([]);
      expect(called("doppel_lifecycle_set")).toEqual([]);
    });

    it("leaves doppel off and grants nothing on Cancel", async () => {
      await on();
      await fireEvent.click(screen.getByTestId("doppel-setup-cancel"));
      expect(state()).toBe("doppel is off");
      expect((screen.getByRole("switch") as HTMLInputElement).checked).toBe(false);
      expect(screen.queryByTestId("onboarding-doppel-setup")).toBeNull();
      expect(called("doppel_setup_preview")).toEqual([]);
      expect(called("doppel_setup_apply")).toEqual([]);
      expect(called("doppel_set_enabled")).toEqual([]);
    });

    it("starts from the levels already saved", async () => {
      backend({ doppel: { enabled: true, lifecycle: SAVED } }, { enabled: true, levels: SAVED });
      render(() => <OnboardingDoppelStep heading="2. doppel" />);
      await screen.findByTestId("onboarding-doppel-setup");
      await waitFor(() => expect(stages()[7]).toBe("MaintainHandle it"));
      expect(stages()[0]).toBe("PlanTell me");
      // Already on: nothing to cancel, and confirming switches nothing.
      expect(screen.queryByTestId("doppel-setup-cancel")).toBeNull();
    });

    it("offers merging only where a merge lands code", async () => {
      const all = Object.fromEntries(Object.keys(SAVED).map((s) => [s, "merge"]));
      backend(
        { doppel: { enabled: true, lifecycle: all } },
        { enabled: true, levels: all as DoppelLifecycle },
      );
      render(() => <OnboardingDoppelStep heading="2. doppel" />);
      await screen.findByTestId("onboarding-doppel-setup");
      await waitFor(() => expect(stages()[0]).toBe("PlanGet it ready"));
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
