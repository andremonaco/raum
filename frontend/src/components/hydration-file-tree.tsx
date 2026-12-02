/**
 * HydrationFileTree — file tree picker for worktree hydration rules.
 *
 * Top-level nodes come from `project_list_gitignored` (git-based, noise-filtered).
 * Expanding any directory lazily calls `project_list_dir` so large gitignored
 * subtrees (node_modules, target, …) are never fully enumerated upfront.
 */

import { Component, For, Show, createResource, createSignal } from "solid-js";
import { Dynamic } from "solid-js/web";
import { invoke } from "@tauri-apps/api/core";
import { Scrollable } from "./ui/scrollable";

export interface FileTreeNode {
  name: string;
  /** Project-root-relative path, forward-slashed. */
  path: string;
  isDir: boolean;
  /**
   * Pre-populated children for non-ignored container directories. Empty for
   * gitignored leaf directories — their contents are loaded on first expand.
   */
  children: FileTreeNode[];
}

export type HydrationChoice = "copy" | "symlink" | "none";

// ---- icons ------------------------------------------------------------------

export interface HydrationIconProps {
  class?: string;
}

export const HydrationCopyIcon: Component<HydrationIconProps> = (props) => (
  <svg
    class={props.class ?? "h-3 w-3"}
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.5"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <rect x="5.5" y="5.5" width="8.5" height="8.5" rx="1" />
    <path d="M3 10.5V3a1 1 0 0 1 1-1h7" />
  </svg>
);

export const HydrationSymlinkIcon: Component<HydrationIconProps> = (props) => (
  <svg
    class={props.class ?? "h-3 w-3"}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    stroke-width="2"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" />
    <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" />
  </svg>
);

export const HydrationSkipIcon: Component<HydrationIconProps> = (props) => (
  <svg
    class={props.class ?? "h-3 w-3"}
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.5"
    stroke-linecap="round"
    aria-hidden="true"
  >
    <circle cx="8" cy="8" r="5" />
    <path d="M4.5 11.5 11.5 4.5" />
  </svg>
);

export const HYDRATION_CHOICE_META: Record<
  HydrationChoice,
  { label: string; icon: Component<HydrationIconProps> }
> = {
  copy: { label: "Copy", icon: HydrationCopyIcon },
  symlink: { label: "Symlink", icon: HydrationSymlinkIcon },
  none: { label: "Skip", icon: HydrationSkipIcon },
};

const HYDRATION_CHOICE_COLOR: Record<
  HydrationChoice,
  { icon: string; text: string; button: string }
> = {
  copy: {
    icon: "text-emerald-400",
    text: "text-emerald-200",
    button: "bg-emerald-500/20 text-emerald-200",
  },
  symlink: {
    icon: "text-sky-400",
    text: "text-sky-200",
    button: "bg-sky-500/20 text-sky-200",
  },
  none: {
    icon: "text-muted-foreground",
    text: "",
    button: "",
  },
};

// ---- row component ----------------------------------------------------------

/** Why automatic hydration leaves a gitignored path out by itself. */
export type HydrationLeftOutReason = "excluded" | "worktree" | "virtualenv";

const LEFT_OUT_HINT: Record<HydrationLeftOutReason, { tag: string; title: string } | null> = {
  excluded: null,
  worktree: { tag: "worktree", title: "Another worktree of this repository — never copied." },
  virtualenv: {
    tag: "venv",
    title:
      "A Python virtual environment points at the folder it was created in, so a copy would run the original's code. Recreate it with a postCreate script, or pick Copy to carry it over anyway.",
  },
};

/** Called with the choice to apply and what the path gets when nothing is
 *  set for it (`none` in manual mode; in automatic mode usually `copy`). */
export type HydrationToggle = (
  path: string,
  choice: HydrationChoice,
  defaultChoice: HydrationChoice,
) => void;

interface FileTreeRowProps {
  node: FileTreeNode;
  depth: number;
  slug: string;
  /** Automatic mode: every gitignored path is carried over unless set otherwise. */
  auto: boolean;
  /** Automatic mode: what this row gets from its parent folder. */
  inherited: HydrationChoice;
  copySet: Set<string>;
  symlinkSet: Set<string>;
  excludeSet: Set<string>;
  leftOut: Map<string, HydrationLeftOutReason>;
  onToggle: HydrationToggle;
}

