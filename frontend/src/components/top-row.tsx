/**
 * §8 — Top row navigation.
 *
 * Layout (left → right):
 *   [sidebar toggle] [raum brand] [companion] [project tabs · stack of those
 *   that do not fit · +]                [settings · shortcuts] [spawn harness]
 *
 * A project tab is its sigil and name, plus counts of the sessions that need
 * the user; each count explains itself on hover. It is the same width
 * selected or not: nothing shows on the selected tab only.
 * Search has no field here — ⌘F opens the spotlight with its own input.
 */

import {
  Component,
  For,
  Show,
  batch,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
} from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { toast } from "solid-sonner";
import {
  activeProjectSlug,
  projectBySlug,
  refreshProjects,
  reopenProject,
  setProjectHidden,
  subscribeProjectEvents,
  upsertProject,
  type ProjectListItem,
} from "../stores/projectStore";
import { otherProjects, visibleProjects } from "../stores/projectVisibility";
import { fitsRoom, recentProjects, setTabRoom, stackedProjects } from "../stores/projectRecents";
import { clearPendingAddProject, openProjectFromCli, pendingAddProjectPath } from "../lib/cliOpen";
import { markStart } from "../lib/perf";
import {
  refreshAgents,
  setAdapters,
  subscribeAgentEvents,
  type AgentListItem,
} from "../stores/agentStore";
import {
  harnessCountsForProject,
  refreshTerminals,
  seedLastPromptsFromAgents,
  setTerminals,
  subscribeTerminalEvents,
  unreadCompletedForProject,
  type TerminalListItem,
} from "../stores/terminalStore";
import { subscribePaneActivity } from "../stores/runtimeLayoutStore";
import { subscribeSessionRelocation } from "../lib/sessionRelocation";
import { startTerminalAutoDock } from "../stores/terminalAutoDock";
import { subscribeReviewLinkEvents } from "../stores/reviewLinkStore";
import { waitingByBlockedLongest } from "../stores/agentStore";
import { broadcastActive, broadcastMemberIds, toggleBroadcast } from "../lib/broadcastStore";
import { useKeymap } from "../lib/keymapContext";
import { PROJECT_COLOR_PALETTE } from "../lib/projectColors";
import { PROJECT_SIGIL_PALETTE, SIGIL_RESET, deriveSigilFromSlug } from "../lib/projectSigils";
import { toggleSidebarHidden } from "../lib/sidebarVisibility";
import { doppelSpaceOpen } from "../lib/doppelSpace";
import { AddProjectModal } from "./add-project-modal";
import { Doppel } from "./doppel";
import { KeymapSettingsModal } from "./keymap-settings-modal";
import { SettingsModal } from "./settings-modal";
import type { SectionId } from "./settings-modal/types";
import { runUpdateCheck, type OpenSettingsDetail } from "../lib/updateNotifier";
import { Button } from "./ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogPortal,
  DialogTitle,
} from "./ui/dialog";
import { Popover, PopoverContent, PopoverPortal, PopoverTrigger } from "./ui/popover";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "./ui/dropdown-menu";
import { CloseGlyph } from "./terminal-grid/glyphs";
import { Hint } from "./ui/hint";
import { Scrollable } from "./ui/scrollable";
import { Tooltip, TooltipContent, TooltipPortal, TooltipTrigger } from "./ui/tooltip";
import { HARNESS_ICONS, PlusIcon, RaumLogo } from "./icons";
import {
  subscribeWorktreeBranchEvents,
  subscribeWorktreeStatusEvents,
} from "../stores/worktreeStore";
import { NEEDS_YOU_MARK } from "../lib/needsYou";
import { windowPointer } from "../lib/panePlacement";
import { resolveSpawnWorktree } from "../lib/resolveSpawnWorktree";
import {
  activateView,
  crossProjectViewMode,
  setCrossProjectViewMode,
  type CrossProjectViewMode,
} from "../lib/viewActivation";
import { ProjectSettingsDialog } from "./project-settings-dialog";

// Internal value kept as "needs-input" so the keymap wiring (§8.5) and the
// grid-side consumer don't have to rename. UI surfaces the label "Waiting".
export type TopRowFilter = "active" | "needs-input" | "recent";

const [selectedFilter, setSelectedFilter] = createSignal<TopRowFilter>("recent");
export { selectedFilter, setSelectedFilter };

/**
 * Cross-project "spotlight" view. When non-null, raum paints only the panes
 * matching this mode (awaiting / completed / working) across every project and
 * each pane's header glows with its owning project's color. `null` = normal
 * single-project grid. Mutually exclusive with `selectedFilter`, which stays
 * project-scoped.
 *
 * The signal itself lives in `lib/viewActivation.ts` so the shared activation
 * batch can clear it without a component → lib import cycle; it is re-exported
 * here because every consumer already imports it from this module.
 */
export { crossProjectViewMode, setCrossProjectViewMode, type CrossProjectViewMode };

/** Drive a terminal-launch (`raum <dir>`) open and reconcile the surrounding
 *  view: when an existing project is focused, leave any cross-project view and
 *  reset the filter (mirroring a manual tab click); surface a toast on error. */
async function handleCliOpen(path: string): Promise<void> {
  const result = await openProjectFromCli(path);
  if (result === "focused") {
    setSelectedFilter("active");
    setCrossProjectViewMode(null);
  } else if (result === "error") {
    toast.error("Couldn't open directory", { description: path });
  }
}

type SpawnKind = "shell" | "claude-code" | "codex" | "opencode";
interface SpawnDef {
  kind: SpawnKind;
  label: string;
  action: string;
}
const SPAWN_DEFS: SpawnDef[] = [
  { kind: "shell", label: "Shell", action: "spawn-shell" },
  { kind: "claude-code", label: "Claude", action: "spawn-claude-code" },
  { kind: "codex", label: "Codex", action: "spawn-codex" },
  { kind: "opencode", label: "OpenCode", action: "spawn-opencode" },
];

