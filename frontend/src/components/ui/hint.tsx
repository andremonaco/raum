import type { JSX } from "solid-js";

import { Tooltip, TooltipContent, TooltipPortal, TooltipTrigger } from "./tooltip";

/**
 * Wraps a small, wordless mark (a status square, a bar, a count) in a tooltip
 * that says what it means. The trigger is a `span`, so a hint may sit inside a
 * button; for an element that is itself a button, use `Tooltip` directly.
 */
export const Hint = (props: {
  label: JSX.Element;
  class?: string;
  children: JSX.Element;
}): JSX.Element => (
  <Tooltip>
    <TooltipTrigger as="span" class={props.class}>
      {props.children}
    </TooltipTrigger>
    <TooltipPortal>
      <TooltipContent>{props.label}</TooltipContent>
    </TooltipPortal>
  </Tooltip>
);
