/**
 * The app's one dropdown for picking a value. Never use a native `<select>`:
 * its menu is drawn by the system and matches nothing else in the app.
 *
 * The trigger is a `settings-control`, the list is the same floating surface
 * as the menus (`dropdown-menu.tsx`). An option may carry an icon, shown in
 * the list and in the trigger.
 */

import type { JSX } from "solid-js";
import { Show } from "solid-js";
import { Select as SelectPrimitive } from "@kobalte/core/select";

import { cx } from "~/lib/cva";

export interface SelectOption<T extends string = string> {
  value: T;
  label: string;
  /** Drawn before the label; keep it monochrome (`currentColor`). */
  icon?: () => JSX.Element;
  disabled?: boolean;
}

export interface SelectProps<T extends string> {
  value: T | undefined;
  options: readonly SelectOption<T>[];
  onChange: (value: T) => void;
  /** Shown while `value` matches no option. */
  placeholder?: string;
  disabled?: boolean;
  id?: string;
  "aria-label"?: string;
  "data-testid"?: string;
  /** Classes for the trigger, e.g. a width. */
  class?: string;
}

const ChevronGlyph = () => (
  <svg
    viewBox="0 0 12 12"
    class="size-3 shrink-0 text-foreground-subtle"
    fill="none"
    stroke="currentColor"
    stroke-width="1.6"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="m3 4.5 3 3 3-3" />
  </svg>
);

const CheckGlyph = () => (
  <svg
    viewBox="0 0 12 12"
    class="size-3 shrink-0"
    fill="none"
    stroke="currentColor"
    stroke-width="1.6"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="m2.5 6.5 2.5 2.5 4.5-5.5" />
  </svg>
);

const ICON_SLOT =
  "flex size-3.5 shrink-0 items-center justify-center text-foreground-subtle [&_svg]:size-3.5";

export function Select<T extends string>(props: SelectProps<T>): JSX.Element {
  const selected = () => props.options.find((option) => option.value === props.value);
  return (
    <SelectPrimitive<SelectOption<T>>
      options={[...props.options]}
      optionValue="value"
      optionTextValue="label"
      optionDisabled="disabled"
      value={selected() ?? null}
      onChange={(option) => {
        // Picking the selected option again clears it in Kobalte; a select
        // here always keeps its value.
        if (option && option.value !== props.value) props.onChange(option.value);
      }}
      disallowEmptySelection
      disabled={props.disabled}
      placeholder={props.placeholder}
      gutter={4}
      // Like the menus. Inside a dialog it also keeps the list reachable: a
      // dialog hides everything outside itself from assistive technology,
      // and only a modal list un-hides itself.
      modal
      itemComponent={(item) => (
        <SelectPrimitive.Item
          item={item.item}
          class={cx(
            "relative flex cursor-default items-center gap-2 rounded-md px-2 py-1.5 text-[13px] outline-hidden select-none",
            "data-[highlighted]:bg-hover data-[highlighted]:text-foreground",
            "data-[disabled]:pointer-events-none data-[disabled]:opacity-45",
            "transition-colors duration-[var(--motion-fast)] ease-[var(--motion-ease)]",
          )}
        >
          <Show when={item.item.rawValue.icon}>
            {(icon) => <span class={ICON_SLOT}>{icon()()}</span>}
          </Show>
          <SelectPrimitive.ItemLabel class="min-w-0 flex-1 truncate">
            {item.item.rawValue.label}
          </SelectPrimitive.ItemLabel>
          <span class="flex size-3 shrink-0 items-center justify-center text-foreground">
            <SelectPrimitive.ItemIndicator>
              <CheckGlyph />
            </SelectPrimitive.ItemIndicator>
          </span>
        </SelectPrimitive.Item>
      )}
    >
      <SelectPrimitive.Trigger
        id={props.id}
        aria-label={props["aria-label"]}
        data-testid={props["data-testid"]}
        data-slot="select-trigger"
        class={cx(
          "settings-control inline-flex max-w-full cursor-default items-center gap-2 text-left",
          props.class,
        )}
      >
        <Show when={selected()?.icon}>{(icon) => <span class={ICON_SLOT}>{icon()()}</span>}</Show>
        <SelectPrimitive.Value<
          SelectOption<T>
        > class="min-w-0 flex-1 truncate data-[placeholder-shown]:text-muted-foreground">
          {(state) => state.selectedOption()?.label}
        </SelectPrimitive.Value>
        <SelectPrimitive.Icon class="flex shrink-0 items-center">
          <ChevronGlyph />
        </SelectPrimitive.Icon>
      </SelectPrimitive.Trigger>
      <SelectPrimitive.Portal>
        <SelectPrimitive.Content
          data-slot="select-content"
          class={cx(
            "ui-sans bg-popover text-popover-foreground floating-surface z-50 max-h-72 min-w-(--kb-popper-anchor-width) origin-(--kb-select-content-transform-origin) overflow-y-auto rounded-xl border border-border-subtle p-1 outline-none",
            "data-[expanded]:animate-in data-[closed]:animate-out data-[closed]:fade-out-0 data-[expanded]:fade-in-0 data-[closed]:zoom-out-95 data-[expanded]:zoom-in-95",
          )}
        >
          <SelectPrimitive.Listbox class="outline-none" />
        </SelectPrimitive.Content>
      </SelectPrimitive.Portal>
    </SelectPrimitive>
  );
}
