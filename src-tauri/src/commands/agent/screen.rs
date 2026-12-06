//! Screen watcher: keeps agent state honest against what the pane shows.
//!
//! Hooks report what a harness chose to tell raum. This task reads the pane
//! itself ([`raum_core::harness::screen`]) and applies the one rule that
//! makes the combination robust: **what is visible on screen overrides what
//! a hook claimed.**
//!
//! * A dialog is visible while the machine thinks a turn is running → the
//!   session is Waiting, whether or not any hook said so.
//! * The machine is Waiting (or a permission request is parked) but the pane
//!   visibly shows no dialog → the prompt was answered or dismissed in the
//!   harness's own TUI. No harness reports that; the parked request is
//!   retired and the session leaves Waiting.
//! * Codex visibly shows a running turn while raum has it as Idle or
//!   Completed → recover Working even when the start hook was missed. Only
//!   a rule that sees the turn itself counts (the timer line); the title
//!   spinner also turns while Codex starts up.
//!
//! Sampling is driven by output, never by a free-running poll: a pane is
//! read only after it drew something, and a working pane only once it went
//! quiet (a dialog stops the stream). An idle fleet costs nothing; a batch
//! of dirty panes costs one tmux invocation.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use raum_core::agent::{AgentKind, AgentState};
use raum_core::agent_state::AgentStateChanged;
use raum_core::harness::screen::{ScreenReading, ScreenRules, ScreenState};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tracing::{debug, warn};

use crate::commands::harness_runtime::harness_wire_name;
use crate::commands::permission::emit_permission_expired;

/// How often the watcher looks for panes that need a reading.
const WATCH_INTERVAL: Duration = Duration::from_millis(250);
/// Minimum spacing between two readings of the same pane.
const MIN_SAMPLE_GAP: Duration = Duration::from_millis(400);
/// A working pane is read once its output has been quiet this long.
const WORKING_QUIET: Duration = Duration::from_millis(500);
/// Consecutive "no dialog" readings needed before anything is cleared. One
/// reading can land between the hook firing and the dialog being drawn.
const CLEAR_CONFIRMATIONS: u8 = 2;
/// A freshly parked request is not judged against the screen until it has
/// been parked this long — the harness needs a moment to draw its dialog.
const PARKED_GRACE: Duration = Duration::from_millis(1500);

/// `RAUM_SCREEN_STATE=off` disables the watcher (hooks-only behaviour).
fn screen_state_enabled() -> bool {
    !std::env::var("RAUM_SCREEN_STATE").is_ok_and(|v| v.eq_ignore_ascii_case("off"))
}

/// What the rest of raum currently believes about one session.
#[derive(Debug, Clone, Copy)]
struct Observed {
    kind: AgentKind,
    state: AgentState,
    /// Permission requests parked on the hook socket for this session.
    parked: usize,
    /// When the pane last produced output, if it ever did.
    activity: Option<Instant>,
}

impl Observed {
    fn can_recover_working(self) -> bool {
        self.kind == AgentKind::Codex
            && self.parked == 0
            && matches!(self.state, AgentState::Idle | AgentState::Completed)
    }
}

/// Per-session sampling memory.
#[derive(Debug, Default)]
struct Track {
    sampled_at: Option<Instant>,
    /// The pane's activity stamp at the last reading; newer output = dirty.
    sampled_activity: Option<Instant>,
    clear_streak: u8,
    /// A confirmation reading is owed even if the pane draws nothing more.
    recheck: bool,
    parked_since: Option<Instant>,
}

/// What a reading asks the app to do.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Dialog visible on a pane believed to be working: enter Waiting.
    Block { prompt: Option<String> },
    /// The parked requests of this session are stale: retire them.
    EvictParked,
    /// No dialog visible on a Waiting pane: leave Waiting.
    Unblock { working: bool },
    /// A visible Codex turn is missing its Working state.
    RecoverWorking,
}

