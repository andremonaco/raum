/**
 * §11 — frontend notification center.
 *
 * Subscribes to the `agent-state-changed` Tauri event (bridged from
 * raum-core's state machine by §7.8), filters on transitions to `waiting`,
 * coalesces rapid re-transitions with a per-agent debounce (§11.2), and
 * dispatches three side effects:
 *
 *   1. An OS notification via the Rust `notifications_send` Tauri command
 *      (which calls `UNUserNotificationCenter.add` via
 *      `objc2-user-notifications`). Fires
 *      only while the raum window is **unfocused** — when raum is on top the
 *      in-app Attention rail (FLEET mission control) already lists every
 *      agent needing a human, so an OS banner on top of it is a redundant
 *      double-notification. See {@link windowFocused}. Clicking the
 *      notification focuses the owning pane via the Tauri
 *      `notifications:clicked` event the Rust delegate emits. There is NO
 *      in-app toast fallback: the user's "OS only, even when system
 *      notifications are off" rule means we always attempt the OS path and
 *      accept that macOS will drop the notification if permission is denied.
 *   2. An optional sound played via the backend `notifications_play_sound`
 *      command, which delegates to the OS event-sound player (afplay).
 *      Path from `Config.notifications.sound` (§11.5).
 *      We don't use the webview's `<audio>` element because WKWebView
 *      registers it with macOS's Now Playing session and pauses Spotify.
 *   3. A dock badge counter reflecting the cross-project count
 *      of agents currently in `waiting` (§11.3). The counter is driven
 *      from the store; callers only need to invoke
 *      `startNotificationCenter`.
 */

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { createEffect, createRoot, createSignal } from "solid-js";

import { kindDisplayLabel } from "./agentKind";
import { doppelBannerProject, openDoppelInbox } from "./doppel";
import {
  __resetGithubAttentionForTests,
  projectSlugForPath,
  pushGithubAttention,
  type GithubAttentionRow,
} from "./githubAttention";
import type {
  GithubDeploymentTransitionPayload,
  GithubPrTransitionPayload,
  ReviewDecision,
} from "./githubTypes";
import { describeRequest, isReplyable, requestSentence } from "./harnessRequest";
import { agentStore, markAcknowledged, unreadAgentCount } from "../stores/agentStore";
import type { AgentKind, AgentState, Reliability } from "../stores/agentStore";
import { activeProjectSlug, projectBySlug } from "../stores/projectStore";
import { listHarnessSessions, terminalStore } from "../stores/terminalStore";

/**
 * §11 — kind tag embedded in the OS notification's request identifier so
 * [`notifications_clear`] can selectively dismiss notifications by
 * `(sessionId, kind)`. `"done"` covers completed + errored; `"needs_input"`
 * covers waiting + permission. Both backend and frontend must agree.
 */
type NotificationKind = "done" | "needs_input";

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

interface AgentStateChangedPayload {
  session_id: { 0?: string } | string;
  harness: AgentKind;
  from: AgentState;
  to: AgentState;
  /**
   * Per-harness notification plan, Phase 1. Replaces the previous
   * boolean `via_silence_heuristic` flag on this payload. Optional for
   * backwards compatibility with any cached events emitted before the
   * transition lands, but the backend always writes it.
   */
  reliability?: Reliability;
  /**
   * True when the backend replayed this transition from persisted state at
   * boot/rehydrate rather than a live machine change. Suppresses all
   * notification side effects (sound/banner/permission) — see
   * {@link handleAgentStateChanged}. Missing ⇒ `false` (a live transition).
   */
  seeded?: boolean;
}

/**
 * Backend emits this on `notification-event` whenever a harness asks its
 * user for something: a permission, a question, a plan to approve. Some
 * harnesses provide a reply token, others do not; `harnessRequest` turns
 * the payload into words.
 */
interface NotificationEventPayload {
  harness: AgentKind;
  event: string;
  /** Which channel reported it (`osc9`, `notify`, `opencode-sse`, `screen`, …). */
  source?: string | null;
  session_id?: string | null;
  request_id?: string | null;
  permission_key: string;
  /** The harness's own payload, as it sent it: usually an object, a string from OSC 9. */
  payload?: unknown;
}

// ---------------------------------------------------------------------------
// Tunables
// ---------------------------------------------------------------------------

/**
 * Window in which a `notification-event` (PermissionRequest) and the
 * back-to-back `agent-state-changed` → `waiting` transition that follows
 * it are considered the same notification. The backend emits both in the
 * same loop iteration (`src-tauri/src/commands/agent.rs`), so without this
 * the user would hear two sounds and see two banners for one event.
 * The badge / pending-permission counters update unconditionally; this
 * gate only affects sound and banner emission.
 */
export const NOTIFY_DEDUP_MS = 250;

// ---------------------------------------------------------------------------
// Reactive surface the UI can read
// ---------------------------------------------------------------------------

const [permissionState, setPermissionState] = createSignal<"granted" | "denied" | "unknown">(
  "unknown",
);
export { permissionState };

/**
 * The bundle id the OS attributes our
 * notifications to. Surfaced in the Settings badge so the user knows which
 * app's permission to toggle.
 */
const [notificationBundleId, setNotificationBundleId] = createSignal("");
export { notificationBundleId };

