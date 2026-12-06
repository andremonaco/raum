/**
 * Toaster wrapper around `solid-sonner`.
 *
 * Styling maps Sonner's class hooks onto the project's CSS variables so
 * toasts inherit whatever theme `themeController` has applied to
 * `document.documentElement` (bg-popover / text-foreground / border-border).
 * Sonner ships its own `styles.css` — imported here once so callers just
 * render `<Toaster />`.
 *
 * A press anywhere outside the toasts closes them (`lib/toastPress.ts`).
 */

import { onCleanup, onMount, type Component } from "solid-js";
import { Toaster as SonnerToaster, useSonner, type ToasterProps } from "solid-sonner";
import { installToastPressElsewhere } from "../../lib/toastPress";

import "solid-sonner/styles.css";

export const Toaster: Component<ToasterProps> = (props) => {
  const sonner = useSonner();
  onMount(() => onCleanup(installToastPressElsewhere(sonner.toasts)));
  return (
    <SonnerToaster
      theme="system"
      position="top-right"
      closeButton
      // No focus hotkey: sonner defaults to Alt+T, which would pull focus
      // out of a terminal pane mid-typing.
      hotkey={[]}
      duration={8_000}
      visibleToasts={4}
      toastOptions={{
        classNames: {
          toast: "!bg-popover !text-foreground !border-border !shadow-lg !rounded-xl",
          title: "!text-foreground !font-medium",
          description: "!text-foreground-subtle",
          actionButton: "!bg-foreground !text-background hover:!opacity-90 !rounded-md",
          closeButton: "!bg-popover !text-foreground-subtle hover:!text-foreground !border-border",
        },
      }}
      {...props}
    />
  );
};