impl Track {
    /// Whether the pane should be read this round. Also keeps
    /// `parked_since` current, so call it every round.
    fn wants_sample(&mut self, obs: Observed, now: Instant) -> bool {
        if obs.parked == 0 {
            self.parked_since = None;
        } else if self.parked_since.is_none() {
            self.parked_since = Some(now);
        }
        let spaced = self
            .sampled_at
            .is_none_or(|t| now.saturating_duration_since(t) >= MIN_SAMPLE_GAP);
        if !spaced {
            return false;
        }
        let dirty = match (obs.activity, self.sampled_activity) {
            (Some(latest), Some(seen)) => latest > seen,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if obs.state == AgentState::Waiting || obs.parked > 0 {
            // Never read yet (e.g. a Waiting state restored at launch):
            // check once even if the pane has drawn nothing since.
            return dirty || self.recheck || self.sampled_at.is_none();
        }
        dirty
            && (obs.can_recover_working()
                || (obs.state == AgentState::Working
                    && obs
                        .activity
                        .is_some_and(|a| now.saturating_duration_since(a) >= WORKING_QUIET)))
    }

    fn mark_sampled(&mut self, obs: Observed, now: Instant) {
        self.sampled_at = Some(now);
        self.sampled_activity = obs.activity;
    }

    /// Turn one reading into actions. `obs` is the belief the reading was
    /// taken against.
    fn decide(
        &mut self,
        rules: &ScreenRules,
        obs: Observed,
        reading: &ScreenReading,
        now: Instant,
    ) -> Vec<Action> {
        let (state, turn, prompt) = match reading {
            ScreenReading::State {
                state,
                turn,
                prompt,
                ..
            } => (*state, *turn, prompt.clone()),
            ScreenReading::Uncertain => {
                self.clear_streak = 0;
                self.recheck = false;
                return Vec::new();
            }
        };
        if state == ScreenState::Blocked {
            self.clear_streak = 0;
            self.recheck = false;
            return if obs.state == AgentState::Working {
                vec![Action::Block { prompt }]
            } else {
                Vec::new()
            };
        }
        let something_to_clear = obs.state == AgentState::Waiting || obs.parked > 0;
        if !something_to_clear || !rules.clears_waiting {
            self.clear_streak = 0;
            self.recheck = false;
            // A busy harness is not a turn: Codex spins its title while it
            // starts up, before anybody typed anything.
            if obs.can_recover_working() && turn {
                return vec![Action::RecoverWorking];
            }
            return Vec::new();
        }
        self.clear_streak = self.clear_streak.saturating_add(1);
        if self.clear_streak < CLEAR_CONFIRMATIONS {
            self.recheck = true;
            return Vec::new();
        }
        self.recheck = false;
        let mut actions = Vec::new();
        if obs.parked > 0 {
            if !rules.dialog_shown_while_hook_parked {
                // The harness draws nothing while raum holds its hook, so an
                // empty screen says nothing about the parked request — and
                // the session is Waiting on exactly that request. Start
                // counting afresh once the hook lets go: the harness then
                // needs a moment to draw its own prompt.
                self.clear_streak = 0;
                return actions;
            }
            let settled = self
                .parked_since
                .is_some_and(|t| now.saturating_duration_since(t) >= PARKED_GRACE);
            if !settled {
                self.recheck = true;
                return actions;
            }
            actions.push(Action::EvictParked);
        }
        if obs.state == AgentState::Waiting {
            actions.push(Action::Unblock {
                working: state == ScreenState::Working,
            });
        }
        self.clear_streak = 0;
        actions
    }
}

/// Compiled rules per harness, loaded once.
struct RuleBook {
    claude_code: Option<ScreenRules>,
    codex: Option<ScreenRules>,
    opencode: Option<ScreenRules>,
}

impl RuleBook {
    fn load() -> Self {
        let dir = raum_core::paths::config_root().join("screen-rules");
        Self {
            claude_code: ScreenRules::load(AgentKind::ClaudeCode, &dir),
            codex: ScreenRules::load(AgentKind::Codex, &dir),
            opencode: ScreenRules::load(AgentKind::OpenCode, &dir),
        }
    }

    fn for_kind(&self, kind: AgentKind) -> Option<&ScreenRules> {
        match kind {
            AgentKind::ClaudeCode => self.claude_code.as_ref(),
            AgentKind::Codex => self.codex.as_ref(),
            AgentKind::OpenCode => self.opencode.as_ref(),
            AgentKind::Shell => None,
        }
    }
}

/// Spawn the screen watcher. Idempotent.
pub fn spawn_screen_watch<R: Runtime>(app: &AppHandle<R>) {
    static SPAWNED: OnceLock<()> = OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    if !screen_state_enabled() {
        tracing::info!("screen watcher disabled via RAUM_SCREEN_STATE=off");
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let rules = RuleBook::load();
        let mut tracks: HashMap<String, Track> = HashMap::new();
        let mut interval = tokio::time::interval(WATCH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            watch_round(&app, &rules, &mut tracks).await;
        }
    });
}