/**
 * True when running unbundled (`task dev`). That means there is
 * no Info.plist for `UNUserNotificationCenter` to attach to — the auth
 * probe early-returns `"unknown"`. Surfaced so Settings can hint that a
 * `task build` is needed to verify the full path.
 */
const [notificationDevMode, setNotificationDevMode] = createSignal(false);
export { notificationDevMode };

/**
 * Optional human-readable note returned by the backend, used for surface-level
 * caveats like the dev-mode "no Info.plist" hint.
 */
const [notificationStateNote, setNotificationStateNote] = createSignal<string | null>(null);
export { notificationStateNote };

/** Whether to fire notifications when an agent needs input (`waiting`). */
const [notifyOnWaiting, setNotifyOnWaiting] = createSignal(true);
export { notifyOnWaiting };

/** Whether to fire notifications when an agent finishes (`completed` / `errored`). */
const [notifyOnDone, setNotifyOnDone] = createSignal(true);
export { notifyOnDone };

/**
 * Master delivery switch for OS notification banners. When `false`, every
 * dispatch path short-circuits before calling the OS — the user asked for
 * a silent-with-badge experience. The dock badge is independent (driven
 * by `badgeMode`) so counts keep updating.
 *
 * Explicit diagnostic sends (the Settings → "Send test" button) bypass
 * this gate: it's a one-shot "does the OS path work?" probe and must fire
 * regardless of the user's standing preference.
 */
const [notifyBannerEnabled, setNotifyBannerEnabled] = createSignal(true);
export { notifyBannerEnabled };

/**
 * Whether the raum window currently holds OS focus. Drives the OS-banner
 * focus gate: when raum is focused the in-app Attention rail already lists
 * every agent needing a human, so firing an OS banner on top of it is the
 * duplicate the user explicitly doesn't want (system banner *and* in-app
 * rail). The dispatchers therefore only escalate to the OS path while the
 * window is unfocused.
 *
 * Defaults to `false` (assume backgrounded) so that, before the focus
 * listener initialises, a genuine background event is never silently
 * swallowed — the worst case is a single duplicate banner in the first few
 * ms after launch, never a missed notification. Kept current by the
 * `onFocusChanged` subscription installed in {@link startNotificationCenter}.
 */
const [windowFocused, setWindowFocused] = createSignal(false);
export { windowFocused };

/**
 * §11.3 — dock badge verbosity. Mirrors `raum_core::config::BadgeMode`
 * (serialised snake_case). Default matches the Rust default so a fresh
 * install gets "all unread" behavior before `config_get` completes.
 */
export type BadgeMode = "off" | "critical" | "all_unread";

const [badgeMode, setBadgeMode] = createSignal<BadgeMode>("all_unread");
export { badgeMode };

/** An open permission request the user has yet to answer. */
export interface PendingPermission {
  /** Dedup key from the backend (`request_id ?? session_id ?? hash`). */
  permissionKey: string;
  sessionId: string | null;
  /** Reply token. `null` ⇒ observation-only; the rail can't offer buttons. */
  requestId: string | null;
  harness: AgentKind;
  receivedAt: number;
  payload: unknown;
}

/**
 * Open permission requests, oldest first. Drives the "Critical" badge count
 * and the inline Allow/Deny rows in the "Needs you" rail — one reactive
 * surface rather than a second store mirroring this one.
 */
const [pendingPermissions, setPendingPermissions] = createSignal<PendingPermission[]>([]);
export { pendingPermissions };

/** Number of open permission requests. Drives the Critical badge mode. */
export function pendingPermissionCount(): number {
  return pendingPermissions().length;
}

/**
 * The oldest replyable request owned by `sessionId`, if any. Reactive.
 * Requests without a `requestId` are skipped: there is nothing to reply to.
 */
export function pendingPermissionForSession(sessionId: string): PendingPermission | undefined {
  if (!sessionId) return undefined;
  return pendingPermissions().find((p) => p.sessionId === sessionId && p.requestId);
}

/**
 * What `sessionId` is waiting on, for the words on its toast and rail row:
 * the request a reply would answer ({@link pendingPermissionForSession}),
 * else the latest thing it reported without a reply token (a question, a
 * prompt read off the screen). Reactive.
 */
export function pendingRequestForSession(sessionId: string): PendingPermission | undefined {
  if (!sessionId) return undefined;
  return (
    pendingPermissionForSession(sessionId) ??
    pendingPermissions()
      .filter((p) => p.sessionId === sessionId)
      .at(-1)
  );
}

/**
 * Key prefix of a prompt raum read off the pane itself rather than being
 * told about by the harness (backend `commands::agent::screen`). Such an
 * entry stands in only while nothing better describes the session's prompt.
 */
const SCREEN_KEY_PREFIX = "screen:";

function addPendingPermission(entry: PendingPermission): boolean {
  if (!entry.permissionKey) return false;
  const current = pendingPermissions();
  if (current.some((p) => p.permissionKey === entry.permissionKey)) return false;
  const sameSession = (p: PendingPermission) =>
    entry.sessionId !== null && p.sessionId === entry.sessionId;
  if (entry.permissionKey.startsWith(SCREEN_KEY_PREFIX)) {
    // The harness already reported this prompt; the screen adds nothing.
    if (current.some(sameSession)) return false;
  }
  setPendingPermissions((prev) => [
    // A harness-reported request supersedes the screen's stand-in for it.
    ...prev.filter((p) => !(sameSession(p) && p.permissionKey.startsWith(SCREEN_KEY_PREFIX))),
    entry,
  ]);
  return true;
}

