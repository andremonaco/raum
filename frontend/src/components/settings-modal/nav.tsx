import type { Section } from "./types";

// ---------------------------------------------------------------------------
// Nav sections
// ---------------------------------------------------------------------------

const GROUP_LABELS = ["Interface", "Workflow", "Activity", "App"] as const;
type GroupLabel = (typeof GROUP_LABELS)[number];

export const SECTIONS: (Section & { group: GroupLabel })[] = [
  {
    id: "appearance",
    group: "Interface",
    label: "Appearance",
    description: "Theme for the app chrome, terminals and the file editor.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        {/* Two overlapping rounded panes — reads as stacked app windows. */}
        <rect x="3" y="4" width="13" height="13" rx="2.5" />
        <rect x="8" y="7" width="13" height="13" rx="2.5" />
      </svg>
    ),
  },
  {
    id: "projects",
    group: "Interface",
    label: "Projects",
    description: "How project tabs behave in the top bar.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        {/* A window with a tab strip — reads as project tabs. */}
        <rect x="3" y="5" width="18" height="15" rx="2" />
        <path d="M3 9h18" />
        <path d="M8 5v4M13 5v4" />
      </svg>
    ),
  },
  {
    id: "terminals",
    group: "Interface",
    label: "Terminals",
    description: "Lifecycle of terminals and harness panes.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        {/* A terminal window: prompt chevron + cursor line. */}
        <rect x="3" y="4" width="18" height="16" rx="2" />
        <path d="M7 9l3 3-3 3" />
        <path d="M13 15h4" />
      </svg>
    ),
  },
  {
    id: "notifications",
    group: "Interface",
    label: "Notifications",
    description: "When raum gets your attention, and how.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        <path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9" />
        <path d="M13.73 21a2 2 0 0 1-3.46 0" />
      </svg>
    ),
  },
  {
    id: "harnesses",
    group: "Workflow",
    label: "Harnesses",
    description: "The agent CLIs raum launches, and the flags they start with.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        <rect x="9" y="9" width="6" height="6" rx="1" />
        <path d="M9 3h6M9 21h6M3 9v6M21 9v6" />
        <path d="M9 3v2M15 3v2M9 19v2M15 19v2M3 9h2M3 15h2M19 9h2M19 15h2" />
      </svg>
    ),
  },
  {
    id: "worktrees",
    group: "Workflow",
    label: "Worktrees",
    description: "Where new git worktrees are created.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        {/* git-branch-ish icon: two nodes connected by a curve. */}
        <circle cx="6" cy="6" r="2" />
        <circle cx="6" cy="18" r="2" />
        <circle cx="18" cy="8" r="2" />
        <path d="M6 8v8" />
        <path d="M18 10c0 4-4 4-6 4H8" />
      </svg>
    ),
  },
  {
    id: "usage",
    group: "Activity",
    label: "Usage",
    description: "Sidebar display, usage tracking, and harness budgets.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        {/* A gauge: arc with a needle. */}
        <path d="M4 17a8 8 0 1 1 16 0" />
        <path d="M12 17l4-5" />
      </svg>
    ),
  },
  {
    id: "pull-requests",
    group: "Workflow",
    label: "Pull requests",
    description: "The review gate every pull request passes before merge.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        {/* Pull-request glyph: a branch node feeding into the base line. */}
        <circle cx="6" cy="6" r="2" />
        <circle cx="6" cy="18" r="2" />
        <circle cx="18" cy="18" r="2" />
        <path d="M6 8v8" />
        <path d="M18 16V9a3 3 0 0 0-3-3h-3" />
        <path d="M14 3.5 11.5 6 14 8.5" />
      </svg>
    ),
  },
  {
    id: "doppel",
    group: "Activity",
    label: "doppel",
    description: "Switch, the harness it runs on, its budget, and what it knows per project.",
    icon: () => (
      <span class="size-4 shrink-0 text-center font-mono leading-4" aria-hidden="true">
        x²
      </span>
    ),
  },
  {
    id: "updates",
    group: "App",
    label: "Updates",
    description: "Installed version and how raum keeps itself current.",
    icon: () => (
      <svg
        xmlns="http://www.w3.org/2000/svg"
        class="size-4 shrink-0"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        stroke-width="1.75"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        <path d="M21 12a9 9 0 0 1-15.36 6.36L3 16" />
        <path d="M3 12a9 9 0 0 1 15.36-6.36L21 8" />
        <polyline points="21 3 21 8 16 8" />
        <polyline points="3 21 3 16 8 16" />
      </svg>
    ),
  },
];

export const SECTION_GROUPS = GROUP_LABELS.map((label) => ({
  label,
  items: SECTIONS.filter((section) => section.group === label),
}));
