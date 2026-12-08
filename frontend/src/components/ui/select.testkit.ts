/** Test helper for `ui/select.tsx`: open a select and pick an option. */

import { fireEvent, screen, within } from "@solidjs/testing-library";

/** Opens the select behind `trigger` and picks the option named `label`. */
export async function pickOption(trigger: HTMLElement, label: string | RegExp): Promise<void> {
  fireEvent.keyDown(trigger, { key: "ArrowDown" });
  const listbox = await screen.findByRole("listbox");
  fireEvent.click(within(listbox).getByRole("option", { name: label }));
}

/** The option labels of the select behind `trigger`, in order; closes it again. */
export async function optionLabels(trigger: HTMLElement): Promise<string[]> {
  fireEvent.keyDown(trigger, { key: "ArrowDown" });
  const listbox = await screen.findByRole("listbox");
  const labels = within(listbox)
    .getAllByRole("option")
    .map((option) => option.textContent ?? "");
  fireEvent.keyDown(listbox, { key: "Escape" });
  return labels;
}