/**
 * Drop an open request — answered here (`replyPermission`), answered
 * elsewhere (`permission-resolved`), or collected unanswered by the backend
 * (`permission-expired`: TUI answer, abort, new prompt, deadline). Idempotent.
 */
export function clearPendingPermission(permissionKey: string): void {
  setPendingPermissions((prev) => prev.filter((p) => p.permissionKey !== permissionKey));
}

/**
 * Answer a parked permission request. Resolves `true` when the reply was
 * delivered (the entry is dropped); `false` on transport failure, in which
 * case the entry stays so the caller can retry or answer in the harness TUI.
 * Shared by the "Needs you" rail and the attention toasts.
 */
export async function replyPermission(
  p: PendingPermission,
  decision: "allow" | "deny",
): Promise<boolean> {
  if (!p.requestId) return false;
  try {
    await invoke("reply_permission", {
      args: { request_id: p.requestId, session_id: p.sessionId, decision },
    });
    clearPendingPermission(p.permissionKey);
    return true;
  } catch (e) {
    console.warn("reply_permission failed", e);
    return false;
  }
}

/**
 * Drop every open request owned by a session that is *gone* (only
 * `agent-session-removed` qualifies — a session merely leaving `waiting`
 * can still own live requests, see `handleAgentStateChanged`). Dismisses
 * the session's sticky "needs input" banners alongside.
 */
function clearPendingPermissionsForSession(sessionId: string): void {
  setPendingPermissions((prev) => prev.filter((p) => p.sessionId !== sessionId));
  void clearOsNotifications(sessionId, ["needs_input"]);
}

// ---------------------------------------------------------------------------
// Internal state
// ---------------------------------------------------------------------------

/**
 * Timestamp (ms since epoch) of the last emitted sound/banner per session.
 * Consulted by `shouldDedupNotify` to suppress the second half of a
 * permission-event + waiting-transition pair. See {@link NOTIFY_DEDUP_MS}.
 */
const lastNotifyAt = new Map<string, number>();

function shouldDedupNotify(sessionId: string, now: number): boolean {
  const prev = lastNotifyAt.get(sessionId);
  if (prev !== undefined && now - prev < NOTIFY_DEDUP_MS) return true;
  lastNotifyAt.set(sessionId, now);
  return false;
}

// ---------------------------------------------------------------------------
// Permission handling (§11.4)
// ---------------------------------------------------------------------------

interface NotificationAuthorization {
  status: "granted" | "denied" | "unknown";
  bundle_id: string;
  is_dev_mode: boolean;
  note: string | null;
}

/**
 * Probe the actual OS authorization state via the Rust backend, which
 * uses `UNUserNotificationCenter.getNotificationSettings`. Updates the reactive signals
 * and returns the raw payload for callers that need the bundle/dev fields.
 *
 * Note: `permissionState` is informational for the Settings UI badge.
 * The dispatchers no longer gate on it — every notification attempts the
 * OS path so denied users still get a one-time macOS authorization
 * prompt on first send, and the user's "OS only, even when off" rule
 * means we never substitute an in-app surface.
 */
export async function refreshNotificationAuthorization(): Promise<NotificationAuthorization> {
  try {
    const auth = await invoke<NotificationAuthorization>("notifications_check_authorization");
    setPermissionState(auth.status);
    setNotificationBundleId(auth.bundle_id);
    setNotificationDevMode(auth.is_dev_mode);
    setNotificationStateNote(auth.note ?? null);
    return auth;
  } catch (e) {
    console.warn("notifications_check_authorization failed", e);
    setPermissionState("unknown");
    setNotificationBundleId("");
    setNotificationDevMode(false);
    setNotificationStateNote(null);
    return { status: "unknown", bundle_id: "", is_dev_mode: false, note: null };
  }
}

/**
 * Open the OS notification settings panel — the canonical place for the user
 * to toggle authorization: the Notifications pane in System Settings. After the user returns, callers should re-invoke
 * [`refreshNotificationAuthorization`] to pick up the new state.
 */
export async function openNotificationSystemSettings(): Promise<void> {
  try {
    await invoke("notifications_open_system_settings");
  } catch (e) {
    console.warn("notifications_open_system_settings failed", e);
  }
}

/**
 * Best-effort first-launch initialiser. Resolves the current authorization
 * state and records that the one-time hint has been shown if the user has
 * not granted permission. The macOS permission prompt is triggered by the
 * first real `notifications_send` invocation — typically the user's
 * "Send test" click, or the first transition that hits the dispatcher.
 */
export async function ensureNotificationPermission(): Promise<"granted" | "denied" | "unknown"> {
  const auth = await refreshNotificationAuthorization();
  if (auth.status !== "granted") {
    try {
      await invoke("notifications_mark_hint_shown");
    } catch (e) {
      console.warn("notifications_mark_hint_shown failed", e);
    }
  }
  return auth.status;
}

// ---------------------------------------------------------------------------
// Dispatch helpers
// ---------------------------------------------------------------------------