function prettifyAccel(accel: string | undefined): string {
  if (!accel) return "";
  return accel
    .replace(/CmdOrCtrl/g, "⌘")
    .replace(/Cmd/g, "⌘")
    .replace(/Ctrl/g, "⌃")
    .replace(/Shift/g, "⇧")
    .replace(/Alt/g, "⌥")
    .replace(/Option/g, "⌥")
    .replace(/\+/g, "");
}

// ---- Project tab -----------------------------------------------------------

// The parts of a full tab that give it its width, shared with
// `ProjectTabSizer` so the measured width is the drawn one.
const TAB_SIGIL_CLASS =
  "ml-1 inline-flex h-5 select-none items-center self-center rounded-[4px] pl-1.5 pr-1 font-mono text-[13px] leading-none tabular-nums";
const TAB_NAME_CLASS = "mr-0.5 flex h-5 items-center self-center rounded-[4px] pl-1 pr-1.5 text-xs";
const TAB_COUNTS_CLASS = "flex items-center gap-2 pr-1";
const TAB_COUNT_CLASS =
  "rounded-[4px] px-1 font-mono text-[10px] font-semibold leading-4 tabular-nums";
const TAB_CLOSE_CLASS = "mr-1 flex shrink-0 items-center self-center rounded-sm p-0.5";

// Widths the row adds around its tabs, matching the nav's classes: the gap
// between its items (`gap-0.5`), a compact tab (`w-7`), and the stack
// button's margin (`ml-1`) and its width with three sigils and a two-digit
// count, the least room it is given.
const TAB_GAP = 2;
const COMPACT_TAB_WIDTH = 28;
const STACK_MARGIN = 4;
const STACK_MIN_WIDTH = 78;

interface ProjectTabProps {
  project: ProjectListItem;
  active: boolean;
  compact: boolean;
  onSelect: () => void;
  onRemove: () => void;
  /** Non-destructive shelve — drops the tab from the bar; sessions keep
   *  running and the project moves to the "+" → "Other projects" list. */
  onHide: () => void;
}

