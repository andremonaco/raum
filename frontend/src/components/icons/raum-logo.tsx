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