/**
 * Fire an OS notification via the Rust `notifications_send` command.
 * Errors are swallowed and logged — notifications are best-effort UX and
 * must never abort a state-change handler.
 *
 * `kind` is embedded in the request identifier on macOS so the
 * `notifications_clear` command can selectively dismiss this notification
 * later (on tab activation or when the harness leaves `waiting`).
 */
async function emitOsNotification(
  title: string,
  body: string,
  sessionId: string | null | undefined,
  kind: NotificationKind,
  requestId?: string | null,
): Promise<void> {
  try {
    await invoke("notifications_send", {
      args: {
        title,
        body,
        sessionId: sessionId ?? null,
        kind,
        // Present ⇒ the native layer attaches Allow/Deny actions (macOS).
        requestId: requestId ?? null,
      },
    });
  } catch (e) {
    console.warn("notifications_send failed", e);
  }
}

/**
 * Ask the backend to dismiss every delivered notification owned by
 * `sessionId` whose embedded kind matches one of `kinds`. Best-effort — failures are logged and swallowed.
 */
async function clearOsNotifications(sessionId: string, kinds: NotificationKind[]): Promise<void> {
  if (!sessionId || kinds.length === 0) return;
  try {
    await invoke("notifications_clear", {
      args: {
        sessionId,
        kinds,
      },
    });
  } catch (e) {
    console.warn("notifications_clear failed", e);
  }
}

/**
 * Build `{ title, body }` for an agent-state notification. Title carries
 * project identity ("<sigil> <projectName>", with either side dropped if
 * the project can't be resolved), body carries the calm verb phrase
 * ("Claude needs you.", "Codex finished.", "Codex errored."). Reads
 * project metadata directly from the live stores so renames are picked
 * up without any extra wiring.
 */
function composeNotification(
  sessionId: string,
  harness: AgentKind,
  verb: "needs you" | "finished" | "errored",
): { title: string; body: string } {
  const body = `${kindDisplayLabel(harness)} ${verb}.`;
  return { title: projectLabel(sessionId), body };
}

/** `"<sigil> <projectName>"`, with either side dropped if unresolvable. */
function projectLabel(sessionId: string): string {
  const slug = terminalStore.byId[sessionId]?.project_slug ?? null;
  const project = slug ? (projectBySlug().get(slug) ?? null) : null;
  return [project?.sigil ?? "", project?.name ?? ""].filter(Boolean).join(" ");
}

async function playSound(path: string): Promise<void> {
  if (!path) return;
  try {
    await invoke("notifications_play_sound", { path });
  } catch (e) {
    console.warn("notifications_play_sound failed", path, e);
  }
}

/**
 * Play `path` once for the settings preview button. Bypasses the
 * debounce gate so the user can audition a sound without an agent
 * actually transitioning to `waiting`.
 */
export async function previewSound(path: string): Promise<void> {
  if (!path) return;
  await playSound(path);
}

/**
 * Dispatch the "focus this session's pane" CustomEvent that `TerminalPane`
 * subscribes to. Shared by the OS-notification click handler so click and
 * future test paths converge on the same behavior.
 */
function focusSession(sessionId: string): void {
  if (!sessionId) return;
  try {
    window.dispatchEvent(
      new CustomEvent("terminal-focus-requested", {
        detail: { sessionId },
      }),
    );
  } catch {
    /* non-DOM env */
  }
}

/**
 * Fire a test notification from the settings UI so the user can verify the
 * full notify path end-to-end. Always invokes `notifications_send` — the
 * first send on macOS doubles as the OS-level permission prompt, since
 * `tauri-plugin-notification` is no longer involved. Re-reads the
 * authorization state afterwards so the badge reflects the user's choice
 * immediately.
 */
export async function sendTestNotification(): Promise<void> {
  const title = "raum: test notification";
  const body = "If you see this, notifications are working.";
  void playWaitingSound();
  // Tag the test as `done` so an opportunistic `notifications_clear` for a
  // real session never accidentally targets it (no session id is passed).
  await emitOsNotification(title, body, null, "done");
  // The first send on macOS may surface the OS authorization prompt;
  // re-probe so the badge picks up the new state without forcing the
  // user to reopen settings.
  await refreshNotificationAuthorization();
}

async function readSoundPath(): Promise<string | undefined> {
  try {
    const cfg = await invoke<{ notifications?: { sound?: string | null } }>("config_get");
    const s = cfg.notifications?.sound;
    return s && s.length > 0 ? s : undefined;
  } catch {
    return undefined;
  }
}

/** Read notification-related config fields and update the reactive signals. */
async function loadNotificationConfig(): Promise<void> {
  try {
    const cfg = await invoke<{
      notifications?: {
        notify_on_waiting?: boolean;
        notify_on_done?: boolean;
        notify_banner_enabled?: boolean;
        badge_mode?: BadgeMode;
      };
    }>("config_get");
    setNotifyOnWaiting(cfg.notifications?.notify_on_waiting ?? true);
    setNotifyOnDone(cfg.notifications?.notify_on_done ?? true);
    setNotifyBannerEnabled(cfg.notifications?.notify_banner_enabled ?? true);
    const mode = cfg.notifications?.badge_mode;
    if (mode === "off" || mode === "critical" || mode === "all_unread") {
      setBadgeMode(mode);
    }
  } catch {
    // Keep existing signal values; best-effort.
  }
}

/**
 * Re-read notification config from disk and refresh the reactive signals.
 * The settings modal calls this after the user saves a change so the rest
 * of the notification center reacts immediately without a full restart.
 */
