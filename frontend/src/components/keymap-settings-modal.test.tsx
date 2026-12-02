import { fireEvent, render, screen } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { expect, it, vi } from "vitest";

import { KeymapProvider } from "../lib/keymapContext";
import { KeymapSettingsModal } from "./keymap-settings-modal";

it("cancels shortcut capture before dismissing the dialog on Escape", () => {
  const bindings = [
    { action: "spawn-shell", description: "Open a shell", accelerator: "CmdOrCtrl+T" },
  ];
  const [open, setOpen] = createSignal(true);
  const close = vi.fn(() => setOpen(false));

  render(() => (
    <KeymapProvider initial={bindings} initialDefaults={bindings}>
      <KeymapSettingsModal open={open()} onClose={close} />
    </KeymapProvider>
  ));

  const edit = screen.getByRole("button", { name: "Edit" });
  edit.focus();
  fireEvent.click(edit);
  expect(screen.getByText(/Press any keys/)).toBeVisible();
  expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();
  fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });

  expect(screen.getByRole("button", { name: "Edit" })).toBeVisible();
  fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
  expect(close).toHaveBeenCalledOnce();
});
