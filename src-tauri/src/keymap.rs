//! §12.1–12.3 — the default keymap plus the user-override merge layer.
//!
//! The default keymap is a compile-time table keyed by stable action name.
//! [`merged_keymap`] layers `~/.config/raum/keybindings.toml` on top: valid
//! overrides replace the default accelerator for the matching action, invalid
//! or unknown entries are logged via `tracing::warn!` and dropped so a broken
//! user file never takes the app down.
//!
//! Every action is app-level: the frontend keymap provider handles it while
//! raum's window has focus. raum registers no system-wide shortcuts.

use raum_core::config::Keybindings;
use raum_core::store::ConfigStore;
use serde::Serialize;
use tracing::warn;

/// One row in the keymap: a stable action name, the accelerator that triggers
/// it, and a human-readable description (Settings → Keybindings).
///
/// Owned strings (not `&'static str`) so [`merged_keymap`] can substitute a
/// user override without cloning the world.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeymapEntry {
    pub action: String,
    pub accelerator: String,
    pub description: String,
}

/// Internal table of defaults. `&'static str` tuples keep the data in `.rodata`;
/// callers convert to owned [`KeymapEntry`] as needed.
const DEFAULTS: &[(&str, &str, &str)] = &[
    // ---- spawn ------------------------------------------------------------
    ("spawn-shell", "CmdOrCtrl+Shift+T", "Spawn a shell pane"),
    (
        "spawn-claude-code",
        "CmdOrCtrl+Shift+C",
        "Spawn a Claude Code pane",
    ),
    ("spawn-codex", "CmdOrCtrl+Shift+X", "Spawn a Codex pane"),
    (
        "spawn-opencode",
        "CmdOrCtrl+Shift+O",
        "Spawn an OpenCode pane",
    ),
    // ---- top-row navigation ----------------------------------------------
    (
        "cycle-tab-next",
        "CmdOrCtrl+Shift+]",
        "Cycle to next top-row tab",
    ),
    (
        "cycle-tab-prev",
        "CmdOrCtrl+Shift+[",
        "Cycle to previous top-row tab",
    ),
    (
        "select-project-1",
        "CmdOrCtrl+Shift+1",
        "Select project tab 1",
    ),
    (
        "select-project-2",
        "CmdOrCtrl+Shift+2",
        "Select project tab 2",
    ),
    (
        "select-project-3",
        "CmdOrCtrl+Shift+3",
        "Select project tab 3",
    ),
    (
        "select-project-4",
        "CmdOrCtrl+Shift+4",
        "Select project tab 4",
    ),
    (
        "select-project-5",
        "CmdOrCtrl+Shift+5",
        "Select project tab 5",
    ),
    (
        "select-project-6",
        "CmdOrCtrl+Shift+6",
        "Select project tab 6",
    ),
    (
        "select-project-7",
        "CmdOrCtrl+Shift+7",
        "Select project tab 7",
    ),
    (
        "select-project-8",
        "CmdOrCtrl+Shift+8",
        "Select project tab 8",
    ),
    (
        "select-project-9",
        "CmdOrCtrl+Shift+9",
        "Select project tab 9",
    ),
    ("select-filter-active", "CmdOrCtrl+1", "Filter: Active"),
    (
        "select-filter-needs-input",
        "CmdOrCtrl+2",
        "Filter: Needs input",
    ),
    ("select-filter-recent", "CmdOrCtrl+3", "Filter: Recent"),
    // ---- panes ------------------------------------------------------------
    ("focus-pane-1", "CmdOrCtrl+Alt+1", "Focus pane 1"),
    ("focus-pane-2", "CmdOrCtrl+Alt+2", "Focus pane 2"),
    ("focus-pane-3", "CmdOrCtrl+Alt+3", "Focus pane 3"),
    ("focus-pane-4", "CmdOrCtrl+Alt+4", "Focus pane 4"),
    ("focus-pane-5", "CmdOrCtrl+Alt+5", "Focus pane 5"),
    ("focus-pane-6", "CmdOrCtrl+Alt+6", "Focus pane 6"),
    ("focus-pane-7", "CmdOrCtrl+Alt+7", "Focus pane 7"),
    ("focus-pane-8", "CmdOrCtrl+Alt+8", "Focus pane 8"),
    ("focus-pane-9", "CmdOrCtrl+Alt+9", "Focus pane 9"),
    ("cycle-focus-forward", "CmdOrCtrl+]", "Cycle focus forward"),
    ("cycle-focus-back", "CmdOrCtrl+[", "Cycle focus back"),
    (
        "maximize-pane",
        "CmdOrCtrl+Shift+M",
        "Toggle maximize the focused pane",
    ),
    (
        "reset-harness",
        "CmdOrCtrl+Shift+R",
        "Reset focused pane (new session, same harness)",
    ),
    (
        "new-tab-same-harness",
        "CmdOrCtrl+T",
        "New tab in focused pane (same harness)",
    ),
    // ---- grid: split & layout management ----------------------------------
    (
        "split-pane-right",
        "CmdOrCtrl+D",
        "Split the focused pane to the right",
    ),
    (
        "split-pane-down",
        "CmdOrCtrl+Shift+D",
        "Split the focused pane downward",
    ),
    ("close-pane", "CmdOrCtrl+Shift+W", "Close the focused pane"),
    (
        "minimize-pane",
        "CmdOrCtrl+Shift+H",
        "Minimize the focused pane",
    ),
    (
        "undo-layout",
        "CmdOrCtrl+Shift+Z",
        "Undo the last layout change",
    ),
    // ---- grid: spatial focus & movement -----------------------------------
    (
        "focus-pane-left",
        "CmdOrCtrl+Alt+Left",
        "Focus the pane to the left",
    ),
    (
        "focus-pane-right",
        "CmdOrCtrl+Alt+Right",
        "Focus the pane to the right",
    ),
    ("focus-pane-up", "CmdOrCtrl+Alt+Up", "Focus the pane above"),
    (
        "focus-pane-down",
        "CmdOrCtrl+Alt+Down",
        "Focus the pane below",
    ),
    (
        "move-pane-left",
        "CmdOrCtrl+Alt+Shift+Left",
        "Move the focused pane left",
    ),
    (
        "move-pane-right",
        "CmdOrCtrl+Alt+Shift+Right",
        "Move the focused pane right",
    ),
    (
        "move-pane-up",
        "CmdOrCtrl+Alt+Shift+Up",
        "Move the focused pane up",
    ),
    (
        "move-pane-down",
        "CmdOrCtrl+Alt+Shift+Down",
        "Move the focused pane down",
    ),
    (
        "grow-pane",
        "CmdOrCtrl+Alt+Equal",
        "Grow the focused pane (resize divider)",
    ),
    (
        "shrink-pane",
        "CmdOrCtrl+Alt+Minus",
        "Shrink the focused pane (resize divider)",
    ),
    // ---- fleet / broadcast ------------------------------------------------
    (
        "toggle-broadcast",
        "CmdOrCtrl+Shift+I",
        "Toggle broadcast (type to all synced panes)",
    ),
    (
        "focus-next-waiting",
        "CmdOrCtrl+Shift+J",
        "Focus the next pane waiting for input",
    ),
    // ---- chrome -----------------------------------------------------------
    ("toggle-sidebar", "CmdOrCtrl+B", "Collapse/expand sidebar"),
    (
        "open-doppel",
        "CmdOrCtrl+Shift+L",
        "Open doppel's inbox and focus the message box",
    ),
    ("global-search", "CmdOrCtrl+F", "Global search"),
    ("spotlight", "CmdOrCtrl+.", "Open spotlight dock"),
    ("reload", "CmdOrCtrl+R", "Reload the app UI"),
    // ---- worktrees --------------------------------------------------------
    ("new-worktree", "CmdOrCtrl+Shift+N", "Create a new worktree"),
];