export async function refreshNotificationConfig(): Promise<void> {
  await loadNotificationConfig();
}

/**
 * Play the configured waiting sound, if any. Shared by the waiting and
 * permission dispatchers so adding a sound to one path automatically
 * keeps them in sync.
 */
async function playWaitingSound(): Promise<void> {
  const soundPath = await readSoundPath();
  if (soundPath) void playSound(soundPath);
}

async function dispatchWaitingNotification(sessionId: string, harness: AgentKind): Promise<void> {
  if (!notifyOnWaiting()) return;
  if (shouldDedupNotify(sessionId, Date.now())) return;

  const { title, body } = composeNotification(sessionId, harness, "needs you");

  void playWaitingSound();

  // Banner master switch off → user opted into silent-with-badge. Skip the
  // OS notification; the dock badge still ticks via
  // `handleAgentStateChanged`'s unread/pending counters.
  if (!notifyBannerEnabled()) return;

  // Window focused → the in-app Attention rail already surfaces this. Skip
  // the OS banner to avoid a duplicate. See `windowFocused`.
  if (windowFocused()) return;

  await emitOsNotification(title, body, sessionId, "needs_input");
}

async function dispatchDoneNotification(
  sessionId: string,
  harness: AgentKind,
  doneState: "completed" | "errored",
): Promise<void> {
  if (!notifyOnDone()) return;

  const { title, body } = composeNotification(
    sessionId,
    harness,
    doneState === "completed" ? "finished" : "errored",
  );

  const soundPath = await readSoundPath();
  if (soundPath) void playSound(soundPath);

  // Banner master switch off → silent-with-badge.
  if (!notifyBannerEnabled()) return;

  // Window focused → the in-app Attention rail already surfaces this. Skip
  // the OS banner to avoid a duplicate. See `windowFocused`.
  if (windowFocused()) return;

  await emitOsNotification(title, body, sessionId, "done");
}

// ---------------------------------------------------------------------------
// GitHub transitions — PR edges and deployment outcomes
// ---------------------------------------------------------------------------
//
// Same shape as the agent dispatchers above: the in-app surfaces (attention
// rail + toast) always get the row, and the OS banner is escalated only while
// raum is backgrounded. The rail row is the in-app half of the focus gate, so
// pushing it unconditionally is what makes the banner redundant when focused.

function reviewLabel(decision: ReviewDecision): string {
  if (decision === "APPROVED") return "approved";
  if (decision === "CHANGES_REQUESTED") return "changes requested";
  return "review required";
}

/** Banner copy plus the attention row for one PR transition. */
function composePrTransition(payload: GithubPrTransitionPayload): {
  title: string;
  body: string;
  row: GithubAttentionRow;
} {
  const { pr, path, kind } = payload;
  const n = `#${pr.number}`;
  const checks = pr.checksSummary;
  const review = reviewLabel(pr.reviewDecision);
  const projectSlug = projectSlugForPath(path);
  const projectName = projectSlug ? projectBySlug().get(projectSlug)?.name : undefined;

  let title: string;
  let body: string;
  let label: string;
  let bucket: GithubAttentionRow["bucket"];

  switch (kind) {
    case "checks_passed": {
      const ready = pr.mergeStateStatus === "CLEAN";
      title = `${n} checks passed · ${checks.pass}/${checks.total}`;
      body = [pr.headRefName, review, ready ? "ready to merge" : null].filter(Boolean).join(" · ");
      label = ready ? `${n} ready to merge` : `${n} checks passed`;
      bucket = "pass";
      break;
    }
    case "checks_failed": {
      // The contract orders `checks` failed-first, so the head of the list is
      // the check worth naming in the banner.
      const failing = pr.checks.find((c) => c.bucket === "fail")?.name ?? "checks";
      title = `${n} ${failing} failed`;
      body = `${pr.headRefName} · ${checks.fail} of ${checks.total} failing`;
      label = `${n} checks failing`;
      bucket = "fail";
      break;
    }
    case "review_approved":
      title = `${n} approved`;
      body = pr.title;
      label = title;
      bucket = "pass";
      break;
    case "changes_requested":
      title = `${n} changes requested`;
      body = pr.title;
      label = title;
      bucket = "fail";
      break;
    case "merged":
      title = `${n} merged into ${pr.baseRefName}`;
      body = pr.title;
      label = `${n} merged`;
      bucket = "pass";
      break;
    case "gate_passed":
      title = `${n} passed the review gate`;
      body = pr.title;
      label = `${n} review gate passed`;
      bucket = "pass";
      break;
    case "gate_failed":
      title = `${n} did not pass the review gate`;
      body = pr.title;
      label = `${n} review gate needs you`;
      bucket = "fail";
      break;
  }

  return {
    title,
    // The banner has no sigil to lean on, so the project leads the body.
    body: [projectName, body].filter(Boolean).join(" · "),
    row: {
      id: `github:pr:${path}:${kind}:${pr.number}`,
      kind: "pr",
      group: path,
      transition: kind,
      bucket,
      label,
      sub: `pr · ${review} · ${checks.pass}/${checks.total}`,
      at: Date.now(),
      projectSlug,
      worktreePath: path,
      url: pr.url,
    },
  };
}

