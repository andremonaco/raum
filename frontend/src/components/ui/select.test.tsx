import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, expect, it, vi } from "vitest";

import { Select } from "./select";
import { pickOption } from "./select.testkit";

afterEach(cleanup);

const OPTIONS = [
  { value: "a", label: "Alpha" },
  { value: "b", label: "Beta", icon: () => <svg data-testid="beta-icon" /> },
  { value: "c", label: "Gamma", disabled: true },
] as const;

it("shows the selected option, with its icon, and reports another one picked", async () => {
  const onChange = vi.fn();
  const [value, setValue] = createSignal<"a" | "b" | "c">("b");
  render(() => (
    <Select
      aria-label="Letter"
      value={value()}
      options={OPTIONS}
      onChange={(next) => {
        onChange(next);
        setValue(next);
      }}
    />
  ));
  const trigger = screen.getByRole("button", { name: /Letter/ });
  expect(trigger).toHaveTextContent("Beta");
  expect(screen.getByTestId("beta-icon")).toBeInTheDocument();

  await pickOption(trigger, "Alpha");
  expect(onChange).toHaveBeenCalledExactlyOnceWith("a");
  expect(trigger).toHaveTextContent("Alpha");
  expect(screen.queryByRole("listbox")).toBeNull();
});

it("keeps its value when the selected option is picked again", async () => {
  const onChange = vi.fn();
  render(() => <Select aria-label="Letter" value="a" options={OPTIONS} onChange={onChange} />);
  const trigger = screen.getByRole("button", { name: /Letter/ });
  await pickOption(trigger, "Alpha");
  expect(onChange).not.toHaveBeenCalled();
  expect(trigger).toHaveTextContent("Alpha");
});

it("stays on the value it is given when a pick is not taken", async () => {
  render(() => <Select aria-label="Letter" value="a" options={OPTIONS} onChange={() => {}} />);
  const trigger = screen.getByRole("button", { name: /Letter/ });
  await pickOption(trigger, "Beta");
  expect(trigger).toHaveTextContent("Alpha");
});

it("shows the placeholder for a value that is no option, and does not open when disabled", () => {
  render(() => (
    <Select
      aria-label="Letter"
      value={"z" as "a"}
      placeholder="Default"
      disabled
      options={OPTIONS}
      onChange={() => {}}
    />
  ));
  const trigger = screen.getByRole("button", { name: /Letter/ });
  expect(trigger).toHaveTextContent("Default");
  fireEvent.keyDown(trigger, { key: "ArrowDown" });
  expect(screen.queryByRole("listbox")).toBeNull();
});