/// Return the built-in default keymap as owned [`KeymapEntry`] values.
#[must_use]
pub fn default_keymap() -> Vec<KeymapEntry> {
    DEFAULTS
        .iter()
        .map(|(action, accel, desc)| KeymapEntry {
            action: (*action).to_string(),
            accelerator: (*accel).to_string(),
            description: (*desc).to_string(),
        })
        .collect()
}

/// Tauri accelerator validator.
///
/// A conservative parser that accepts the Tauri accelerator grammar: one or
/// more modifier tokens (`Cmd`, `Command`, `Super`, `Meta`, `Ctrl`, `Control`,
/// `CmdOrCtrl`, `CommandOrControl`, `Alt`, `Option`, `AltGr`, `Shift`) joined
/// by `+`, followed by exactly one key token.
///
/// This is intentionally strict in order to reject obvious garbage like
/// `"nope"` at config-load time, before it reaches the frontend keymap.
#[must_use]
pub fn is_valid_accelerator(input: &str) -> bool {
    let s = input.trim();
    if s.is_empty() {
        return false;
    }
    let mut key: Option<&str> = None;
    for token in s.split('+') {
        let token = token.trim();
        if token.is_empty() {
            return false;
        }
        if is_modifier_token(token) {
            continue;
        }
        // First non-modifier becomes the key; any further non-modifier token
        // is a parse error.
        if key.is_some() {
            return false;
        }
        if !is_key_token(token) {
            return false;
        }
        key = Some(token);
    }
    key.is_some()
}