function handleGithubPrTransition(payload: GithubPrTransitionPayload): void {
  if (!payload.pr) return;
  const { title, body, row } = composePrTransition(payload);
  pushGithubAttention(row);
  if (!notifyBannerEnabled()) return;
  if (windowFocused()) return;
  // No session owns a PR banner, so it carries no session id: an
  // opportunistic `notifications_clear` for a real session can never target
  // it. `done` is the non-actionable kind (no Allow/Deny attached).
  void emitOsNotification(title, body, null, "done");
}

function handleGithubDeploymentTransition(payload: GithubDeploymentTransitionPayload): void {
  const env = payload.env;
  if (!env) return;
  const at = env.ref ?? env.sha ?? "";
  const passed = payload.bucket === "pass";
  const title = passed
    ? [`${payload.environment} deployed`, at].filter(Boolean).join(" · ")
    : `${payload.environment} deploy failed`;

  pushGithubAttention({
    id: `github:deploy:${payload.slug}:${payload.environment}:${env.updatedAt}`,
    kind: "deploy",
    group: `${payload.slug}:${payload.environment}`,
    transition: "deploy",
    bucket: payload.bucket,
    label: passed ? `${payload.environment} deployed` : `${payload.environment} deploy failed`,
    sub: ["deploy", at].filter(Boolean).join(" · "),
    at: Date.now(),
    projectSlug: payload.slug,
    worktreePath: null,
    url: env.environmentUrl ?? env.logUrl,
  });

  if (!notifyBannerEnabled()) return;
  if (windowFocused()) return;
  const projectName = projectBySlug().get(payload.slug)?.name;
  void emitOsNotification(
    title,
    [projectName, env.message].filter(Boolean).join(" · "),
    null,
    "done",
  );
}

// ---------------------------------------------------------------------------
// Event wiring (§11.1)
// ---------------------------------------------------------------------------

function sessionIdFromPayload(id: AgentStateChangedPayload["session_id"]): string {
  if (typeof id === "string") return id;
  if (typeof id === "object" && id && "0" in id && typeof id[0] === "string") {
    return id[0];
  }
  return "";
}

function handleAgentStateChanged(payload: AgentStateChangedPayload): void {
  const sessionId = sessionIdFromPayload(payload.session_id);
  if (!sessionId) return;

  // Seeds are the backend replaying persisted state at boot/rehydrate, not a
  // live transition — playing a "finished" sound or firing a banner for a
  // completion the user saw before the reload is exactly the stale-flood we're
  // fixing. Bail before any side effect. The badge/rail still update because
  // agentStore consumes the same event independently. (Seed emits always carry
  // `from: "idle"`, so the `from === "waiting"` cleanup below never applies to
  // one anyway — returning here changes nothing for it.)
  if (payload.seeded) return;

  // A session leaving `waiting` means the harness is running again, so the
  // sticky "needs input" banner has served its purpose — dismiss it.
  //
  // Deliberately NOT dropping the in-memory entries: the session state is
  // per-session, the requests are per-request. One reply (or a TUI answer)
  // demotes the session while sibling requests can still be parked and
  // blocking the harness; discarding them here would hide a live prompt
  // from the Critical badge entirely. Each entry is cleared by its own
  // authority instead — a successful reply, or the socket sweeper's
  // `permission-expired`.
  if (payload.from === "waiting" && payload.to !== "waiting") {
    void clearOsNotifications(sessionId, ["needs_input"]);
    // Observation-only entries (no reply token — Codex OSC 9, legacy
    // scripts) have no authority of their own to clear them: nothing is
    // parked, so no reply and no expiry ever arrives. Once the session has
    // left `waiting` they only inflate the Critical badge.
    setPendingPermissions((prev) =>
      prev.filter((p) => p.sessionId !== sessionId || p.requestId !== null),
    );
  }

  if (payload.to === "completed" || payload.to === "errored") {
    void dispatchDoneNotification(sessionId, payload.harness, payload.to);
    return;
  }

  if (payload.to !== "waiting") return;

  // Fire immediately. The `NOTIFY_DEDUP_MS` guard inside
  // `dispatchWaitingNotification` keeps us from double-firing when a
  // PermissionRequest just ran `dispatchPermissionNotification` in the
  // same ~ms.
  void dispatchWaitingNotification(sessionId, payload.harness);
}

interface PermissionExpiredPayload {
  session_id: string | null;
  permission_key: string;
}

/**
 * Socket-server GC signal: a parked permission request expired unanswered
 * (the hook script gave up and let the harness prompt natively, or died).
 * Drop the stale pending key so the Critical badge doesn't count a prompt
 * that no longer exists, and dismiss the OS banner — it carries live
 * Allow/Deny actions, so leaving it in Notification Center leaves an armed
 * trigger for a request nothing is parked on any more. Session+kind is the
 * only dismissal granularity the OS layer offers.
 */
function handlePermissionExpired(payload: PermissionExpiredPayload): void {
  if (!payload.permission_key) return;
  clearPendingPermission(payload.permission_key);
  if (payload.session_id) void clearOsNotifications(payload.session_id, ["needs_input"]);
}

/**
 * A request was answered somewhere this module didn't see: the OS banner's
 * Allow/Deny action, the harness's own UI (OpenCode's `permission.replied`),
 * or a reply for a request the backend no longer has parked. Only the entry
 * goes — the banner is either already consumed by the action or dismissed by
 * the `waiting → !waiting` edge, and a sibling request's banner must stay.
 */
