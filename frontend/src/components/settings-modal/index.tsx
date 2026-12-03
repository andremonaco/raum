/**
 * General settings modal for raum.
 *
 * A settings window with a section rail and an independently scrolling page.
 */

import { Component, For, Show, createEffect, createSignal, on } from "solid-js";
import { Dialog as DialogPrimitive } from "@kobalte/core/dialog";

import { cx } from "~/lib/cva";
import { DoppelFigure } from "../doppel-figure";
import { Select } from "../ui/select";

import { AppearanceSection } from "./appearance";
import { DoppelSection } from "./doppel";
import { HarnessesSection } from "./harnesses";
import { NotificationsSection } from "./notifications";
import { ProjectsSection } from "./projects";
import { PullRequestsSection } from "./pull-requests";
import { SECTIONS, SECTION_GROUPS } from "./nav";
import { SettingsCloseIcon } from "./shared";
import { TerminalsSection } from "./terminals";
import type { SectionId } from "./types";
import { UpdatesSection } from "./updates";
import { UsageSection } from "./usage";
import { WorktreesSection } from "./worktrees";

// ---------------------------------------------------------------------------
// Section router
// ---------------------------------------------------------------------------

/**
 * Most sections are mounted while the modal is open and toggled via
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
      <Show when={props.open && props.section === "doppel"}>
        <DoppelSection />
      </Show>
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
  /** Opens the keyboard shortcuts, which have their own window. */
  onOpenShortcuts?: () => void;
}

export const SettingsModal: Component<SettingsModalProps> = (props) => {
  const [activeSection, setActiveSection] = createSignal<SectionId>("appearance");
  let pageScroll: HTMLDivElement | undefined;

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
  createEffect(
    on(activeSection, () => {
      if (pageScroll) pageScroll.scrollTop = 0;
    }),
  );

  return (
    <DialogPrimitive open={props.open} onOpenChange={(o) => !o && props.onClose()}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay class="data-[expanded]:animate-in data-[closed]:animate-out data-[closed]:fade-out-0 data-[expanded]:fade-in-0 fixed inset-0 z-50 bg-scrim-strong" />

        <DialogPrimitive.Content class="settings-window floating-surface data-[expanded]:animate-in data-[closed]:animate-out data-[closed]:fade-out-0 data-[expanded]:fade-in-0 data-[closed]:zoom-out-95 data-[expanded]:zoom-in-95 fixed top-1/2 left-1/2 z-50 flex h-[min(730px,calc(100dvh-24px))] w-[min(1010px,calc(100vw-24px))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden border duration-150">
          <div class="settings-header">
            <svg
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.75"
              stroke-linecap="round"
              class="size-4 text-muted-foreground"
              aria-hidden="true"
            >
              <path d="M4 6h3m4 0h9M4 12h10m4 0h2M4 18h5m4 0h7M8 3v6m8 0v6m-5 0v6" />
            </svg>
            <DialogPrimitive.Title class="settings-header-title">Settings</DialogPrimitive.Title>
            <Show when={props.onOpenShortcuts}>
              {(open) => (
                <button
                  type="button"
                  class="focus-ring ml-auto rounded-md px-2 py-1 text-xs text-muted-foreground hover:bg-hover hover:text-foreground"
                  data-testid="settings-shortcuts"
                  onClick={() => open()()}
                >
                  Keyboard shortcuts
                </button>
              )}
            </Show>
            <DialogPrimitive.CloseButton
              classList={{ "ml-auto": !props.onOpenShortcuts }}
              class="focus-ring grid size-7 place-items-center rounded-md text-muted-foreground hover:bg-hover hover:text-foreground"
              aria-label="Close settings"
            >
              <SettingsCloseIcon />
            </DialogPrimitive.CloseButton>
          </div>

          <div class="settings-compact-nav shrink-0 border-b border-border-subtle px-4 py-2">
            <Select
              aria-label="Settings section"
              class="w-full"
              value={activeSection()}
              options={SECTIONS.map((section) => ({ value: section.id, label: section.label }))}
              onChange={setActiveSection}
            />
          </div>

          <div class="flex min-h-0 flex-1">
            <nav
              aria-label="Settings sections"
              class="settings-rail flex flex-col gap-4 overflow-y-auto p-2.5 py-4"
            >
              <For each={SECTION_GROUPS}>
                {(group) => (
                  <div class="flex flex-col gap-0.5">
                    <p class="settings-nav-label">{group.label}</p>
                    <For each={group.items}>
                      {(section) => (
                        <button
                          type="button"
                          aria-current={activeSection() === section.id ? "page" : undefined}
                          class="settings-nav-item focus-ring"
                          onClick={() => setActiveSection(section.id)}
                        >
                          {section.icon()}
                          {section.label}
                        </button>
                      )}
                    </For>
                  </div>
                )}
              </For>
            </nav>

            <div
              ref={(node) => (pageScroll = node)}
              class="settings-scroll min-w-0 flex-1 overflow-y-auto"
            >
              <div class="settings-page">
                <header class="mb-5">
                  <Show
                    when={activeSection() === "doppel"}
                    fallback={<h2 class="settings-page-title">{activePage()?.label}</h2>}
                  >
                    {/* doppel's page is headed by its face, not its name. */}
                    <h2 class="settings-page-title" aria-label="doppel">
                      <DoppelFigure class="size-10 text-foreground" mood="idle" greet="perk" />
                    </h2>
                  </Show>
                  <p class="settings-description mt-1.5">{activePage()?.description}</p>
                </header>
                <SectionContent section={activeSection()} open={props.open} />
              </div>
            </div>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive>
  );
};

export default SettingsModal;
