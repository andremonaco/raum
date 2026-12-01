/**
 * General settings modal for raum.
 *
 * One sheet, two columns:
 *   - Left  — section nav on a slightly quieter tint of the same surface
 *   - Right — the active section as a page: large title, one-line
 *             description, then its groups at reading width
 *
 * Sections:
 *   - Appearance    — theme picker
 *   - Projects      — top-bar tab behaviour (auto-hide inactive projects)
 *   - Terminals     — terminal/harness lifecycle (auto-dock inactive terminals)
 *   - Notifications — OS permission + when-to-notify toggles + sound
 *   - Harnesses     — per-harness extra CLI flags appended at spawn time
 *   - Worktrees     — worktree path-pattern preset + custom editor
 *   - Pull requests — the review gate and who reviews
 *   - Usage         — per-harness usage budgets + warn threshold
 *   - Updates       — in-app updater + release-channel hooks
 */

import { Component, For, createEffect, createSignal, on } from "solid-js";
import { Dialog as DialogPrimitive } from "@kobalte/core/dialog";

import { cx } from "~/lib/cva";

import { Scrollable } from "../ui/scrollable";

import { AppearanceSection } from "./appearance";
import { HarnessesSection } from "./harnesses";
import { NotificationsSection } from "./notifications";
import { ProjectsSection } from "./projects";
import { PullRequestsSection } from "./pull-requests";
import { SECTIONS } from "./nav";
import { TerminalsSection } from "./terminals";
import type { SectionId } from "./types";
import { UpdatesSection } from "./updates";
import { UsageSection } from "./usage";
import { WorktreesSection } from "./worktrees";

// ---------------------------------------------------------------------------
// Section router
// ---------------------------------------------------------------------------

/**
 * All sections are always mounted while the modal is open and toggled via
 * `hidden`. Mounting either section the first time involves a non-trivial
 * amount of JSX (4 harness cards, multiple `<Show>` blocks, text inputs) and
 * an IPC round-trip — doing that work on every tab click made switching feel
 * laggy. Paying it once on modal open keeps subsequent tab switches at the
 * cost of a CSS class flip.
 */
const SectionContent: Component<{ section: SectionId; open: boolean }> = (props) => {
  return (
    <>
      <div class={cx(props.section === "appearance" ? "" : "hidden")}>
        <AppearanceSection />
      </div>
      <div class={cx(props.section === "projects" ? "" : "hidden")}>
        <ProjectsSection />
      </div>
      <div class={cx(props.section === "terminals" ? "" : "hidden")}>
        <TerminalsSection />
      </div>
      <div class={cx(props.section === "notifications" ? "" : "hidden")}>
        <NotificationsSection active={props.section === "notifications"} open={props.open} />
      </div>
      <div class={cx(props.section === "harnesses" ? "" : "hidden")}>
        <HarnessesSection active={props.section === "harnesses"} />
      </div>
      <div class={cx(props.section === "worktrees" ? "" : "hidden")}>
        <WorktreesSection active={props.section === "worktrees"} />
      </div>
      <div class={cx(props.section === "pull-requests" ? "" : "hidden")}>
        <PullRequestsSection />
      </div>
      <div class={cx(props.section === "usage" ? "" : "hidden")}>
        <UsageSection />
      </div>
      <div class={cx(props.section === "updates" ? "" : "hidden")}>
        <UpdatesSection />
      </div>
    </>
  );
};

// ---------------------------------------------------------------------------
// Settings modal
// ---------------------------------------------------------------------------

export interface SettingsModalProps {
  open: boolean;
  /** Section to jump to when the modal opens. When omitted, the last-viewed
   *  section is kept (the plain gear / Cmd+, path). */
  initialSection?: SectionId;
  onClose: () => void;
}

