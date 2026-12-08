import { cleanup, render, screen, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

/**
 * The native terminal library is required (`native/PLAN.md`, contract 9): the
 * app asks `native_grid_status` before it mounts a pane, and without the
 * library shows only the error screen.
 */

const h = vi.hoisted(() => ({
  status: null as unknown,
  /** Set to hold the status call open until the test answers it. */
  pending: null as null | { answer: (status: unknown) => void },
  invokes: [] as string[],
}));

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn(async (cmd: string) => {
    h.invokes.push(cmd);
    if (cmd === "native_grid_status") {
      if (h.pending) {
        const pending = h.pending;
        return new Promise((resolve) => (pending.answer = resolve));
      }
      if (h.status instanceof Error) throw h.status;
      return h.status;
    }
    // Everything else as without a Tauri host.
    throw new Error(`no Tauri host for ${cmd}`);
  }),
}));
vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn().mockResolvedValue(undefined),
  listen: vi.fn().mockResolvedValue(() => undefined),
}));

/** Importing the whole app afresh is slow while the rest of the suite runs
 *  in parallel: give these tests room. */
const SLOW = 30_000;
const WAIT = { timeout: 10_000 };

/** A fresh app module (the library status is asked once per page). */
async function renderApp(): Promise<void> {
  vi.resetModules();
  const { default: App } = await import("../app");
  render(() => <App />);
}

describe("the native library", () => {
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    h.invokes.length = 0;
    h.pending = null;
  });

  it(
    "shows the error screen with the reason, and mounts no pane, when it did not load",
    async () => {
      h.status = {
        loaded: false,
        reason: "libRaumTerm.dylib is missing at /Applications/raum.app/Contents/Frameworks.",
      };
      await renderApp();

      const alert = await screen.findByRole("alert", undefined, WAIT);
      expect(alert.textContent).toContain("Reinstall raum");
      expect(alert.textContent).toContain("keep running in tmux");
      expect(screen.getByTestId("native-library-error-reason").textContent).toBe(
        "libRaumTerm.dylib is missing at /Applications/raum.app/Contents/Frameworks.",
      );
      // Nothing of the app behind it: no top row, no grid.
      expect(screen.queryByRole("banner")).toBeNull();
      expect(document.querySelector("[data-dnd-root]")).toBeNull();
      expect(h.invokes).not.toContain("terminal_spawn");
      expect(h.invokes).not.toContain("terminal_reattach");
    },
    SLOW,
  );

  it(
    "says it could not check, and offers a reload, when the status cannot be read",
    async () => {
      h.status = new Error("command native_grid_status not found");
      await renderApp();

      const alert = await screen.findByRole("alert", undefined, WAIT);
      expect(alert.textContent).toContain("couldn't check");
      expect(alert.textContent).not.toContain("Reinstall");
      expect(screen.getByRole("button", { name: "Reload" })).toBeInTheDocument();
      expect(screen.getByTestId("native-library-error-reason").textContent).toBe(
        "command native_grid_status not found",
      );
    },
    SLOW,
  );

  it(
    "mounts nothing of the app while the status is pending, and says so if it never comes",
    async () => {
      h.pending = { answer: () => undefined };
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      await renderApp();
      await vi.advanceTimersByTimeAsync(100);

      expect(h.invokes).toContain("native_grid_status");
      expect(screen.queryByRole("banner")).toBeNull();
      expect(screen.queryByRole("alert")).toBeNull();
      expect(document.querySelector("[data-dnd-root]")).toBeNull();

      // `nativeGrid.ts` waits 5 s for the answer.
      await vi.advanceTimersByTimeAsync(5_000);
      expect(screen.getByRole("alert").textContent).toContain("couldn't check");

      // A late answer still counts.
      h.pending.answer({ loaded: true, reason: null });
      await vi.advanceTimersByTimeAsync(100);
      vi.useRealTimers();
      await waitFor(() => expect(screen.getByRole("banner")).toBeInTheDocument(), WAIT);
      expect(screen.queryByRole("alert")).toBeNull();
    },
    SLOW,
  );

  it(
    "shows the app and its grid once the library has loaded",
    async () => {
      h.status = { loaded: true, reason: null };
      await renderApp();

      await waitFor(() => expect(document.querySelector("[data-dnd-root]")).not.toBeNull(), WAIT);
      expect(screen.getByRole("banner")).toBeInTheDocument();
      expect(screen.queryByRole("alert")).toBeNull();
    },
    SLOW,
  );
});
