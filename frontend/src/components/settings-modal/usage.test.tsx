import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: unknown) => invokeMock(cmd, args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
vi.mock("solid-sonner", () => ({
  toast: Object.assign(vi.fn(), { warning: vi.fn() }),
}));

import { UsageSection, parseBudgetInput } from "./usage";
import { UsageStrip } from "../sidebar/usage-strip";
import { __resetUsageStoreForTests } from "../../stores/usageStore";
import { harness, planWindow, report, totals } from "../../lib/usage.fixtures";
import { pickOption } from "../ui/select.testkit";

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetUsageStoreForTests();
  invokeMock.mockReset();
});

describe("parseBudgetInput", () => {
  it("parses tokens with k/m/b suffixes", () => {
    expect(parseBudgetInput("500m", "tokens")).toBe(500_000_000);
    expect(parseBudgetInput("1.5k", "tokens")).toBe(1_500);
    expect(parseBudgetInput("2B", "tokens")).toBe(2_000_000_000);
    expect(parseBudgetInput("1,000,000", "tokens")).toBe(1_000_000);
  });

  it("parses dollars to cents and refuses suffixes", () => {
    expect(parseBudgetInput("$20", "usd")).toBe(20);
    expect(parseBudgetInput("12.345", "usd")).toBe(12.35);
    expect(parseBudgetInput("5k", "usd")).toBeNull();
  });

  it("treats empty, zero and junk as 'no budget'", () => {
    expect(parseBudgetInput("", "usd")).toBeNull();
    expect(parseBudgetInput("0", "tokens")).toBeNull();
    expect(parseBudgetInput("-5", "usd")).toBeNull();
    expect(parseBudgetInput("lots", "tokens")).toBeNull();
  });
});

describe("<UsageSection>", () => {
  it("updates the app corner preview and sidebar, and persists the display settings", async () => {
    localStorage.setItem(
      "raum.usage.sidebar",
      JSON.stringify({ hidden: ["codex"], showResetTimes: true, period: "five-hour" }),
    );
    __resetUsageStoreForTests();
    const usage = report([
      harness("claude-code", {
        planWindows: [planWindow("7d", 42, { resetsAtMs: Date.now() + 60_000 })],
      }),
      harness("codex"),
      harness("opencode", { week: totals({ totalTokens: 7_000 }) }),
    ]);
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "usage_report" || cmd === "usage_refresh") return usage;
      return {};
    });

    render(() => (
      <>
        <aside aria-label="App sidebar">
          <UsageStrip />
        </aside>
        <UsageSection />
      </>
    ));
    const sidebar = within(screen.getByRole("complementary", { name: "App sidebar" }));
    const preview = within(screen.getByRole("figure", { name: "Bottom-left corner preview" }));
    const codex = screen.getByRole("checkbox", { name: "Codex" });

    await sidebar.findByTestId("usage-row-claude-code");
    expect(sidebar.queryByTestId("usage-row-codex")).toBeNull();
    expect(preview.queryByTestId("usage-row-codex")).toBeNull();
    expect(codex).not.toBeChecked();
    expect(sidebar.getByTestId("usage-row-claude-code")).toHaveTextContent("Resets at");
    expect(preview.getByTestId("usage-row-claude-code")).toHaveTextContent("Resets at");

    fireEvent.click(codex);
    fireEvent.click(screen.getByRole("checkbox", { name: "Show reset times" }));
    await pickOption(screen.getByRole("button", { name: /Activity period/ }), "last 7 days");
    expect(sidebar.getByTestId("usage-row-codex")).toBeInTheDocument();
    expect(preview.getByTestId("usage-row-codex")).toBeInTheDocument();
    expect(sidebar.getByTestId("usage-row-claude-code")).not.toHaveTextContent("Resets at");
    expect(preview.getByTestId("usage-row-claude-code")).not.toHaveTextContent("Resets at");
    expect(sidebar.getByTestId("usage-row-opencode")).toHaveTextContent("7.0k tok 7d");
    expect(preview.getByTestId("usage-row-opencode")).toHaveTextContent("248k tok 7d");
    expect(preview.queryByRole("button")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Refresh usage" }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("usage_refresh", expect.anything()),
    );

    for (const name of ["Claude", "Codex", "OpenCode"]) {
      fireEvent.click(screen.getByRole("checkbox", { name }));
    }
    expect(sidebar.queryByRole("region", { name: "Harness usage" })).toBeNull();
    expect(preview.queryByRole("region", { name: "Harness usage" })).toBeNull();

    cleanup();
    __resetUsageStoreForTests();
    render(() => <UsageSection />);
    expect(screen.getByRole("checkbox", { name: "Codex" })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Show reset times" })).not.toBeChecked();
    expect(screen.getByRole("button", { name: /Activity period/ })).toHaveTextContent(
      "last 7 days",
    );
  });

  it("loads [usage] and saves a budget without dropping other keys", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "config_get") {
        return {
          usage: {
            enabled: true,
            warn_percent: 75,
            codex: { daily_usd: 5 },
            prices: { "gpt-6.2-sol": { input: 2, output: 10 } },
          },
        };
      }
      if (cmd === "config_set_usage") return report([]);
      return null;
    });
    render(() => <UsageSection />);
    const fiveHourUsd = await screen.findByLabelText("claude Last 5 hours USD budget");
    await waitFor(() => expect(screen.getByLabelText("codex Today USD budget")).toHaveValue("5"));
    expect(screen.getByText(/gpt-6\.2-sol/)).toBeInTheDocument();

    fireEvent.change(fiveHourUsd, { target: { value: "20" } });
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("config_set_usage", expect.anything()),
    );
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "config_set_usage");
    expect(call).toBeDefined();
    const sent = (call![1] as { usage: Record<string, unknown> }).usage;
    expect(sent["claude-code"]).toEqual({ five_hour_usd: 20 });
    expect(sent.codex).toEqual({ daily_usd: 5 });
    expect(sent.warn_percent).toBe(75);
    expect(sent.prices).toEqual({ "gpt-6.2-sol": { input: 2, output: 10 } });
  });
});