function handlePermissionResolved(payload: PermissionExpiredPayload): void {
  if (!payload.permission_key) return;
  clearPendingPermission(payload.permission_key);
}

interface NotificationClickedPayload {
  sessionId?: string | null;
}

/**
 * Install the notification center. Returns a disposer that unregisters both
 * the `agent-state-changed` listener and the OS notification click handler.
 *
 * Callers should invoke this once at app start (after the initial config
 * hydration); repeated invocations install parallel listeners and waste IPC.
 */
export async function startNotificationCenter(): Promise<UnlistenFn> {
  await ensureNotificationPermission();
  await loadNotificationConfig();

  // Seed + track window focus so the OS-banner dispatchers can suppress
  // themselves while raum is on top (the in-app Attention rail covers it).
  // Best-effort: in a non-Tauri context (vitest/jsdom) the window API may
  // throw — swallow it and leave `windowFocused` at its `false` default so
  // notifications still fire.
  let unlistenFocus: UnlistenFn = () => {};
  try {
    const win = getCurrentWindow();
    setWindowFocused(await win.isFocused());
    unlistenFocus = await win.onFocusChanged(({ payload: focused }) => {
      setWindowFocused(focused);
    });
  } catch (e) {
    console.warn("window focus tracking unavailable", e);
  }

  const unlistenState = await listen<AgentStateChangedPayload>("agent-state-changed", (ev) => {
    handleAgentStateChanged(ev.payload);
  });
  const unlistenRemoved = await listen<{ session_id: string }>("agent-session-removed", (ev) => {
    const sessionId = ev.payload.session_id;
    if (!sessionId) return;
    clearPendingPermissionsForSession(sessionId);
  });

  const unlistenPermission = await listen<NotificationEventPayload>("notification-event", (ev) => {
    void dispatchPermissionNotification(ev.payload);
  });

  const unlistenPermissionExpired = await listen<PermissionExpiredPayload>(
    "permission-expired",
    (ev) => {
      handlePermissionExpired(ev.payload);
    },
  );

  const unlistenPermissionResolved = await listen<PermissionExpiredPayload>(
    "permission-resolved",
    (ev) => {
      handlePermissionResolved(ev.payload);
    },
  );

  const unlistenPrTransition = await listen<GithubPrTransitionPayload>(
    "github-pr-transition",
    (ev) => {
      handleGithubPrTransition(ev.payload);
    },
  );

  const unlistenDeploymentTransition = await listen<GithubDeploymentTransitionPayload>(
    "github-deployment-transition",
    (ev) => {
      handleGithubDeploymentTransition(ev.payload);
    },
  );

  // §11.6 — click-to-focus. The Rust `UNUserNotificationCenterDelegate`
  // emits `notifications:clicked` with `{ sessionId }` when the user taps
  // a banner or a Notification Center entry.
  const unlistenClick = await listen<NotificationClickedPayload>("notifications:clicked", (ev) => {
    const sessionId = ev.payload.sessionId ?? "";
    void invoke("notifications_focus_main").catch(() => {
      /* best-effort */
    });
    // doppel's banners name a project, not a session: they open the chat, which speaks for every project.
    const doppelSlug = doppelBannerProject(sessionId);
    if (doppelSlug) openDoppelInbox();
    else focusSession(sessionId);
  });

  // §11.3 — mode-aware dock badge driver. Reads `badgeMode` +
  // `pendingPermissionCount` + `unreadAgentCount` so the badge stays in
  // sync with whichever verbosity level the user has picked.
  //
  // Tab-activation effect (sibling): when the user switches to a project
  // tab, every session in that project that's currently in `completed` /
  // `errored` is implicitly acknowledged — the notification has done its
  // job, the user is looking at the project. Drop the in-app
  // unread-contribution and ask the OS to remove the matching banners
  // from Notification Center. `waiting` deliberately stays sticky.
  const disposeReactive = createRoot((dispose) => {
    createEffect(() => {
      const mode = badgeMode();
      if (mode === "off") {
        syncDockBadge(0);
      } else if (mode === "critical") {
        syncDockBadge(pendingPermissionCount());
      } else {
        syncDockBadge(unreadAgentCount());
      }
    });

    createEffect(() => {
      const slug = activeProjectSlug();
      if (!slug) return;
      const records = listHarnessSessions(slug);
      for (const record of records) {
        const sessionId = record.session_id;
        if (!sessionId) continue;
        const agent = agentStore.sessions[sessionId];
        if (!agent) continue;
        if (agent.state !== "completed" && agent.state !== "errored") continue;
        markAcknowledged(sessionId);
        void clearOsNotifications(sessionId, ["done"]);
      }
    });

    return dispose;
  });

  return () => {
    unlistenState();
    unlistenRemoved();
    unlistenPermission();
    unlistenPermissionExpired();
    unlistenPermissionResolved();
    unlistenPrTransition();
    unlistenDeploymentTransition();
    unlistenClick();
    unlistenFocus();
    disposeReactive();
    lastNotifyAt.clear();
  };
}

/**
 * Surface what a harness asks for: a permission, a question, a plan. Fires
 * the OS banner (subject to `notifyBannerEnabled` and the focus gate) worded
 * by `harnessRequest`. Clicking the banner brings the pane forward via the
 * `notifications:clicked` listener; only a permission with a reply token
 * also gets Allow / Deny.
 */