async fn watch_round<R: Runtime>(
    app: &AppHandle<R>,
    rules: &RuleBook,
    tracks: &mut HashMap<String, Track>,
) {
    let state: tauri::State<'_, crate::state::AppHandleState> = app.state();
    let targets = match state.agents.lock() {
        Ok(registry) => registry.screen_targets(),
        Err(_) => return,
    };
    tracks.retain(|sid, _| targets.iter().any(|(id, _, _)| id == sid));
    if targets.is_empty() {
        return;
    }
    let pending = state
        .event_socket
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|h| h.pending.clone()));
    let activity = state.session_activity.snapshot();
    let now = Instant::now();

    let mut due = Vec::new();
    for (sid, kind, agent_state) in targets {
        if rules.for_kind(kind).is_none() {
            continue;
        }
        let obs = Observed {
            kind,
            state: agent_state,
            parked: pending.as_ref().map_or(0, |p| p.parked_for_session(&sid)),
            activity: activity.get(sid.as_str()).copied(),
        };
        if tracks
            .entry(sid.clone())
            .or_default()
            .wants_sample(obs, now)
        {
            due.push((sid, obs));
        }
    }
    if due.is_empty() {
        return;
    }

    let tmux = state.tmux.clone();
    let ids: Vec<String> = due.iter().map(|(sid, _)| sid.clone()).collect();
    // `capture_screens` reads each session's lead pane, never a helper pane
    // a tool split into raum's window and made active.
    let screens = tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        tmux.capture_screens(&refs)
    })
    .await;
    let screens = match screens {
        Ok(Ok(screens)) => screens,
        Ok(Err(error)) => {
            debug!(%error, "screen watcher: capture failed");
            return;
        }
        Err(_) => return,
    };

    for (sid, obs) in due {
        let kind = obs.kind;
        let (Some(screen), Some(rules), Some(track)) = (
            screens.get(&sid),
            rules.for_kind(kind),
            tracks.get_mut(&sid),
        ) else {
            continue;
        };
        track.mark_sampled(obs, now);
        let reading = rules.read(&screen.title, &screen.text);
        if let Ok(mut registry) = state.agents.lock() {
            registry.set_screen_state(&sid, reading.state());
        }
        let actions = track.decide(rules, obs, &reading, now);
        if actions.is_empty() {
            continue;
        }
        debug!(session_id = %sid, ?reading, ?actions, "screen watcher: acting on reading");
        for action in actions {
            apply(app, &sid, kind, obs, action, pending.as_ref());
        }
    }
}

