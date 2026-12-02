import { splitProps, type ComponentProps } from "solid-js";

import markInk from "../../assets/raum-mark-ink.png";
import markPearl from "../../assets/raum-mark-pearl.png";

/**
 * Raum logo — square with three rays fanning from the top-left corner,
 * tilted +10°. It is the app icon's 3D mark without the tile: black lacquer
 * on light themes, white on dark ones (`scripts/icon/build.sh` renders both).
 *
 * The box sized by `class` holds the mark's top face; the render carries a
 * 20% margin for the leaning body and its shadow, which overflow the box.
 */
export const RaumLogo = (props: ComponentProps<"span">) => {
  const [local, rest] = splitProps(props, ["class"]);
  const img = "pointer-events-none absolute -inset-[20%] size-[140%] max-w-none select-none";
  return (
    <span class={`relative inline-block ${local.class ?? ""}`} aria-hidden="true" {...rest}>
      <img src={markInk} alt="" draggable={false} class={`${img} dark:hidden`} />
      <img src={markPearl} alt="" draggable={false} class={`${img} hidden dark:block`} />
    </span>
  );
};

/**
 * The flat mark, in the current text colour: the same glyph at the app icon's
 * proportions, without the 3D body. For chrome that sits among line icons (the
 * top row), where the render reads as a foreign object.
 */
export const RaumMark = (props: ComponentProps<"svg">) => (
  <svg
    xmlns="http://www.w3.org/2000/svg"
    viewBox="0 0 100 100"
    fill="none"
    stroke="currentColor"
    stroke-width="12"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
    {...props}
  >
    <g transform="translate(50 50) rotate(10) scale(0.8) translate(-50 -50) translate(100 0) scale(-1 1)">
      <rect x="6" y="6" width="88" height="88" />
      <line x1="94" y1="6" x2="6" y2="50" />
      <line x1="94" y1="6" x2="6" y2="94" />
      <line x1="94" y1="6" x2="50" y2="94" />
    </g>
  </svg>
);