export const SettingsModal: Component<SettingsModalProps> = (props) => {
  const [activeSection, setActiveSection] = createSignal<SectionId>("appearance");

  // Jump to a requested section on open (e.g. a deep link to Updates). Tracks
  // both `open` and `initialSection` so a deep link also navigates when the
  // modal is *already* open (e.g. the update toast's "Install…" clicked while
  // Settings is showing another tab). Only acts when a section is provided, so
  // a plain open keeps the last tab.
  createEffect(
    on(
      () => [props.open, props.initialSection] as const,
      ([open, section]) => {
        if (open && section) setActiveSection(section);
      },
    ),
  );

  const activePage = () => SECTIONS.find((s) => s.id === activeSection());

  return (
    <DialogPrimitive open={props.open} onOpenChange={(o) => !o && props.onClose()}>
      <DialogPrimitive.Portal>
        {/* Overlay */}
        <DialogPrimitive.Overlay class="data-[expanded]:animate-in data-[closed]:animate-out data-[closed]:fade-out-0 data-[expanded]:fade-in-0 fixed inset-0 z-50 bg-scrim-strong" />

        {/* Modal shell — one sheet. The nav is a quieter column of the same
            surface; the page sits beside it at reading width. No card inside
            a card: hierarchy comes from type and spacing, not nested borders. */}
        <DialogPrimitive.Content class="floating-surface data-[expanded]:animate-in data-[closed]:animate-out data-[closed]:fade-out-0 data-[expanded]:fade-in-0 data-[closed]:zoom-out-95 data-[expanded]:zoom-in-95 fixed top-[50%] left-[50%] z-50 flex h-[min(760px,calc(100vh-3rem))] w-[min(1040px,calc(100vw-3rem))] translate-x-[-50%] translate-y-[-50%] overflow-hidden rounded-2xl border border-[var(--pane-border-focus)] bg-terminal-bg duration-200 focus:outline-none">
          {/* Left nav */}
          <div class="flex w-60 shrink-0 flex-col border-r border-border-subtle bg-canvas/60">
            <DialogPrimitive.Title class="px-6 pt-7 pb-5 text-[15px] font-semibold tracking-tight text-foreground">
              Settings
            </DialogPrimitive.Title>
            <Scrollable class="min-h-0 flex-1 px-3 pb-3">
              <nav class="flex flex-col gap-0.5">
                <For each={SECTIONS}>
                  {(section) => (
                    <button
                      type="button"
                      aria-current={activeSection() === section.id ? "page" : undefined}
                      class={cx(
                        "flex h-9 w-full items-center gap-3 rounded-lg px-3 text-[13px] transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                        activeSection() === section.id
                          ? "bg-selected font-medium text-foreground"
                          : "text-muted-foreground hover:bg-hover hover:text-foreground",
                      )}
                      onClick={() => setActiveSection(section.id)}
                    >
                      {section.icon()}
                      {section.label}
                    </button>
                  )}
                </For>
              </nav>
            </Scrollable>
          </div>

          {/* Page */}
          <div class="relative flex min-w-0 flex-1 flex-col">
            <DialogPrimitive.CloseButton
              class="absolute top-5 right-5 z-10 rounded-lg p-2 text-muted-foreground transition-colors hover:bg-hover hover:text-foreground focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              aria-label="Close settings"
            >
              <svg
                xmlns="http://www.w3.org/2000/svg"
                class="size-4"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="1.75"
                stroke-linecap="round"
                stroke-linejoin="round"
              >
                <path d="M18 6L6 18M6 6l12 12" />
              </svg>
            </DialogPrimitive.CloseButton>

            <Scrollable class="min-h-0 flex-1">
              <div class="mx-auto w-full max-w-[680px] px-10 pt-10 pb-12">
                <header class="mb-9 pr-10">
                  <h2 class="text-[22px] leading-tight font-semibold tracking-tight text-foreground">
                    {activePage()?.label}
                  </h2>
                  <p class="mt-2 text-[13px] leading-relaxed text-muted-foreground">
                    {activePage()?.description}
                  </p>
                </header>
                <SectionContent section={activeSection()} open={props.open} />
              </div>
            </Scrollable>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive>
  );
};

export default SettingsModal;