const FileTreeRow: Component<FileTreeRowProps> = (props) => {
  const [expanded, setExpanded] = createSignal(false);

  // Pre-loaded children (non-ignored container dirs already have children).
  // Lazy-loaded children for gitignored dirs that start with children=[].
  const preloaded = props.node.children;

  // `triggerLoad` turns non-null only when the user first expands a dir with
  // no pre-loaded children, which fires the resource fetch exactly once.
  const [triggerLoad, setTriggerLoad] = createSignal<string | null>(null);

  const [lazy] = createResource(triggerLoad, async (relPath) => {
    return await invoke<FileTreeNode[]>("project_list_dir", {
      slug: props.slug,
      relPath,
    });
  });

  // The children to render: pre-loaded takes priority, lazy otherwise.
  const children = (): FileTreeNode[] => {
    if (preloaded.length > 0) return preloaded;
    return lazy() ?? [];
  };

  // Whether there are (or might be) expandable children.
  // Before first load we optimistically show the chevron.
  const hasOrMayHaveChildren = () => {
    if (!props.node.isDir) return false;
    if (preloaded.length > 0) return true;
    if (lazy.loading) return true;
    if (lazy() !== undefined) return (lazy()?.length ?? 0) > 0;
    return true; // not loaded yet — show chevron speculatively
  };

  function toggleExpand() {
    const opening = !expanded();
    setExpanded(opening);
    if (opening && preloaded.length === 0 && triggerLoad() === null) {
      // First expand of a lazy dir — fire the fetch.
      setTriggerLoad(props.node.path);
    }
  }

  const explicitChoice = (): HydrationChoice | null => {
    if (props.symlinkSet.has(props.node.path)) return "symlink";
    if (props.copySet.has(props.node.path)) return "copy";
    if (props.auto && props.excludeSet.has(props.node.path)) return "none";
    return null;
  };

  // A folder git does not ignore as a whole (it only *contains* ignored
  // paths) is not carried over itself; its ignored children are.
  const isContainer = () => preloaded.length > 0;

  const leftOutHint = () => {
    if (!props.auto || explicitChoice() !== null) return null;
    const reason = props.leftOut.get(props.node.path);
    return reason ? LEFT_OUT_HINT[reason] : null;
  };

  /** What the row gets when nothing is set for it. */
  const defaultChoice = (): HydrationChoice => {
    if (!props.auto || isContainer() || props.leftOut.has(props.node.path)) return "none";
    return props.inherited;
  };

  const currentChoice = (): HydrationChoice => explicitChoice() ?? defaultChoice();

  const childInherited = (): HydrationChoice => {
    if (!props.auto) return "none";
    return explicitChoice() ?? (isContainer() ? props.inherited : defaultChoice());
  };

  function handleToggle(choice: HydrationChoice) {
    // Clicking the active choice clears it: back to "none" in manual mode,
    // back to what raum would do by itself in automatic mode.
    const next = currentChoice() === choice ? defaultChoice() : choice;
    props.onToggle(props.node.path, next, defaultChoice());
  }

  const canExpand = () => props.node.isDir && hasOrMayHaveChildren();

  return (
    <>
      <div
        class="group flex select-none items-center gap-1 rounded py-[3px] pr-1 hover:bg-muted/50"
        style={{ "padding-left": `${props.depth * 12 + 4}px` }}
      >
        {/* Clickable left side — chevron, icon, and name all toggle expansion
            for directories. Files fall through to a plain (non-clickable) row. */}
        <button
          type="button"
          class="flex min-w-0 flex-1 items-center gap-1 text-left"
          classList={{
            "cursor-pointer": canExpand(),
            "cursor-default": !canExpand(),
          }}
          onClick={() => {
            if (canExpand()) toggleExpand();
          }}
          disabled={!canExpand()}
          aria-label={
            props.node.isDir
              ? expanded()
                ? `Collapse ${props.node.name}`
                : `Expand ${props.node.name}`
              : props.node.name
          }
        >
          {/* Expand / collapse chevron — shown for all directories */}
          <span
            class="flex h-4 w-4 shrink-0 items-center justify-center text-[10px] text-muted-foreground/80 transition-colors"
            classList={{
              "opacity-0": !hasOrMayHaveChildren(),
              "group-hover:text-foreground": hasOrMayHaveChildren(),
            }}
            aria-hidden="true"
          >
            <Show when={lazy.loading} fallback={expanded() ? "▾" : "▸"}>
              <span class="animate-pulse">·</span>
            </Show>
          </span>

          {/* Icon */}
          <span
            class="shrink-0 transition-colors"
            classList={{ [HYDRATION_CHOICE_COLOR[currentChoice()].icon]: true }}
            aria-hidden="true"
          >
            <Show
              when={props.node.isDir}
              fallback={
                <svg
                  width="12"
                  height="12"
                  viewBox="0 0 16 16"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.5"
                >
                  <path d="M9 1H3a1 1 0 0 0-1 1v12a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1V6L9 1Z" />
                  <path d="M9 1v5h5" />
                </svg>
              }
            >
              <svg
                width="12"
                height="12"
                viewBox="0 0 16 16"
                fill="none"
                stroke="currentColor"
                stroke-width="1.5"
              >
                <path d="M1 5a1 1 0 0 1 1-1h4l2 2h6a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H2a1 1 0 0 1-1-1V5Z" />
                <Show when={expanded()}>
                  <path d="M1 8h14" />
                </Show>
              </svg>
            </Show>
          </span>

          {/* Name */}
          <span
            class="min-w-0 flex-1 truncate font-mono text-[11px] transition-colors"
            classList={{
              [HYDRATION_CHOICE_COLOR[currentChoice()].text]: currentChoice() !== "none",
            }}
          >
            {props.node.name}
            <Show when={props.node.isDir}>
              <span class="text-muted-foreground">/</span>
            </Show>
          </span>
          <Show when={leftOutHint()}>
            {(hint) => (
              <span
                class="shrink-0 rounded bg-muted px-1 text-[9px] uppercase tracking-wide text-muted-foreground"
                title={hint().title}
              >
                {hint().tag}
              </span>
            )}
          </Show>
        </button>

        {/* Copy / Symlink / Skip icon toggles */}
        <div class="flex shrink-0 gap-px">
          <For each={["copy", "symlink", "none"] as HydrationChoice[]}>
            {(choice) => {
              const meta = HYDRATION_CHOICE_META[choice];
              return (
                <button
                  type="button"
                  class="flex h-5 w-5 items-center justify-center rounded transition-colors"
                  classList={{
                    [HYDRATION_CHOICE_COLOR[choice].button]: currentChoice() === choice,
                    "text-muted-foreground hover:text-foreground": currentChoice() !== choice,
                  }}
                  onClick={() => handleToggle(choice)}
                  aria-label={`${meta.label} ${props.node.path}`}
                  title={meta.label}
                >
                  <Dynamic component={meta.icon} class="h-3 w-3" />
                </button>
              );
            }}
          </For>
        </div>
      </div>

      {/* Children (pre-loaded or lazy-loaded) */}
      <Show when={expanded() && (children().length > 0 || lazy.loading)}>
        <Show
          when={!lazy.loading || preloaded.length > 0}
          fallback={
            <div
              class="py-1 text-[10px] text-muted-foreground"
              style={{ "padding-left": `${(props.depth + 1) * 12 + 4}px` }}
            >
              Loading…
            </div>
          }
        >
          <For each={children()}>
            {(child) => (
              <FileTreeRow
                node={child}
                depth={props.depth + 1}
                slug={props.slug}
                auto={props.auto}
                inherited={childInherited()}
                copySet={props.copySet}
                symlinkSet={props.symlinkSet}
                excludeSet={props.excludeSet}
                leftOut={props.leftOut}
                onToggle={props.onToggle}
              />
            )}
          </For>
        </Show>
      </Show>
    </>
  );
};