export const ProjectTab: Component<ProjectTabProps> = (props) => {
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [swatchOpen, setSwatchOpen] = createSignal(false);
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  const [hexInput, setHexInput] = createSignal("");

  // Per-project attention counts driving the tab's two count badges (one
  // corner mark in compact mode). `waiting` mirrors the cross-project "needs
  // input" counter; `unreadCompleted` mirrors the pane-level green
  // unread-completed chrome — both clear automatically as the user focuses
  // panes inside the project.
  const waitingForProject = createMemo(() => harnessCountsForProject(props.project.slug).waiting);
  const unreadCompletedForProj = createMemo(() => unreadCompletedForProject(props.project.slug));
  const attentionTooltip = () => {
    const parts: string[] = [];
    const w = waitingForProject();
    const c = unreadCompletedForProj();
    if (w > 0) parts.push(`${w} need${w === 1 ? "s" : ""} input`);
    if (c > 0) parts.push(`${c} completed (unread)`);
    return parts.join(" · ");
  };

  // Persist a new color. The popover stays open so the user can keep
  // tweaking (mirrors the sigil picker behaviour below).
  async function pickColor(hex: string) {
    try {
      const updated = await invoke<ProjectListItem>("project_update", {
        update: { slug: props.project.slug, color: hex },
      });
      upsertProject(updated);
    } catch (e) {
      console.warn("project_update color failed", e);
    }
  }

  // Persist a new sigil; pass `SIGIL_RESET` ("") to clear back to the
  // slug-derived value. The popover stays open so the user can keep tweaking.
  async function pickSigil(glyph: string) {
    try {
      const updated = await invoke<ProjectListItem>("project_update", {
        update: { slug: props.project.slug, sigil: glyph },
      });
      upsertProject(updated);
    } catch (e) {
      console.warn("project_update sigil failed", e);
    }
  }

  return (
    <div
      class="group relative flex h-7 items-stretch rounded-md transition-colors duration-150"
      classList={{
        // The selected tab: the fill plus a neutral hairline, so it stands
        // out on themes where `--selected` alone is a faint tint.
        "bg-selected ring-1 ring-inset ring-border-strong": props.active,
        "hover:bg-selected/40": !props.active,
      }}
      data-project-slug={props.project.slug}
      // One container, like a browser tab: a click anywhere on a tab that is
      // not selected selects it. Its parts act on their own (color, settings)
      // only once it is selected.
      onClick={() => {
        if (!props.active) props.onSelect();
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        setMenuOpen(true);
      }}
    >
      <Show
        when={props.compact}
        fallback={
          <>
            {/* The color swatch owns its own Popover for quick color changes.
                Clicking the tab text itself (when active) opens the full settings
                dialog with color, hydration, and in-repo toggle. On the
                selected tab each is its own chip and tints under the pointer,
                like the pull-request numbers, so it shows what a click lands
                on; on any other tab both just select it (the container's
                click), and the tab hovers as one. */}
            <Popover
              open={swatchOpen()}
              onOpenChange={(open) => setSwatchOpen(open && props.active)}
            >
              <PopoverTrigger
                as="button"
                type="button"
                class={`${TAB_SIGIL_CLASS} transition-[opacity,background-color] duration-150`}
                classList={{
                  "opacity-100 hover:bg-hover": props.active,
                  // A tab that needs the user is not dimmed with the rest.
                  "opacity-100": !props.active && waitingForProject() > 0,
                  "opacity-60 group-hover:opacity-100": !props.active && waitingForProject() === 0,
                }}
                style={{ color: props.project.color }}
                aria-label={`Project sigil ${props.project.sigil} — click to edit color and sigil`}
              >
                {props.project.sigil}
              </PopoverTrigger>
              <PopoverPortal>
                <PopoverContent class="w-60 p-2">
                  <div class="mb-1 text-[10px] uppercase tracking-wider text-muted-foreground">
                    Color
                  </div>
                  <div class="flex flex-wrap gap-1">
                    <For each={PROJECT_COLOR_PALETTE}>
                      {(hex) => (
                        <button
                          type="button"
                          class="h-5 w-5 rounded border border-border"
                          style={{ background: hex }}
                          onClick={() => void pickColor(hex)}
                          aria-label={`Pick ${hex}`}
                        />
                      )}
                    </For>
                  </div>
                  <label class="mt-2 flex items-center gap-1 text-[10px] text-muted-foreground">
                    <span>Hex</span>
                    <input
                      type="text"
                      class="flex-1 rounded border border-input bg-background px-1 py-0.5 font-mono text-foreground"
                      placeholder="#aabbcc"
                      value={hexInput()}
                      onInput={(e) => setHexInput(e.currentTarget.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          const v = e.currentTarget.value.trim();
                          if (/^#[0-9a-fA-F]{3,8}$/.test(v)) {
                            void pickColor(v);
                          }
                        }
                      }}
                    />
                  </label>

                  <div class="mt-3 border-t border-border pt-2">
                    <div class="mb-1 text-[10px] uppercase tracking-wider text-muted-foreground">
                      Sigil
                    </div>
                    <div class="grid grid-cols-8 gap-px">
                      <For each={PROJECT_SIGIL_PALETTE}>
                        {(g) => (
                          <button
                            type="button"
                            class="inline-flex h-5 w-5 items-center justify-center rounded font-mono text-xs leading-none hover:bg-muted"
                            classList={{
                              "bg-muted ring-1 ring-border": g === props.project.sigil,
                            }}
                            style={{ color: props.project.color }}
                            onClick={() => void pickSigil(g)}
                            aria-label={`Pick sigil ${g}`}
                          >
                            {g}
                          </button>
                        )}
                      </For>
                    </div>
                    <button
                      type="button"
                      class="mt-1 text-[10px] text-muted-foreground hover:text-foreground"
                      onClick={() => void pickSigil(SIGIL_RESET)}
                    >
                      ↻ Reset to derived ({deriveSigilFromSlug(props.project.slug)})
                    </button>
                  </div>
                </PopoverContent>
              </PopoverPortal>
            </Popover>

            <button
              type="button"
              class={`${TAB_NAME_CLASS} transition-colors duration-150`}
              classList={{
                "text-foreground font-medium hover:bg-hover": props.active,
                "text-foreground": !props.active && waitingForProject() > 0,
                "text-muted-foreground group-hover:text-foreground":
                  !props.active && waitingForProject() === 0,
              }}
              onClick={() => {
                if (props.active) setSettingsOpen(true);
              }}
            >
              <span class="truncate">{props.project.name || props.project.slug}</span>
            </button>

            {/* Counts of the sessions that need the user, each explained by
                its tooltip. Siblings of the name button, not children. */}
            <span class={TAB_COUNTS_CLASS}>
              <Show when={waitingForProject() > 0}>
                <Hint
                  label={`${waitingForProject()} session${waitingForProject() === 1 ? " is" : "s are"} waiting for your input`}
                  class={`${TAB_COUNT_CLASS} ${NEEDS_YOU_MARK}`}
                >
                  {waitingForProject()}
                </Hint>
              </Show>
              <Show when={unreadCompletedForProj() > 0}>
                <Hint
                  label={`${unreadCompletedForProj()} session${unreadCompletedForProj() === 1 ? " has" : "s have"} finished and not been looked at yet`}
                  class={`${TAB_COUNT_CLASS} bg-success/15 text-success`}
                >
                  {unreadCompletedForProj()}
                </Hint>
              </Show>
            </span>

            {/* Shelve the project in "Other projects" while its sessions keep
                running. Always in the layout, so selecting a tab does not
                resize it; shown, and clickable, on the selected tab only. */}
            <button
              type="button"
              aria-label={`Hide ${props.project.name || props.project.slug}`}
              data-testid={`hide-project-${props.project.slug}`}
              class={`${TAB_CLOSE_CLASS} text-muted-foreground hover:bg-hover hover:text-foreground`}
              style={{ visibility: props.active ? "visible" : "hidden" }}
              onClick={(e) => {
                e.stopPropagation();
                props.onHide();
              }}
            >
              <CloseGlyph />
            </button>
          </>
        }
      >
        {/* Compact mode — icon-only with tooltip */}
        <Tooltip>
          <TooltipTrigger
            as="button"
            type="button"
            class="relative inline-flex h-7 w-7 select-none items-center justify-center rounded-md font-mono text-[13px] leading-none tabular-nums transition-opacity"
            classList={{
              "opacity-100": props.active || waitingForProject() > 0,
              "opacity-60 group-hover:opacity-100": !props.active && waitingForProject() === 0,
            }}
            style={{ color: props.project.color }}
            aria-label={props.project.name || props.project.slug}
            onClick={() => {
              if (props.active) setSettingsOpen(true);
            }}
          >
            {props.project.sigil}
            {/* Waiting takes precedence — it represents a harness blocked on
                the user, so it carries its count, as on a full tab; unread
                completed is the gentler nudge, a dot. One mark at a time so
                the sigil stays legible. */}
            <Show
              when={waitingForProject() > 0}
              fallback={
                <Show when={unreadCompletedForProj() > 0}>
                  <span
                    aria-hidden="true"
                    class="pointer-events-none absolute right-0.5 h-1.5 w-1.5 rounded-[2px] bg-success"
                    classList={{ "bottom-0.5": props.active, "top-0.5": !props.active }}
                  />
                </Show>
              }
            >
              <span
                aria-hidden="true"
                data-testid={`needs-you-${props.project.slug}`}
                class={`pointer-events-none absolute right-0 min-w-3 rounded-[3px] px-0.5 text-center font-mono text-[9px] font-semibold leading-3 tabular-nums ${NEEDS_YOU_MARK}`}
                classList={{ "bottom-0": props.active, "top-0": !props.active }}
              >
                {waitingForProject()}
              </span>
            </Show>
          </TooltipTrigger>
          <TooltipPortal>
            <TooltipContent>
              {props.project.name || props.project.slug}
              <Show when={attentionTooltip()}>
                <span class="ml-1 opacity-70">· {attentionTooltip()}</span>
              </Show>
            </TooltipContent>
          </TooltipPortal>
        </Tooltip>
      </Show>

      {/* The close button occupies the upper corner on compact tabs. The
          selected tab keeps its attention dot in the lower corner. */}
      <Show when={props.compact && props.active}>
        <button
          type="button"
          aria-label={`Hide ${props.project.name || props.project.slug}`}
          data-testid={`hide-project-${props.project.slug}`}
          class="absolute right-0 top-0 z-10 flex h-3.5 w-3.5 items-center justify-center rounded-[4px] bg-popover text-muted-foreground shadow-sm ring-1 ring-border hover:bg-hover hover:text-foreground"
          onClick={(e) => {
            e.stopPropagation();
            props.onHide();
          }}
        >
          <CloseGlyph />
        </button>
      </Show>

      <Show when={menuOpen()}>
        <div
          class="floating-surface absolute left-0 top-full z-50 mt-1 w-48 rounded-xl border border-border bg-popover p-1 text-xs"
          role="menu"
          onMouseLeave={() => setMenuOpen(false)}
        >
          <button
            type="button"
            class="block w-full rounded px-2 py-1 text-left hover:bg-hover"
            onClick={() => {
              setMenuOpen(false);
              props.onHide();
            }}
          >
            Hide project
          </button>
          <div aria-hidden="true" class="my-1 h-px bg-border" />
          <button
            type="button"
            class="block w-full rounded px-2 py-1 text-left text-destructive hover:bg-destructive/10"
            onClick={() => {
              setMenuOpen(false);
              props.onRemove();
            }}
          >
            Remove project…
          </button>
        </div>
      </Show>

      <ProjectSettingsDialog
        project={props.project}
        open={settingsOpen()}
        onClose={() => setSettingsOpen(false)}
      />
    </div>
  );
};