fn is_modifier_token(s: &str) -> bool {
    matches!(
        s,
        "Cmd"
            | "Command"
            | "Super"
            | "Meta"
            | "Ctrl"
            | "Control"
            | "CmdOrCtrl"
            | "CommandOrControl"
            | "Alt"
            | "Option"
            | "AltGr"
            | "Shift"
    )
}

fn is_key_token(s: &str) -> bool {
    // Single characters (letters, digits, punctuation) are always accepted.
    if s.chars().count() == 1 {
        return true;
    }
    // Named keys recognised by the Tauri accelerator grammar.
    matches!(
        s,
        "Up" | "Down"
            | "Left"
            | "Right"
            | "Space"
            | "Tab"
            | "Enter"
            | "Return"
            | "Escape"
            | "Esc"
            | "Backspace"
            | "Delete"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
            | "Insert"
            | "CapsLock"
            | "NumLock"
            | "ScrollLock"
            | "PrintScreen"
            | "Pause"
            | "F1"
            | "F2"
            | "F3"
            | "F4"
            | "F5"
            | "F6"
            | "F7"
            | "F8"
            | "F9"
            | "F10"
            | "F11"
            | "F12"
            | "F13"
            | "F14"
            | "F15"
            | "F16"
            | "F17"
            | "F18"
            | "F19"
            | "F20"
            | "F21"
            | "F22"
            | "F23"
            | "F24"
            | "Plus"
            | "Minus"
            | "Equal"
            | "Comma"
            | "Period"
            | "Slash"
            | "Backslash"
            | "Semicolon"
            | "Quote"
            | "BracketLeft"
            | "BracketRight"
            | "Backquote"
    )
}

/// Merge a [`Keybindings`] override map onto the defaults.
///
/// Rules:
/// * Each override maps an action name to an accelerator string.
/// * Unknown action names are logged at WARN level and ignored.
/// * Invalid accelerators are logged at WARN level and ignored; the default
///   accelerator for that action stays in place.
/// * Valid overrides replace the accelerator for the matching action.
fn merge_overrides(defaults: Vec<KeymapEntry>, kb: &Keybindings) -> Vec<KeymapEntry> {
    let mut out = defaults;
    for (action, accel) in &kb.overrides {
        let Some(entry) = out.iter_mut().find(|e| &e.action == action) else {
            warn!(
                action = %action,
                accelerator = %accel,
                "keybindings.toml: unknown action; ignoring"
            );
            continue;
        };
        if !is_valid_accelerator(accel) {
            warn!(
                action = %action,
                accelerator = %accel,
                "keybindings.toml: invalid accelerator; keeping default"
            );
            continue;
        }
        entry.accelerator.clone_from(accel);
    }
    out
}

