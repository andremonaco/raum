/** Fixtures shared by the doppel unit tests. */
import type {
  DoppelActivity,
  DoppelActivityKind,
  DoppelHydration,
  DoppelItem,
  DoppelView,
  DoppelWeek,
} from "./doppel";

export const NOW = 1_800_000_000_000;

export const doppelHydrationFixture = (
  state: DoppelHydration["state"] = "pending",
  over: Partial<DoppelHydration> = {},
): DoppelHydration => ({
  state,
  startedAtMs: 0,
  finishedAtMs: 0,
  sessionsRead: 0,
  filesRead: 0,
  ...over,
});

export const doppelActivityFixture = (
  kind: DoppelActivityKind,
  over: Partial<DoppelActivity> = {},
): DoppelActivity => ({ kind, auto: false, startedAtMs: NOW, ...over });

export const doppelItem = (over: Partial<DoppelItem> = {}): DoppelItem => ({
  id: "ab12cd",
  title: "Cover the retry path with a test",
  why: "The agent said it did not run the e2e suite.",
  kind: "loose_end",
  evidence: ["src/retry.rs:40"],
  prompt: "Add a test for retry backoff in src/retry.rs.",
  status: "open",
  createdAtMs: NOW,
  updatedAtMs: NOW,
  ...over,
});

export const doppelViewFixture = (over: Partial<DoppelView> = {}): DoppelView => ({
  projectSlug: "p",
  enabled: true,
  paused: false,
  running: false,
  activity: [],
  tempo: "active",
  planUsedPercent: null,
  backingOff: false,
  dailyBudgetCents: 0,
  spentTodayUsd: 0,
  budgetSpent: false,
  pace: "full",
  permissionOffers: [],
  brief: null,
  scoutsToday: 0,
  dailyScoutCap: 12,
  researching: [],
  harness: "claude-code",
  model: "claude-haiku-5-5",
  strongHarness: "claude-code",
  strongModel: "",
  items: [],
  closed: [],
  rules: [],
  thread: [],
  unseen: 0,
  lastRun: null,
  lastBeatMs: 0,
  runsToday: 0,
  strongRunsToday: 0,
  costTodayUsd: null,
  dailyRunCap: 40,
  dailyStrongCap: 6,
  tokensToday: 0,
  strongTokensToday: 0,
  dispatchedTokensToday: 0,
  knowledge: {
    facts: [],
    probes: [],
    lastStudyMs: 0,
    hydration: doppelHydrationFixture(),
  },
  checkedAtMs: {},
  effects: [],
  duties: [],
  blind: {},
  lessons: [],
  settings: {
    research: "auto",
    fix: "ask",
    observe: "ask",
    autoMergeDependabot: "off",
    heartbeatMinutes: 30,
    ideasDays: 7,
  },
  ...over,
});

/** A week in which nothing ran; tests set what they count. */
export const doppelWeekFixture = (over: Partial<DoppelWeek> = {}): DoppelWeek => ({
  sinceMs: 0,
  days: 7,
  costMicros: 0,
  estimatedMicros: 0,
  unpricedRuns: 0,
  looks: 0,
  emptyLooks: 0,
  failedRuns: 0,
  cards: 0,
  closedByDoppel: 0,
  investigations: 0,
  fixesStarted: 0,
  prsMerged: 0,
  acted: 0,
  turnedDown: 0,
  wrong: 0,
  inputTokens: 0,
  outputTokens: 0,
  ...over,
});