fn apply<R: Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    kind: AgentKind,
    obs: Observed,
    action: Action,
    pending: Option<&raum_hooks::PendingRequests>,
) {
    let state: tauri::State<'_, crate::state::AppHandleState> = app.state();
    let transition = |f: &dyn Fn(&mut super::AgentRegistry) -> Option<AgentStateChanged>| {
        let change = state.agents.lock().ok().and_then(|mut r| f(&mut r));
        if let Some(change) = change.clone() {
            // Broadcast only — the bridge task persists and emits, exactly
            // as for hook- and silence-driven transitions.
            let _ = state.agent_events.tx.send(change);
        }
        change
    };
    match action {
        Action::Block { prompt } => {
            let changed = transition(&|r| r.on_screen_blocked(session_id)).is_some();
            // A parked request already put a replyable row in the UI; the
            // screen only announces prompts nothing else reported.
            if changed && obs.parked == 0 {
                let payload = serde_json::json!({
                    "harness": harness_wire_name(kind),
                    "event": "PermissionRequest",
                    "source": "screen",
                    "session_id": session_id,
                    "request_id": serde_json::Value::Null,
                    "permission_key": format!("screen:{session_id}"),
                    "payload": {
                        "tool_name": "Prompt",
                        "tool_input": { "description": prompt.unwrap_or_default() },
                    },
                });
                if let Err(error) = app.emit("notification-event", &payload) {
                    warn!(%error, "screen watcher: notification-event emit failed");
                }
            }
        }
        Action::EvictParked => {
            let Some(pending) = pending else { return };
            for key in pending.evict_session(session_id) {
                debug!(?key, "screen watcher: parked request no longer on screen");
                emit_permission_expired(app, key.session_id.as_deref(), &key.request_id);
            }
        }
        Action::Unblock { working } => {
            transition(&|r| r.on_screen_unblocked(session_id, working));
        }
        Action::RecoverWorking => {
            transition(&|r| r.on_screen_working(session_id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude() -> ScreenRules {
        ScreenRules::builtin(AgentKind::ClaudeCode).unwrap()
    }

    fn reading(state: ScreenState) -> ScreenReading {
        ScreenReading::State {
            state,
            rule: "t".into(),
            turn: false,
            prompt: None,
        }
    }

    fn obs(state: AgentState, parked: usize, activity: Option<Instant>) -> Observed {
        Observed {
            kind: AgentKind::ClaudeCode,
            state,
            parked,
            activity,
        }
    }

    #[test]
    fn idle_claude_and_streaming_working_panes_are_not_sampled() {
        let t0 = Instant::now();
        let mut track = Track::default();
        assert!(!track.wants_sample(obs(AgentState::Idle, 0, Some(t0)), t0));
        assert!(!track.wants_sample(obs(AgentState::Completed, 0, Some(t0)), t0));
        // Working and still drawing: wait for it to go quiet.
        let later = t0 + Duration::from_millis(100);
        assert!(!track.wants_sample(obs(AgentState::Working, 0, Some(t0)), later));
        let quiet = t0 + WORKING_QUIET;
        assert!(track.wants_sample(obs(AgentState::Working, 0, Some(t0)), quiet));
        // Read once per quiet period.
        track.mark_sampled(obs(AgentState::Working, 0, Some(t0)), quiet);
        assert!(!track.wants_sample(
            obs(AgentState::Working, 0, Some(t0)),
            quiet + Duration::from_secs(5)
        ));
    }

    #[test]
    fn visible_codex_timer_recovers_a_missed_start_or_premature_completion() {
        let rules = ScreenRules::builtin(AgentKind::Codex).unwrap();
        let working = rules.read("host.local", "• Working (1m 53s • esc to interrupt)\n\n› ");
        let idle = rules.read("host.local", "› Ask Codex to do anything");
        // Codex spins its title while it starts up: busy, but no turn.
        let starting = rules.read("⠴ raum", "› Ask Codex to do anything");
        let now = Instant::now();
        for state in [AgentState::Idle, AgentState::Completed] {
            let mut registry = super::super::AgentRegistry::with_defaults();
            registry.register_machine(
                raum_core::agent_state::AgentStateMachine::new(
                    raum_core::agent::SessionId::new("codex"),
                    AgentKind::Codex,
                )
                .with_initial_state(state),
            );
            let mut track = Track::default();
            let observed = Observed {
                kind: AgentKind::Codex,
                ..obs(state, 0, Some(now))
            };
            assert!(track.wants_sample(observed, now));
            track.mark_sampled(observed, now);
            assert!(!track.wants_sample(observed, now + MIN_SAMPLE_GAP));
            assert!(track.decide(&rules, observed, &idle, now).is_empty());
            assert!(track.decide(&rules, observed, &starting, now).is_empty());
            assert_eq!(
                track.decide(&rules, observed, &working, now),
                vec![Action::RecoverWorking]
            );
            let change = registry.on_screen_working("codex").unwrap();
            assert_eq!(change.from, state);
            assert_eq!(change.to, AgentState::Working);
            let parked = Observed {
                parked: 1,
                ..observed
            };
            assert!(track.decide(&rules, parked, &working, now).is_empty());
        }
    }

    #[test]
    fn waiting_pane_is_read_once_then_only_when_it_draws() {
        let t0 = Instant::now();
        let mut track = Track::default();
        let waiting = obs(AgentState::Waiting, 0, None);
        assert!(
            track.wants_sample(waiting, t0),
            "restored Waiting is checked once"
        );
        track.mark_sampled(waiting, t0);
        assert!(!track.wants_sample(waiting, t0 + Duration::from_secs(10)));
        let drew = obs(AgentState::Waiting, 0, Some(t0 + Duration::from_secs(11)));
        assert!(track.wants_sample(drew, t0 + Duration::from_secs(11)));
    }

    #[test]
    fn visible_dialog_blocks_a_working_pane_only() {
        let now = Instant::now();
        let mut track = Track::default();
        let blocked = ScreenReading::State {
            state: ScreenState::Blocked,
            rule: "t".into(),
            turn: false,
            prompt: Some("Do you want to proceed?".into()),
        };
        assert_eq!(
            track.decide(&claude(), obs(AgentState::Working, 0, None), &blocked, now),
            vec![Action::Block {
                prompt: Some("Do you want to proceed?".into())
            }]
        );
        for state in [AgentState::Idle, AgentState::Completed, AgentState::Waiting] {
            assert!(
                track
                    .decide(&claude(), obs(state, 0, None), &blocked, now)
                    .is_empty()
            );
        }
    }

    /// The reported bug: answered in Claude Code's own dialog, the request
    /// stays parked. Two readings without a dialog, past the grace period,
    /// retire it and end Waiting.
    #[test]
    fn answered_in_tui_retires_parked_request_after_confirmation() {
        let t0 = Instant::now();
        let mut track = Track::default();
        let waiting = obs(AgentState::Waiting, 1, Some(t0));
        assert!(track.wants_sample(waiting, t0));
        let working = reading(ScreenState::Working);
        // First reading: not yet confirmed.
        assert!(track.decide(&claude(), waiting, &working, t0).is_empty());
        assert!(track.recheck);
        // Confirmed, but the request was parked a moment ago.
        let soon = t0 + MIN_SAMPLE_GAP;
        assert!(track.decide(&claude(), waiting, &working, soon).is_empty());
        let settled = t0 + PARKED_GRACE;
        assert_eq!(
            track.decide(&claude(), waiting, &working, settled),
            vec![Action::EvictParked, Action::Unblock { working: true }]
        );
    }

    #[test]
    fn a_dialog_reading_resets_the_confirmation() {
        let t0 = Instant::now();
        let mut track = Track::default();
        let waiting = obs(AgentState::Waiting, 0, Some(t0));
        assert!(
            track
                .decide(&claude(), waiting, &reading(ScreenState::Idle), t0)
                .is_empty()
        );
        assert!(
            track
                .decide(&claude(), waiting, &reading(ScreenState::Blocked), t0)
                .is_empty()
        );
        assert!(
            track
                .decide(&claude(), waiting, &ScreenReading::Uncertain, t0)
                .is_empty()
        );
        assert!(
            track
                .decide(&claude(), waiting, &reading(ScreenState::Idle), t0)
                .is_empty()
        );
        assert_eq!(
            track.decide(&claude(), waiting, &reading(ScreenState::Idle), t0),
            vec![Action::Unblock { working: false }]
        );
    }

    /// Codex draws no dialog while raum holds its hook: a working-looking
    /// screen must not retire the request or end Waiting.
    #[test]
    fn hook_gated_harness_keeps_parked_requests() {
        let codex = ScreenRules::builtin(AgentKind::Codex).unwrap();
        let t0 = Instant::now();
        let mut track = Track::default();
        let waiting = Observed {
            kind: AgentKind::Codex,
            ..obs(AgentState::Waiting, 1, Some(t0))
        };
        track.wants_sample(waiting, t0);
        let late = t0 + Duration::from_secs(30);
        for _ in 0..4 {
            assert!(
                track
                    .decide(&codex, waiting, &reading(ScreenState::Working), late)
                    .is_empty()
            );
        }
        // Once nothing is parked, the same reading ends Waiting.
        let free = Observed {
            parked: 0,
            ..waiting
        };
        track.wants_sample(free, late);
        let mut out = Vec::new();
        for _ in 0..2 {
            out = track.decide(&codex, free, &reading(ScreenState::Working), late);
        }
        assert_eq!(out, vec![Action::Unblock { working: true }]);
    }

    #[test]
    fn event_authoritative_harness_is_never_cleared_by_the_screen() {
        let opencode = ScreenRules::builtin(AgentKind::OpenCode).unwrap();
        let now = Instant::now();
        let mut track = Track::default();
        let waiting = obs(AgentState::Waiting, 0, None);
        for _ in 0..3 {
            assert!(
                track
                    .decide(&opencode, waiting, &reading(ScreenState::Working), now)
                    .is_empty()
            );
        }
    }
}