async function dispatchPermissionNotification(payload: NotificationEventPayload): Promise<void> {
  if (!payload.permission_key) return;
  const isNew = addPendingPermission({
    permissionKey: payload.permission_key,
    sessionId: payload.session_id ?? null,
    requestId: payload.request_id ?? null,
    harness: payload.harness,
    receivedAt: Date.now(),
    payload: payload.payload ?? null,
  });
  // Badge/pending counters are updated above regardless. The rest of
  // this function only runs when the permission key is new AND the
  // session hasn't already notified within `NOTIFY_DEDUP_MS` (prevents
  // the back-to-back `notification-event` + `agent-state-changed` pair
  // from double-firing sound + banner).
  if (!isNew) return;
  const sessionId = payload.session_id ?? "";
  if (sessionId && shouldDedupNotify(sessionId, Date.now())) return;

  // Title carries project identity, like every agent banner; body says who
  // asks for what ("Claude wants to run a command") over the subject
  // ("rm -rf node_modules"), the same words the toast and rail show.
  const request = describeRequest(payload.payload);
  const title = projectLabel(sessionId);
  const body = [requestSentence(payload.harness, request), request.detail]
    .filter(Boolean)
    .join("\n");

  void playWaitingSound();

  // Banner master switch off → silent-with-badge. The pending-permission
  // counter already incremented above (drives the dock badge in Critical
  // mode), so the user still notices; we just don't interrupt with a
  // banner.
  if (!notifyBannerEnabled()) return;

  // Window focused → the in-app Attention rail already surfaces this. Skip
  // the OS banner to avoid a duplicate. The pending-permission counter above
  // keeps the badge accurate either way. See `windowFocused`.
  if (windowFocused()) return;

  // The request id is what puts Allow / Deny on the banner. A question or a
  // plan is answered in the harness, so its banner only opens the pane.
  await emitOsNotification(
    title,
    body,
    sessionId || null,
    "needs_input",
    isReplyable(request) ? (payload.request_id ?? null) : null,
  );
}

// ---------------------------------------------------------------------------
// Dock badge (§11.3)
// ---------------------------------------------------------------------------

let lastBadgeCount = -1;

/**
 * Push a waiting-count to the dock badge. Deduped against the
 * previous value so we don't spam the Tauri IPC bus on every re-render.
 * Callers typically wrap this in a `createEffect` that reads
 * `waitingCount()` from the terminal store.
 */
export function syncDockBadge(count: number): void {
  const value = Math.max(0, Math.trunc(count));
  if (value === lastBadgeCount) return;
  lastBadgeCount = value;
  void invoke("set_dock_badge", { count: value }).catch((e) => {
    console.warn("set_dock_badge failed", e);
  });
}

// ---------------------------------------------------------------------------
// Test-only helpers
// ---------------------------------------------------------------------------

/** @internal — reset every bit of module state so tests don't bleed. */
export function __resetNotificationCenterForTests(): void {
  lastNotifyAt.clear();
  setPermissionState("unknown");
  setNotificationBundleId("");
  setNotificationDevMode(false);
  setNotificationStateNote(null);
  lastBadgeCount = -1;
  setPendingPermissions([]);
  setBadgeMode("all_unread");
  setNotifyOnWaiting(true);
  setNotifyOnDone(true);
  setNotifyBannerEnabled(true);
  setWindowFocused(false);
  __resetGithubAttentionForTests();
}

/** @internal — drive the `github-pr-transition` handler without Tauri IPC. */
export function __handleGithubPrTransitionForTests(payload: GithubPrTransitionPayload): void {
  handleGithubPrTransition(payload);
}

/** @internal — drive the `github-deployment-transition` handler from tests. */
export function __handleGithubDeploymentTransitionForTests(
  payload: GithubDeploymentTransitionPayload,
): void {
  handleGithubDeploymentTransition(payload);
}

/** @internal — drive the window-focus signal without a Tauri runtime. */
export function __setWindowFocusedForTests(focused: boolean): void {
  setWindowFocused(focused);
}

/** @internal — hand the event handler directly so tests don't need Tauri IPC. */
export function __handleAgentStateChangedForTests(payload: AgentStateChangedPayload): void {
  handleAgentStateChanged(payload);
}

/** @internal — directly invoke the permission-event handler from tests. */
export async function __handleNotificationEventForTests(
  payload: NotificationEventPayload,
): Promise<void> {
  await dispatchPermissionNotification(payload);
}

/** @internal — clear every pending permission owned by `sessionId`. */
export function __handleSessionRemovedForTests(sessionId: string): void {
  clearPendingPermissionsForSession(sessionId);
}

/** @internal — drive the socket sweeper's expiry handler from tests. */
export function __handlePermissionExpiredForTests(payload: PermissionExpiredPayload): void {
  handlePermissionExpired(payload);
}

/** @internal — drive the backend's "answered elsewhere" handler from tests. */
export function __handlePermissionResolvedForTests(payload: PermissionExpiredPayload): void {
  handlePermissionResolved(payload);
}

/** @internal — mark a pending permission as cleared for tests. */
export function __clearPendingPermissionForTests(permissionKey: string): void {
  clearPendingPermission(permissionKey);
}