/**
 * A full tab's parts without their behavior, out of sight: the top row
 * measures one per visible project to know how many tabs fit, whether the
 * project has a tab, waits in the stack, or shows as a sigil. Its name has
 * the selected tab's weight, the wider one.
 */
const ProjectTabSizer: Component<{ project: ProjectListItem }> = (props) => {
  const waiting = () => harnessCountsForProject(props.project.slug).waiting;
  const unread = () => unreadCompletedForProject(props.project.slug);
  return (
    <div class="flex h-7 flex-none items-stretch" data-sizer-slug={props.project.slug}>
      <span class={TAB_SIGIL_CLASS}>{props.project.sigil}</span>
      <span class={`${TAB_NAME_CLASS} font-medium`}>
        <span class="truncate">{props.project.name || props.project.slug}</span>
      </span>
      <span class={TAB_COUNTS_CLASS}>
        <Show when={waiting() > 0}>
          <span class={TAB_COUNT_CLASS}>{waiting()}</span>
        </Show>
        <Show when={unread() > 0}>
          <span class={TAB_COUNT_CLASS}>{unread()}</span>
        </Show>
      </span>
      <span class={TAB_CLOSE_CLASS}>
        <CloseGlyph />
      </span>
    </div>
  );
};

export const TopRow: Component = () => {
  const keymap = useKeymap();
  const [modalOpen, setModalOpen] = createSignal(false);
  // Terminal launcher (`raum <dir>`) for an unregistered directory: open the
  // Add-Project modal pre-filled with the requested path.
  createEffect(() => {
    if (pendingAddProjectPath()) setModalOpen(true);
  });
  const [appSettingsOpen, setAppSettingsOpen] = createSignal(false);
  // Section the settings modal should jump to on open. `undefined` keeps the
  // last-viewed section (the plain gear / Cmd+, path); set explicitly when a
  // deep link — e.g. the update toast's "Install…" — wants a specific tab.
  const [settingsInitialSection, setSettingsInitialSection] = createSignal<SectionId | undefined>(
    undefined,
  );
  const openAppSettings = (section?: SectionId) => {
    setSettingsInitialSection(section);
    setAppSettingsOpen(true);
  };
  const [keymapSettingsOpen, setKeymapSettingsOpen] = createSignal(false);
  const [confirmRemove, setConfirmRemove] = createSignal<ProjectListItem | undefined>(undefined);
  // Round-robin cursor for "focus-next-waiting": each press advances through
  // the wait-duration-sorted queue (oldest-blocked first). Stored as the last
  // focused session id rather than an index so list churn between presses
  // doesn't skip or repeat an entry.
  const [lastFocusedWaitingId, setLastFocusedWaitingId] = createSignal<string | null>(null);
  function focusNextWaiting(): void {
    const queue = waitingByBlockedLongest();
    if (queue.length === 0) return;
    const last = lastFocusedWaitingId();
    const lastIdx = last ? queue.findIndex((s) => s.session_id === last) : -1;
    const next = queue[(lastIdx + 1) % queue.length]!;
    const id = next.session_id;
    if (!id) return;
    setLastFocusedWaitingId(id);
    window.dispatchEvent(
      new CustomEvent("terminal-focus-requested", { detail: { sessionId: id } }),
    );
  }

  const [compactTabs, setCompactTabs] = createSignal(false);
  let tabsScrollRef: HTMLElement | undefined;
  let headerRef: HTMLElement | undefined;
  let centerRef: HTMLDivElement | undefined;
  let sizerRef: HTMLDivElement | undefined;

  onMount(() => {
    let unlistenProject: UnlistenFn | undefined;
    let unlistenAgent: UnlistenFn | undefined;
    let unlistenTerminal: UnlistenFn | undefined;
    let unlistenBranches: UnlistenFn | undefined;
    let unlistenWorktreeStatus: UnlistenFn | undefined;
    let unlistenMenu: UnlistenFn | undefined;
    let unlistenPaneActivity: UnlistenFn | undefined;
    let unlistenSessionRelocation: UnlistenFn | undefined;
    let unlistenReviewLinks: UnlistenFn | undefined;
    let unlistenCliOpen: UnlistenFn | undefined;

    listen<string>("menu-action", (ev) => {
      if (ev.payload === "open-settings") {
        openAppSettings();
      } else if (ev.payload === "check-updates") {
        void runUpdateCheck({ interactive: true });
      } else if (ev.payload === "install-cli") {
        void invoke<{ path: string; onPath: boolean }>("cli_install_shim")
          .then((res) => {
            if (res.onPath) {
              toast.success("Installed 'raum' command", {
                description: `${res.path} — run \`raum <dir>\` to open a project from the terminal.`,
              });
            } else {
              toast.warning("Installed 'raum' — add it to your PATH", {
                description: `${res.path} is not on your PATH. Add its directory to PATH, then run \`raum <dir>\`.`,
              });
            }
          })
          .catch((e) => {
            toast.error("Couldn't install 'raum' command", {
              description: e instanceof Error ? e.message : String(e),
            });
          });
      }
    })
      .then((u) => {
        unlistenMenu = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });

    // Deep link to a settings tab (e.g. the update toast's "Install…" action).
    const onOpenSettings = (ev: Event) => {
      openAppSettings((ev as CustomEvent<OpenSettingsDetail>).detail?.section);
    };
    window.addEventListener("raum:open-settings", onOpenSettings);

    subscribeProjectEvents()
      .then((u) => {
        unlistenProject = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });
    subscribeAgentEvents()
      .then((u) => {
        unlistenAgent = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });
    subscribeTerminalEvents()
      .then((u) => {
        unlistenTerminal = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });
    subscribeReviewLinkEvents()
      .then((u) => {
        unlistenReviewLinks = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });
    subscribePaneActivity()
      .then((u) => {
        unlistenPaneActivity = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });
    subscribeSessionRelocation()
      .then((u) => {
        unlistenSessionRelocation = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });
    // Start the inactivity auto-dock clock (the effects are already live from
    // module import; this just starts time moving so an idle app still docks
    // tabs once they cross the threshold). No-op unless the setting is enabled.
    startTerminalAutoDock();

    // Terminal launcher (`raum <dir>`), already-running case: a second
    // invocation emits this with the resolved absolute directory path.
    listen<string>("cli-open-project", (ev) => {
      void handleCliOpen(ev.payload);
    })
      .then((u) => {
        unlistenCliOpen = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });

    void refreshProjects().then(() => {
      // Cold-start case: drain the directory captured before the window
      // mounted. After the project list is loaded so an existing project is
      // recognised rather than re-prompted.
      void invoke<string | null>("cli_take_pending_open")
        .then((path) => {
          if (path) void handleCliOpen(path);
        })
        .catch(() => {
          /* Tauri context unavailable (tests). */
        });
    });
    // Atomic rehydration: seed both stores from a single snapshot so
    // memos don't render `0 0 0` for the window between `refreshAgents`
    // and `refreshTerminals` settling. Subscriptions above attach
    // first, so any `agent-state-changed` / `terminal-session-upserted`
    // event that races the snapshot still lands on the fresh state
    // (listeners apply the transition; `reconcile` in setAdapters /
    // setTerminals is idempotent when the snapshot repeats it).
    void invoke<{ agents: AgentListItem[]; terminals: TerminalListItem[] }>("agent_snapshot")
      .then((snap) => {
        setAdapters(snap.agents);
        setTerminals(snap.terminals);
        seedLastPromptsFromAgents(snap.agents);
      })
      .catch((e) => {
        // Fallback for older backends / test harnesses without the
        // snapshot command: fall back to the two-invoke path.
        console.warn("agent_snapshot failed, falling back", e);
        void refreshAgents()
          .catch(() => {
            /* fall through to terminal refresh */
          })
          .then(() => refreshTerminals())
          .catch(() => {
            /* Tauri context unavailable (tests). */
          });
      });

    // Reconcile the live tmux socket with raum's records on (re)mount. The
    // Rust bootstrap reconciles once per process; a Cmd+R webview reload does
    // NOT re-run it, so without this an orphan that appeared mid-session would
    // never surface after a reload. `terminal_reconcile` adopts any unknown
    // live session and emits upserts; refresh once after so the list settles.
    void invoke("terminal_reconcile")
      .then(() => refreshTerminals())
      .catch(() => {
        /* Tauri context unavailable (tests) / older backend. */
      });
    subscribeWorktreeBranchEvents()
      .then((u) => {
        unlistenBranches = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });
    subscribeWorktreeStatusEvents()
      .then((u) => {
        unlistenWorktreeStatus = u;
      })
      .catch(() => {
        /* Tauri context unavailable (tests). */
      });

    onCleanup(() => {
      unlistenProject?.();
      unlistenAgent?.();
      unlistenTerminal?.();
      unlistenBranches?.();
      unlistenWorktreeStatus?.();
      unlistenMenu?.();
      unlistenPaneActivity?.();
      unlistenSessionRelocation?.();
      unlistenReviewLinks?.();
      unlistenCliOpen?.();
      window.removeEventListener("raum:open-settings", onOpenSettings);
    });
  });

  // Tell `projectRecents` how much room the project tabs have, so it gives as
  // many projects a tab as fit and stacks only the rest. The center column
  // takes what the sections beside it leave; the "+" button keeps its place
  // at the end of it.
  const measureTabs = () => {
    if (!headerRef || !centerRef || !sizerRef || !tabsScrollRef) return;
    // Not laid out (a hidden window, or a test without layout): nothing to
    // fit the tabs to yet.
    if (headerRef.clientWidth === 0) return;
    const widthOf = (el: Element | null) => Math.ceil(el?.getBoundingClientRect().width ?? 0);
    const fullWidths: Record<string, number> = {};
    for (const el of sizerRef.querySelectorAll<HTMLElement>("[data-sizer-slug]")) {
      fullWidths[el.dataset.sizerSlug!] = widthOf(el) + TAB_GAP;
    }
    const addButton = tabsScrollRef.querySelector('[data-testid="add-project-button"]');
    const stack = tabsScrollRef.querySelector('[data-testid="project-stack"]');
    const width = centerRef.clientWidth - widthOf(addButton);
    const stackWidth = Math.max(STACK_MIN_WIDTH, widthOf(stack)) + STACK_MARGIN + TAB_GAP;
    // Names while the active project's tab fits beside the stack; sigils
    // only in a row too narrow even for that.
    const visible = visibleProjects();
    const anchor = activeProjectSlug() ?? visible[0]?.slug;
    const compact =
      anchor !== undefined &&
      !fitsRoom({ width, tabWidths: fullWidths, stackWidth }, [anchor], visible.length > 1);
    setCompactTabs(compact);
    const tabWidths = compact
      ? Object.fromEntries(Object.keys(fullWidths).map((s) => [s, COMPACT_TAB_WIDTH + TAB_GAP]))
      : fullWidths;
    setTabRoom({ width, tabWidths, stackWidth });
  };

  onMount(() => {
    if (typeof ResizeObserver === "undefined") return;
    // The column resizes with the window and with the sections beside it;
    // the sizer row with a project's name or counts.
    const obs = new ResizeObserver(() => measureTabs());
    if (centerRef) obs.observe(centerRef);
    if (sizerRef) obs.observe(sizerRef);
    onCleanup(() => obs.disconnect());
  });

  // Measure again when the projects change, or the active one: a resize
  // observer misses a swap of two projects of the same width.
  createEffect(() => {
    void visibleProjects();
    void activeProjectSlug();
    measureTabs();
  });

  createEffect(() => {
    const slug = activeProjectSlug();
    if (!tabsScrollRef || !slug) return;
    const el = tabsScrollRef.querySelector<HTMLElement>(`[data-project-slug="${slug}"]`);
    el?.scrollIntoView({ inline: "nearest", block: "nearest" });
  });

  createEffect(() => {
    const slug = activeProjectSlug();
    const color = slug ? projectBySlug().get(slug)?.color : undefined;
    if (color) {
      document.documentElement.style.setProperty("--project-accent", color);
    }
  });

  onMount(() => {
    const unregs: Array<() => void> = [];
    unregs.push(keymap.register("cycle-tab-next", cycleTab(1)));
    unregs.push(keymap.register("cycle-tab-prev", cycleTab(-1)));
    unregs.push(keymap.register("select-filter-active", () => setSelectedFilter("active")));
    unregs.push(
      keymap.register("select-filter-needs-input", () => setSelectedFilter("needs-input")),
    );
    unregs.push(keymap.register("select-filter-recent", () => setSelectedFilter("recent")));
    for (let i = 1; i <= 9; i++) {
      const idx = i - 1;
      unregs.push(
        keymap.register(`select-project-${i}`, () => {
          const target = visibleProjects()[idx];
          if (!target) return;
          batch(() => {
            setSelectedFilter("active");
            activateView({
              projectSlug: target.slug,
              crossProjectMode: null,
              source: "keyboard",
            });
          });
        }),
      );
    }
    for (const def of SPAWN_DEFS) {
      unregs.push(keymap.register(def.action, () => void spawn(def.kind, true)));
    }
    // FLEET mission-control hotkeys.
    unregs.push(keymap.register("focus-next-waiting", () => focusNextWaiting()));
    unregs.push(keymap.register("toggle-broadcast", () => toggleBroadcast()));
    // First-run CTA: the empty grid's "Add a project" button (TerminalGrid)
    // dispatches this event; open the Add-Project modal in response so the
    // button is functional from a zero-project cold start.
    const onAddProjectRequested = (): void => {
      setModalOpen(true);
    };
    window.addEventListener("raum:add-project-requested", onAddProjectRequested);
    unregs.push(() =>
      window.removeEventListener("raum:add-project-requested", onAddProjectRequested),
    );
    onCleanup(() => {
      for (const fn of unregs) fn();
    });
  });

  // A project picked with the pointer, from a tab or from the stack menu.
  function selectProject(slug: string): void {
    markStart("project-switch:active");
    const clickedAt = performance.now();
    batch(() => {
      setSelectedFilter("active");
      // Scope omitted on purpose: a tab click restores the project's last
      // worktree selection rather than resetting it to All Worktrees.
      activateView({ projectSlug: slug, crossProjectMode: null, source: "mouse" });
    });
    // Click → first frame painted with the new project, into the daily log
    // next to the `webgl-install` lines.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        const ms = Math.round(performance.now() - clickedAt);
        void invoke("webview_wake_report", { phase: "project-switch-paint", ms }).catch(() => {});
      }),
    );
  }

  // Attention among the stacked projects, so nothing waits unseen behind the
  // stack button. Waiting outranks finished, as on a compact tab.
  const stackWaiting = createMemo(
    () => stackedProjects().filter((p) => harnessCountsForProject(p.slug).waiting > 0).length,
  );
  const stackUnread = createMemo(() =>
    stackedProjects().some((p) => unreadCompletedForProject(p.slug) > 0),
  );

  function cycleTab(dir: 1 | -1): () => void {
    return () => {
      const items = visibleProjects();
      if (items.length === 0) return;
      const current = activeProjectSlug();
      const idx = items.findIndex((p) => p.slug === current);
      const next = idx === -1 ? 0 : (idx + dir + items.length) % items.length;
      batch(() => {
        setSelectedFilter("active");
        activateView({
          projectSlug: items[next]!.slug,
          crossProjectMode: null,
          source: "keyboard",
        });
      });
    };
  }

  async function spawn(kind: SpawnKind, fromShortcut = false) {
    const slug = activeProjectSlug();
    if (kind !== "shell" && !slug) {
      setModalOpen(true);
      return;
    }
    const worktreeId = slug ? resolveSpawnWorktree(slug) : undefined;
    window.dispatchEvent(
      new CustomEvent("raum:spawn-requested", {
        detail: {
          kind,
          projectSlug: slug,
          worktreeId,
          pointer: fromShortcut ? await windowPointer() : undefined,
        },
      }),
    );
  }

  async function removeProjectFlow(project: ProjectListItem) {
    setConfirmRemove(undefined);
    try {
      const terminals =
        await invoke<Array<{ session_id: string; project_slug: string | null }>>("terminal_list");
      for (const t of terminals) {
        if (t.project_slug === project.slug) {
          try {
            await invoke("terminal_kill", { sessionId: t.session_id });
          } catch (e) {
            console.warn("terminal_kill failed", e);
          }
        }
      }
      await invoke("project_remove", { slug: project.slug });
      await refreshProjects();
    } catch (e) {
      console.warn("project_remove failed", e);
    }
  }

  // Bring a suspended/shelved (or freshly-registered) project into the
  // foreground: make it active AND drop any cross-project spotlight / non-active
  // filter, mirroring a normal tab click. Without the filter+spotlight reset the
  // grid would keep painting the previous (cross-project) view and the project
  // the user just reopened would never actually surface.
  function reopenAndFocus(slug: string): void {
    reopenProject(slug);
    batch(() => {
      setSelectedFilter("active");
      activateView({ projectSlug: slug, crossProjectMode: null, source: "mouse" });
    });
  }

  return (
    <>
      <header
        data-tauri-drag-region
        ref={(el) => (headerRef = el)}
        class="grid h-10 shrink-0 select-none grid-cols-[auto_1fr_auto] items-center gap-2 bg-canvas px-3 text-sm"
      >
        {/* LEFT — brand mark, then the sidebar toggle (above the sidebar it
            opens). The left inset clears the native
            traffic lights: the window uses TitleBarStyle::Overlay (set in
            lib.rs), so the OS draws them and handles drag and zoom. */}
        <div data-tauri-drag-region class="flex items-center gap-1.5 justify-self-start pl-[72px]">
          {/* The app icon in small: the 3D mark on its tile, as the dock
              preview in Settings draws it. A click opens Settings. */}
          <button
            type="button"
            aria-label="Settings"
            class="focus-ring flex size-6 shrink-0 cursor-default items-center justify-center rounded-md border border-border bg-gradient-to-br from-card to-background shadow-sm transition-colors duration-150 hover:border-border-strong"
            onClick={() => openAppSettings()}
            onContextMenu={(e) => {
              // Right-click the brand logo to open the WebView devtools.
              // Global contextmenu suppressor still owns regular right-clicks
              // everywhere else; this stays reachable because the handler
              // bypasses preventDefault by invoking explicitly, and the
              // suppressor never stops propagation.
              e.preventDefault();
              e.stopPropagation();
              void invoke("open_devtools").catch((err) => {
                console.warn("open_devtools invoke failed", err);
              });
            }}
          >
            <RaumLogo class="size-3.5" />
          </button>
          <button
            type="button"
            aria-label="Toggle sidebar"
            class="focus-ring rounded-sm p-1 text-foreground-subtle hover:bg-hover hover:text-foreground"
            onClick={() => toggleSidebarHidden()}
          >
            <svg
              xmlns="http://www.w3.org/2000/svg"
              class="size-3.5"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <rect x="3" y="3" width="18" height="18" rx="2" />
              <path d="M9 3v18" />
            </svg>
          </button>
          <div aria-hidden="true" class="ml-1 h-4 w-px shrink-0 bg-border" />
          {/* doppel's tab, ahead of the projects: it speaks for all of them,
              and its space takes the grid area the way a project's grid does. */}
          <Doppel />
        </div>

        {/* CENTER — project tabs (scrollable), packed to the left so they
            follow the sidebar toggle. The inner flex wrapper +
            `min-w-0` lets the tabs column shrink below its natural content
            width, at which point the `Scrollable` host caps at `max-w-full`
            and scrolls inside. */}
        <div
          data-tauri-drag-region
          ref={(el) => (centerRef = el)}
          class="flex min-w-0 items-center justify-start"
        >
          {/* Out of sight: a full tab of every visible project, measured to
              know how many fit (`measureTabs`). */}
          <div
            aria-hidden="true"
            class="pointer-events-none invisible fixed left-0 top-0 h-0 w-0 overflow-hidden"
          >
            <div ref={(el) => (sizerRef = el)} class="flex w-max">
              <For each={visibleProjects()}>
                {(project) => <ProjectTabSizer project={project} />}
              </For>
            </div>
          </div>
          <Scrollable axis="x" class="max-w-full" hideScrollbar>
            <nav
              data-tauri-drag-region
              ref={(el) => (tabsScrollRef = el)}
              class="flex flex-none items-stretch gap-0.5"
              aria-label="Projects"
              data-testid="project-tabs"
            >
              <For each={recentProjects()}>
                {(project) => (
                  <ProjectTab
                    project={project}
                    active={!doppelSpaceOpen() && activeProjectSlug() === project.slug}
                    compact={compactTabs()}
                    onSelect={() => selectProject(project.slug)}
                    onRemove={() => setConfirmRemove(project)}
                    onHide={() => void setProjectHidden(project.slug, true)}
                  />
                )}
              </For>
              {/* The stack: the visible projects there is no room to give a
                  tab. Picking one gives it the tab that was used longest ago. */}
              <Show when={stackedProjects().length > 0}>
                <DropdownMenu>
                  <DropdownMenuTrigger
                    as="button"
                    type="button"
                    class="focus-ring relative ml-1 flex h-7 shrink-0 items-center rounded-md pl-1 pr-2 text-muted-foreground transition-colors duration-150 hover:bg-hover hover:text-foreground data-[expanded]:bg-hover"
                    aria-label={`${stackedProjects().length} more projects`}
                    data-testid="project-stack"
                  >
                    <For each={stackedProjects().slice(0, 3)}>
                      {(project, i) => (
                        <span
                          class="flex size-5 items-center justify-center rounded-[5px] bg-surface-raised font-mono text-[11px] leading-none ring-[1.5px] ring-canvas"
                          classList={{ "-ml-1.5": i() > 0 }}
                          style={{ color: project.color }}
                          aria-hidden="true"
                        >
                          {project.sigil}
                        </span>
                      )}
                    </For>
                    <span class="ml-1.5 text-[10px] tabular-nums">{stackedProjects().length}</span>
                    {/* Stacked projects that need the user, counted with the
                        tab's own mark. A project that needs the user takes a
                        tab whenever one can be freed, so this shows only
                        when every tab needs the user too. */}
                    <Show when={stackWaiting() > 0}>
                      <span
                        class={`${TAB_COUNT_CLASS} ml-1.5 ${NEEDS_YOU_MARK}`}
                        title={`${stackWaiting()} more project${stackWaiting() === 1 ? " needs" : "s need"} you`}
                        data-testid="project-stack-needs-you"
                      >
                        {stackWaiting()}
                      </span>
                    </Show>
                    <Show when={stackWaiting() === 0 && stackUnread()}>
                      <span
                        aria-hidden="true"
                        class="pointer-events-none absolute right-0.5 top-0.5 h-1.5 w-1.5 rounded-[2px] bg-success"
                      />
                    </Show>
                  </DropdownMenuTrigger>
                  <DropdownMenuPortal>
                    <DropdownMenuContent class="min-w-56">
                      <For each={stackedProjects()}>
                        {(project) => (
                          <DropdownMenuItem
                            onSelect={() => selectProject(project.slug)}
                            data-testid={`project-stack-item-${project.slug}`}
                          >
                            <span
                              class="w-4 text-center font-mono"
                              style={{ color: project.color }}
                            >
                              {project.sigil}
                            </span>
                            <span class="min-w-0 flex-1 truncate">
                              {project.name || project.slug}
                            </span>
                            <Show when={harnessCountsForProject(project.slug).waiting > 0}>
                              <span class={`${TAB_COUNT_CLASS} shrink-0 ${NEEDS_YOU_MARK}`}>
                                {harnessCountsForProject(project.slug).waiting}
                              </span>
                            </Show>
                            <Show when={unreadCompletedForProject(project.slug) > 0}>
                              <span class="h-1.5 w-1.5 shrink-0 rounded-[2px] bg-success" />
                            </Show>
                          </DropdownMenuItem>
                        )}
                      </For>
                    </DropdownMenuContent>
                  </DropdownMenuPortal>
                </DropdownMenu>
              </Show>
              <DropdownMenu>
                <DropdownMenuTrigger
                  as={Button}
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  class="h-7 w-7 text-muted-foreground hover:text-foreground"
                  aria-label="Add or reopen projects"
                  data-testid="add-project-button"
                >
                  <PlusIcon class="size-3.5" />
                </DropdownMenuTrigger>
                <DropdownMenuPortal>
                  <DropdownMenuContent class="min-w-52">
                    <DropdownMenuItem onSelect={() => setModalOpen(true)}>
                      <PlusIcon class="size-3.5" />
                      New project…
                    </DropdownMenuItem>
                    <Show when={otherProjects().length > 0}>
                      <DropdownMenuSeparator />
                      <div class="px-2 py-1 text-[10px] uppercase tracking-wider text-muted-foreground">
                        Other projects
                      </div>
                      <For each={otherProjects()}>
                        {(project) => (
                          <DropdownMenuItem onSelect={() => reopenAndFocus(project.slug)}>
                            <span class="font-mono" style={{ color: project.color }}>
                              {project.sigil}
                            </span>
                            <span class="truncate">{project.name || project.slug}</span>
                          </DropdownMenuItem>
                        )}
                      </For>
                    </Show>
                  </DropdownMenuContent>
                </DropdownMenuPortal>
              </DropdownMenu>
            </nav>
          </Scrollable>
        </div>

        {/* RIGHT — broadcast status, spawn icons */}
        <div data-tauri-drag-region class="flex items-center gap-1.5 justify-self-end">
          {/* Synchronize input (broadcast) is toggled from the keymap; the
              chip only exists while it is ON so mirrored keystrokes are never
              invisible. Click turns it off. */}
          <Show when={broadcastActive()}>
            <button
              type="button"
              class="inline-flex items-center gap-1 rounded-md bg-primary/15 px-1.5 py-0.5 font-mono text-[10px] text-primary transition-colors hover:bg-primary/25"
              onClick={() => toggleBroadcast()}
              aria-label="Stop synchronizing input"
              data-testid="broadcast-toggle"
            >
              sync
              <span class="tabular-nums">{broadcastMemberIds().length}</span>
            </button>
          </Show>
          <For each={SPAWN_DEFS}>
            {(def) => {
              const Icon = HARNESS_ICONS[def.kind];
              return (
                <Tooltip>
                  <TooltipTrigger
                    as={Button}
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    class="h-7 w-7 text-muted-foreground hover:text-foreground"
                    onClick={() => void spawn(def.kind)}
                    aria-label={`Spawn ${def.label}`}
                    data-testid={`spawn-${def.kind}`}
                  >
                    <Icon mono class="size-3.5" />
                  </TooltipTrigger>
                  <TooltipPortal>
                    <TooltipContent>
                      Spawn {def.label}
                      <Show when={keymap.accelerator(def.action)}>
                        <span class="ml-1 opacity-70">
                          ({prettifyAccel(keymap.accelerator(def.action))})
                        </span>
                      </Show>
                    </TooltipContent>
                  </TooltipPortal>
                </Tooltip>
              );
            }}
          </For>
        </div>
      </header>

      <AddProjectModal
        open={modalOpen()}
        initialRootPath={pendingAddProjectPath()}
        onRegistered={(p) => reopenAndFocus(p.slug)}
        onClose={() => {
          setModalOpen(false);
          clearPendingAddProject();
        }}
      />

      <Dialog
        open={!!confirmRemove()}
        onOpenChange={(isOpen) => {
          if (!isOpen) setConfirmRemove(undefined);
        }}
      >
        <DialogPortal>
          <DialogContent showCloseButton={false} class="sm:max-w-[420px]">
            <Show when={confirmRemove()}>
              {(project) => (
                <>
                  <DialogHeader>
                    <DialogTitle>Remove project?</DialogTitle>
                    <DialogDescription>
                      This removes <strong>{project().name || project().slug}</strong> from raum,
                      kills its tmux sessions, and never touches <code>.raum.toml</code> or the repo
                      on disk.
                    </DialogDescription>
                  </DialogHeader>
                  <DialogFooter>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      onClick={() => setConfirmRemove(undefined)}
                    >
                      Cancel
                    </Button>
                    <Button
                      type="button"
                      variant="destructive"
                      size="sm"
                      onClick={() => void removeProjectFlow(project())}
                    >
                      Remove
                    </Button>
                  </DialogFooter>
                </>
              )}
            </Show>
          </DialogContent>
        </DialogPortal>
      </Dialog>

      <SettingsModal
        open={appSettingsOpen()}
        initialSection={settingsInitialSection()}
        onClose={() => setAppSettingsOpen(false)}
        onOpenShortcuts={() => {
          setAppSettingsOpen(false);
          setKeymapSettingsOpen(true);
        }}
      />

      <KeymapSettingsModal
        open={keymapSettingsOpen()}
        onClose={() => setKeymapSettingsOpen(false)}
      />
    </>
  );
};

export default TopRow;