// ---- container component ----------------------------------------------------

export interface HydrationFileTreeProps {
  nodes: FileTreeNode[];
  slug: string;
  /** Automatic mode: gitignored paths are carried over unless set otherwise. */
  auto: boolean;
  copyPaths: string[];
  symlinkPaths: string[];
  excludePaths: string[];
  /** Paths automatic hydration leaves out by itself, with the reason. */
  leftOut: { path: string; reason: HydrationLeftOutReason }[];
  onToggle: HydrationToggle;
  /** Extra classes forwarded to the container (e.g. "h-full" for sidecar). */
  class?: string;
}

export const HydrationFileTree: Component<HydrationFileTreeProps> = (props) => {
  const copySet = () => new Set(props.copyPaths);
  const symlinkSet = () => new Set(props.symlinkPaths);
  const excludeSet = () => new Set(props.excludePaths);
  const leftOut = () => new Map(props.leftOut.map((entry) => [entry.path, entry.reason]));

  const rootClass = () =>
    `select-none rounded-xl bg-background py-2 shadow-inner ring-1 ring-white/5 ${props.class ? "h-full" : "max-h-[240px]"}`;
  return (
    <Scrollable class={rootClass()}>
      <Show
        when={props.nodes.length > 0}
        fallback={
          <p class="px-3 py-2 text-[11px] text-muted-foreground">No gitignored files found.</p>
        }
      >
        <For each={props.nodes}>
          {(node) => (
            <FileTreeRow
              node={node}
              depth={0}
              slug={props.slug}
              auto={props.auto}
              inherited={props.auto ? "copy" : "none"}
              copySet={copySet()}
              symlinkSet={symlinkSet()}
              excludeSet={excludeSet()}
              leftOut={leftOut()}
              onToggle={props.onToggle}
            />
          )}
        </For>
      </Show>
    </Scrollable>
  );
};
