/**
 * Keeps sonner's idea of a toast's height in step with its content.
 *
 * sonner measures a toast when it mounts and again only when its `title` or
 * `description` option changes. A toast whose content changes by itself (an
 * agent's request arriving or being answered) keeps the old measurement, and
 * sonner applies it as a fixed height while the stack is unfolded on hover:
 * the toast then grows or is cut off under the pointer.
 *
 * sonner calls a `description` function inside the effect that measures, so
 * a signal read there makes it measure again. {@link followToastHeight} hands
 * out such a function, which renders nothing, and bumps the signal whenever
 * the observed content changes size.
 */

import { createSignal, onCleanup } from "solid-js";

/** `toast()` options that go with {@link ToastHeight.remeasure}: the
 *  description it occupies must take no room. */
export const HEIGHT_FOLLOWING_CLASSES = { description: "hidden" } as const;

export interface ToastHeight {
  /** Pass as the toast's `description`. */
  remeasure: () => null;
  /** `ref` for the toast's content root. */
  observe: (el: HTMLElement) => void;
}

export function followToastHeight(): ToastHeight {
  const [changed, setChanged] = createSignal(undefined, { equals: false });
  return {
    remeasure: () => {
      changed();
      return null;
    },
    observe: (el) => {
      const observer = new ResizeObserver(() => {
        // sonner also builds a copy of the content it never shows.
        if (el.isConnected) setChanged();
      });
      observer.observe(el);
      onCleanup(() => observer.disconnect());
    },
  };
}