/// §12.2 — return the keymap with the user's `keybindings.toml` merged over
/// the defaults. Used by the `keymap_get_effective` Tauri command.
#[must_use]
pub fn merged_keymap(store: &ConfigStore) -> Vec<KeymapEntry> {
    let defaults = default_keymap();
    match store.read_keybindings() {
        Ok(kb) => merge_overrides(defaults, &kb),
        Err(e) => {
            warn!(error = %e, "failed to read keybindings.toml; using defaults");
            defaults
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use raum_core::config::Keybindings;
    use std::collections::BTreeMap;
    use tempfile::tempdir;
    use tracing_test::traced_test;

    // ---- accelerator validation ------------------------------------------

    #[test]
    fn valid_accelerators_accepted() {
        assert!(is_valid_accelerator("CmdOrCtrl+Shift+T"));
        assert!(is_valid_accelerator("CmdOrCtrl+/"));
        assert!(is_valid_accelerator("Ctrl+Tab"));
        assert!(is_valid_accelerator("Alt+F4"));
        assert!(is_valid_accelerator("CmdOrCtrl+Alt+Right"));
        assert!(is_valid_accelerator("Shift+["));
    }

    #[test]
    fn invalid_accelerators_rejected() {
        assert!(!is_valid_accelerator(""));
        assert!(!is_valid_accelerator("   "));
        assert!(!is_valid_accelerator("nope"));
        assert!(!is_valid_accelerator("CmdOrCtrl+"));
        assert!(!is_valid_accelerator("+T"));
        assert!(!is_valid_accelerator("CmdOrCtrl+T+U")); // two keys
        assert!(!is_valid_accelerator("CmdOrCtrl+Shift")); // no key at all
        assert!(!is_valid_accelerator("CmdOrCtrl+Shift+NotAKey"));
    }

    // ---- defaults cover every documented action --------------------------

    #[test]
    fn defaults_contain_every_spec_action() {
        let defaults = default_keymap();
        let actions: Vec<&str> = defaults.iter().map(|e| e.action.as_str()).collect();
        for needed in [
            // spec.md "Default keymap"
            "spawn-shell",
            "spawn-claude-code",
            "spawn-codex",
            "spawn-opencode",
            "cycle-tab-next",
            "cycle-tab-prev",
            "select-project-1",
            "select-project-9",
            "select-filter-active",
            "select-filter-needs-input",
            "select-filter-recent",
            "focus-pane-1",
            "focus-pane-9",
            "cycle-focus-forward",
            "cycle-focus-back",
            "toggle-sidebar",
            "open-doppel",
            "new-worktree",
            "maximize-pane",
            "global-search",
            "spotlight",
            "reload",
            // grid: split, layout-management, spatial focus/move, resize
            "split-pane-right",
            "split-pane-down",
            "close-pane",
            "minimize-pane",
            "undo-layout",
            "focus-pane-left",
            "focus-pane-right",
            "focus-pane-up",
            "focus-pane-down",
            "move-pane-left",
            "move-pane-right",
            "move-pane-up",
            "move-pane-down",
            "grow-pane",
            "shrink-pane",
            // fleet / broadcast
            "toggle-broadcast",
            "focus-next-waiting",
        ] {
            assert!(actions.contains(&needed), "missing action `{needed}`");
        }
    }

    /// The reset-harness binding is destructive (drops the running session),
    /// so it must NOT sit on the universal reload chord; reload owns the bare
    /// `CmdOrCtrl+R` and reset-harness lives on the shifted variant.
    #[test]
    fn reset_harness_and_reload_accelerators_are_swapped_safely() {
        let map = default_keymap();
        let by = |action: &str| {
            map.iter()
                .find(|e| e.action == action)
                .unwrap_or_else(|| panic!("missing `{action}`"))
                .accelerator
                .as_str()
        };
        assert_eq!(by("reload"), "CmdOrCtrl+R");
        assert_eq!(by("reset-harness"), "CmdOrCtrl+Shift+R");
    }

    /// No two actions may share an accelerator, otherwise the "last wins"
    /// conflict makes one of them unreachable.
    #[test]
    fn no_duplicate_accelerators() {
        use std::collections::HashMap;
        let mut seen: HashMap<&str, &str> = HashMap::new();
        let map = default_keymap();
        for entry in &map {
            if let Some(prev) = seen.insert(&entry.accelerator, &entry.action) {
                panic!(
                    "duplicate accelerator `{}` shared by `{}` and `{}`",
                    entry.accelerator, prev, entry.action
                );
            }
        }
    }

    #[test]
    fn every_default_accelerator_is_valid() {
        for entry in default_keymap() {
            assert!(
                is_valid_accelerator(&entry.accelerator),
                "default accelerator `{}` for action `{}` failed validation",
                entry.accelerator,
                entry.action
            );
        }
    }

    // ---- merge_overrides --------------------------------------------------

    #[test]
    fn empty_overrides_yield_defaults() {
        let defaults = default_keymap();
        let merged = merge_overrides(defaults.clone(), &Keybindings::default());
        assert_eq!(merged, defaults);
    }

    #[test]
    fn partial_override_replaces_accelerator_only_for_that_action() {
        let defaults = default_keymap();
        let mut overrides = BTreeMap::new();
        overrides.insert("global-search".to_string(), "Ctrl+K".to_string());
        let merged = merge_overrides(defaults.clone(), &Keybindings { overrides });

        let gs = merged.iter().find(|e| e.action == "global-search").unwrap();
        assert_eq!(gs.accelerator, "Ctrl+K");

        // Every other action keeps its default accelerator.
        for def in &defaults {
            if def.action == "global-search" {
                continue;
            }
            let got = merged.iter().find(|e| e.action == def.action).unwrap();
            assert_eq!(got.accelerator, def.accelerator);
        }
    }

    #[traced_test]
    #[test]
    fn invalid_accelerator_keeps_default_and_warns() {
        let defaults = default_keymap();
        let default_spawn_shell = defaults
            .iter()
            .find(|e| e.action == "spawn-shell")
            .unwrap()
            .accelerator
            .clone();

        let mut overrides = BTreeMap::new();
        overrides.insert("spawn-shell".to_string(), "nope".to_string());
        let merged = merge_overrides(defaults, &Keybindings { overrides });

        let got = merged.iter().find(|e| e.action == "spawn-shell").unwrap();
        assert_eq!(got.accelerator, default_spawn_shell);

        assert!(logs_contain("invalid accelerator"));
        assert!(logs_contain("spawn-shell"));
    }

    #[traced_test]
    #[test]
    fn unknown_action_is_warned_and_dropped() {
        let defaults = default_keymap();
        let mut overrides = BTreeMap::new();
        overrides.insert("totally-made-up".to_string(), "Ctrl+K".to_string());
        let merged = merge_overrides(defaults.clone(), &Keybindings { overrides });

        assert_eq!(merged, defaults);
        assert!(logs_contain("unknown action"));
        assert!(logs_contain("totally-made-up"));
    }

    // ---- merged_keymap (integration with ConfigStore) --------------------

    #[test]
    fn merged_keymap_with_no_overrides_returns_defaults() {
        let dir = tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        store.ensure_layout().unwrap();
        let merged = merged_keymap(&store);
        assert_eq!(merged, default_keymap());
    }

    #[test]
    fn merged_keymap_applies_valid_override_from_toml() {
        let dir = tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        store.ensure_layout().unwrap();

        let mut overrides = BTreeMap::new();
        overrides.insert("cycle-tab-next".to_string(), "Ctrl+Tab".to_string());
        store.write_keybindings(&Keybindings { overrides }).unwrap();

        let merged = merged_keymap(&store);
        let got = merged
            .iter()
            .find(|e| e.action == "cycle-tab-next")
            .unwrap();
        assert_eq!(got.accelerator, "Ctrl+Tab");
    }

    // ---- keybindings.toml written before the global shortcuts were removed ----

    /// raum used to register `focus-raum` and `spawn-shell-global` as
    /// system-wide shortcuts, and a user could override them in
    /// `keybindings.toml`. Such a file must still load: the two actions are
    /// unknown now, so they are warned about and left out of the keymap,
    /// every other override still applies, nothing is quarantined, and a
    /// later save (Settings → Keybindings) keeps the old lines as they were.
    /// A stray top-level key such as `global = true` (never written by raum)
    /// is ignored too; that save does not keep it.
    #[traced_test]
    #[test]
    fn keybindings_from_before_the_global_shortcut_removal_still_load() {
        let dir = tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        store.ensure_layout().unwrap();
        let path = dir.path().join("keybindings.toml");
        std::fs::write(
            &path,
            "global = true\n\
             [overrides]\n\
             \"focus-raum\" = \"CmdOrCtrl+Alt+Shift+R\"\n\
             \"spawn-shell-global\" = \"CmdOrCtrl+Alt+T\"\n\
             \"toggle-sidebar\" = \"Ctrl+Alt+B\"\n",
        )
        .unwrap();

        let merged = merged_keymap(&store);
        assert!(
            !merged
                .iter()
                .any(|e| e.action == "focus-raum" || e.action == "spawn-shell-global")
        );
        let sidebar = merged
            .iter()
            .find(|e| e.action == "toggle-sidebar")
            .unwrap();
        assert_eq!(sidebar.accelerator, "Ctrl+Alt+B");
        assert!(logs_contain("unknown action"));
        assert!(logs_contain("focus-raum"));
        assert!(logs_contain("spawn-shell-global"));

        // Not treated as corrupt: still in place, no `.bad-*` copy beside it.
        assert!(path.is_file());
        let quarantined = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".bad-"));
        assert!(!quarantined);

        // A save goes through the same read-modify-write as
        // `keymap_set_override`, which keeps every entry it read.
        let mut kb = store.read_keybindings().unwrap();
        kb.overrides
            .insert("global-search".to_string(), "Ctrl+K".to_string());
        store.write_keybindings(&kb).unwrap();
        let saved = store.read_keybindings().unwrap();
        assert_eq!(
            saved.overrides.get("focus-raum").map(String::as_str),
            Some("CmdOrCtrl+Alt+Shift+R")
        );
        assert_eq!(
            saved
                .overrides
                .get("spawn-shell-global")
                .map(String::as_str),
            Some("CmdOrCtrl+Alt+T")
        );
        assert_eq!(
            saved.overrides.get("global-search").map(String::as_str),
            Some("Ctrl+K")
        );
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("global = true")
        );
    }

    /// `toggle-quick-fire` / `focus-quick-fire` belonged to the removed
    /// quick-fire input. A `keybindings.toml` that overrides them still
    /// loads: both are unknown now (warned, left out of the keymap), the
    /// other overrides apply, nothing is quarantined, and a later save keeps
    /// the old lines.
    #[traced_test]
    #[test]
    fn keybindings_overriding_the_removed_quick_fire_actions_still_load() {
        let dir = tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        store.ensure_layout().unwrap();
        let path = dir.path().join("keybindings.toml");
        std::fs::write(
            &path,
            "[overrides]\n\
             \"toggle-quick-fire\" = \"CmdOrCtrl+Shift+Q\"\n\
             \"focus-quick-fire\" = \"CmdOrCtrl+K\"\n\
             \"toggle-sidebar\" = \"Ctrl+Alt+B\"\n",
        )
        .unwrap();

        let merged = merged_keymap(&store);
        assert!(!merged.iter().any(|e| e.action.contains("quick-fire")));
        let sidebar = merged
            .iter()
            .find(|e| e.action == "toggle-sidebar")
            .unwrap();
        assert_eq!(sidebar.accelerator, "Ctrl+Alt+B");
        assert!(logs_contain("unknown action"));
        assert!(logs_contain("focus-quick-fire"));

        assert!(path.is_file());
        let quarantined = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".bad-"));
        assert!(!quarantined);

        let kb = store.read_keybindings().unwrap();
        store.write_keybindings(&kb).unwrap();
        let saved = store.read_keybindings().unwrap();
        assert_eq!(
            saved.overrides.get("focus-quick-fire").map(String::as_str),
            Some("CmdOrCtrl+K")
        );
        assert_eq!(
            saved.overrides.get("toggle-quick-fire").map(String::as_str),
            Some("CmdOrCtrl+Shift+Q")
        );
    }

    /// `cheat-sheet` opened a keymap cheat sheet that no longer exists,
    /// `switch-worktree` never had a handler, and `run-suggested-commands`
    /// gave way to the run buttons in the agent's terminal (they are only
    /// clicked). A `keybindings.toml` that rebinds them still loads: the
    /// actions are unknown now (warned, left out of the keymap), the other
    /// overrides apply, nothing is quarantined, and a later save keeps the
    /// old lines.
    #[traced_test]
    #[test]
    fn keybindings_overriding_the_removed_cheat_sheet_still_load() {
        let dir = tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        store.ensure_layout().unwrap();
        let path = dir.path().join("keybindings.toml");
        std::fs::write(
            &path,
            "[overrides]\n\
             \"cheat-sheet\" = \"CmdOrCtrl+Shift+/\"\n\
             \"switch-worktree\" = \"CmdOrCtrl+Shift+P\"\n\
             \"run-suggested-commands\" = \"CmdOrCtrl+Shift+Enter\"\n\
             \"toggle-sidebar\" = \"Ctrl+Alt+B\"\n",
        )
        .unwrap();

        let merged = merged_keymap(&store);
        assert!(!merged.iter().any(|e| e.action == "cheat-sheet"));
        assert!(!merged.iter().any(|e| e.action == "switch-worktree"));
        assert!(!merged.iter().any(|e| e.action == "run-suggested-commands"));
        let sidebar = merged
            .iter()
            .find(|e| e.action == "toggle-sidebar")
            .unwrap();
        assert_eq!(sidebar.accelerator, "Ctrl+Alt+B");
        assert!(logs_contain("unknown action"));
        assert!(logs_contain("cheat-sheet"));
        assert!(logs_contain("switch-worktree"));
        assert!(logs_contain("run-suggested-commands"));

        assert!(path.is_file());
        let quarantined = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".bad-"));
        assert!(!quarantined);

        let kb = store.read_keybindings().unwrap();
        store.write_keybindings(&kb).unwrap();
        let saved = store.read_keybindings().unwrap();
        assert_eq!(
            saved.overrides.get("cheat-sheet").map(String::as_str),
            Some("CmdOrCtrl+Shift+/")
        );
        assert_eq!(
            saved.overrides.get("switch-worktree").map(String::as_str),
            Some("CmdOrCtrl+Shift+P")
        );
    }

    /// The keymap sent to the frontend carries no `global` flag any more.
    #[test]
    fn keymap_entries_serialize_without_a_global_flag() {
        let json = serde_json::to_value(default_keymap()).unwrap();
        let first = json.as_array().unwrap().first().unwrap();
        let mut keys: Vec<&str> = first
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["accelerator", "action", "description"]);
    }
}
