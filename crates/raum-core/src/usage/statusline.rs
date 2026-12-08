//! Claude Code status-line tap: the one local place Claude Code exposes its
//! real plan-limit percentages.
//!
//! Claude Code (≥ 2.1.80, verified on 2.1.333) pipes a JSON object to the
//! configured `statusLine` command after each assistant message. For
//! claude.ai subscribers that object carries
//! `rate_limits.{five_hour,seven_day}.{used_percentage, resets_at}` — taken
//! from the API's own rate-limit headers, so it is the measured value, not
//! an estimate — and for every session `context_window` (exact context fill)
//! and `cost.total_cost_usd`. A window is absent when the plan has none or it
//! has reset; the whole object is absent for API-key sessions and before the
//! first response.
//!
//! raum launches Claude Code with `--settings <overlay>`, whose only key is a
//! `statusLine` pointing at a small tap script. The tap writes the JSON to
//! `<tap dir>/<RAUM_SESSION>.json` and then runs the user's own status-line
//! command (resolved from `~/.claude/settings.json` at spawn) with the same
//! input, so the user's status line is unchanged. Nothing is written to the
//! user's settings; sessions raum did not launch are untouched; the overlay
//! is skipped when the user passes their own `--settings`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::time::parse_rfc3339_ms;
use super::types::{ContextFill, PlanReading};

/// File names inside raum's usage directory.
pub const TAP_SCRIPT: &str = "claude-statusline-tap.sh";
pub const INNER_SCRIPT: &str = "claude-statusline-inner.sh";
pub const OVERLAY_SETTINGS: &str = "claude-settings-overlay.json";

/// POSIX single-quote a string for a shell command line.
#[must_use]
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The tap script. `tap_dir` and `inner` are baked in; the raum session id
/// comes from `$RAUM_SESSION`, which raum exports into every pane.
#[must_use]
pub fn tap_script(tap_dir: &Path, inner: &Path) -> String {
    let dir = sh_quote(&tap_dir.to_string_lossy());
    let inner = sh_quote(&inner.to_string_lossy());
    format!(
        "#!/bin/sh\n\
         # raum-managed — Claude Code status-line tap; regenerated on launch.\n\
         # Saves the status-line JSON for raum's usage readout, then runs the\n\
         # user's own status-line command with the same input.\n\
         input=$(cat)\n\
         case \"$RAUM_SESSION\" in\n\
         \x20 ''|*/*|.*) ;;\n\
         \x20 *)\n\
         \x20   dir={dir}\n\
         \x20   mkdir -p \"$dir\" 2>/dev/null\n\
         \x20   tmp=\"$dir/.$RAUM_SESSION.$$\"\n\
         \x20   if printf '%s' \"$input\" > \"$tmp\" 2>/dev/null; then\n\
         \x20     mv -f \"$tmp\" \"$dir/$RAUM_SESSION.json\" 2>/dev/null || rm -f \"$tmp\"\n\
         \x20   fi\n\
         \x20   ;;\n\
         esac\n\
         inner={inner}\n\
         if [ -s \"$inner\" ]; then\n\
         \x20 printf '%s' \"$input\" | sh \"$inner\"\n\
         fi\n\
         exit 0\n"
    )
}

/// The `--settings` overlay. `padding` carries over the user's own
/// `statusLine.padding`.
#[must_use]
pub fn overlay_settings(tap: &Path, padding: Option<i64>) -> String {
    let mut status_line = serde_json::json!({
        "type": "command",
        "command": format!("sh {}", sh_quote(&tap.to_string_lossy())),
    });
    if let Some(p) = padding {
        status_line["padding"] = Value::from(p);
    }
    serde_json::json!({ "statusLine": status_line }).to_string()
}

/// The user's own status line from Claude Code's `settings.json`:
/// `(command, padding)`. Only `type: "command"` lines can be chained.
#[must_use]
pub fn user_status_line(settings_raw: &[u8]) -> Option<(String, Option<i64>)> {
    let v: Value = serde_json::from_slice(settings_raw).ok()?;
    let sl = v.get("statusLine")?;
    if sl.get("type").and_then(Value::as_str).unwrap_or("command") != "command" {
        return None;
    }
    let command = sl.get("command").and_then(Value::as_str)?.trim();
    (!command.is_empty()).then(|| {
        (
            command.to_string(),
            sl.get("padding").and_then(Value::as_i64),
        )
    })
}

/// Insert `--settings '<overlay>'` after the leading `claude` of a launch
/// command. Unchanged when the command is not a Claude launch or the user
/// already passes `--settings` (theirs wins).
#[must_use]
pub fn inject_settings_flag(command: &str, overlay: &Path) -> String {
    let trimmed = command.trim_start();
    let Some(rest) = trimmed.strip_prefix("claude") else {
        return command.to_string();
    };
    if !(rest.is_empty() || rest.starts_with(' ')) {
        return command.to_string();
    }
    let has_settings = trimmed
        .split_whitespace()
        .any(|t| t == "--settings" || t.starts_with("--settings="));
    if has_settings {
        return command.to_string();
    }
    format!(
        "claude --settings {}{rest}",
        sh_quote(&overlay.to_string_lossy())
    )
}

/// One status-line JSON as the tap saved it.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusSnapshot {
    /// raum session (pane) id — the file name.
    pub raum_session_id: String,
    /// Claude Code's own session id.
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub observed_at_ms: i64,
    /// Claude Code's own running cost for this process (API list prices).
    pub cost_usd: Option<f64>,
    pub context: Option<ContextFill>,
    pub readings: Vec<PlanReading>,
}

fn epoch_or_iso_ms(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_f64() {
        return Some(if n < 1e12 {
            (n * 1000.0) as i64
        } else {
            n as i64
        });
    }
    v.as_str().and_then(parse_rfc3339_ms)
}

/// Parse a saved status-line JSON. `observed_at_ms` is the file's mtime.
#[must_use]
pub fn parse_snapshot(
    raw: &[u8],
    raum_session_id: &str,
    observed_at_ms: i64,
) -> Option<StatusSnapshot> {
    let v: Value = serde_json::from_slice(raw).ok()?;
    let mut readings = Vec::new();
    if let Some(rl) = v.get("rate_limits").and_then(Value::as_object) {
        for (kind, w) in rl {
            let Some(pct) = w.get("used_percentage").and_then(Value::as_f64) else {
                continue;
            };
            readings.push(PlanReading {
                first_observed_at_ms: None,
                kind: kind.clone(),
                used_percent: pct,
                resets_at_ms: w.get("resets_at").and_then(epoch_or_iso_ms),
                window_minutes: None,
                observed_at_ms,
                origin: Some(super::live::ORIGIN_STATUS_LINE.to_string()),
            });
        }
    }
    let context = v.get("context_window").and_then(|cw| {
        let window = cw.get("context_window_size").and_then(Value::as_u64)?;
        let usage = cw.get("current_usage").filter(|u| u.is_object())?;
        let n = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
        let used =
            n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
        (window > 0).then(|| ContextFill {
            used_tokens: used,
            window_tokens: window,
            used_percent: used as f64 / window as f64 * 100.0,
            estimated: false,
            observed_at_ms,
        })
    });
    Some(StatusSnapshot {
        raum_session_id: raum_session_id.to_string(),
        session_id: v
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        model: v
            .pointer("/model/id")
            .and_then(Value::as_str)
            .map(str::to_string),
        observed_at_ms,
        cost_usd: v.pointer("/cost/total_cost_usd").and_then(Value::as_f64),
        context,
        readings,
    })
}

/// Every snapshot in the tap directory (unreadable files are skipped).
#[must_use]
pub fn read_tap_dir(dir: &Path) -> Vec<StatusSnapshot> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path: PathBuf = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.starts_with('.') {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .map_or(0, super::time::system_time_ms);
        if let Some(snap) = std::fs::read(&path)
            .ok()
            .and_then(|raw| parse_snapshot(&raw, stem, mtime))
        {
            out.push(snap);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from Claude Code 2.1.333 on a Max plan after one reply.
    const SNAPSHOT: &str = r#"{"session_id":"b1c29fd1-01c4-4c33-b127-3e38edb08341","transcript_path":"/Users/me/.claude/projects/-w/b1c29fd1.jsonl","cwd":"/w","model":{"id":"claude-haiku-5-5","display_name":"Haiku 5.5"},"workspace":{"current_dir":"/w","project_dir":"/w","added_dirs":[]},"version":"2.1.333","output_style":{"name":"default"},"cost":{"total_cost_usd":0.00638174,"total_duration_ms":24443,"total_api_duration_ms":2508,"total_lines_added":0,"total_lines_removed":0},"context_window":{"total_input_tokens":57936,"total_output_tokens":4,"context_window_size":1000000,"current_usage":{"input_tokens":2,"output_tokens":4,"cache_creation_input_tokens":29880,"cache_read_input_tokens":28054},"used_percentage":6,"remaining_percentage":94},"exceeds_200k_tokens":false,"fast_mode":false,"thinking":{"enabled":true},"rate_limits":{"seven_day":{"used_percentage":25,"resets_at":1796263200}}}"#;
    /// Same session before the first reply: no rate limits, no usage yet.
    const BEFORE_FIRST_REPLY: &str = r#"{"session_id":"b1c2","model":{"id":"claude-haiku-5-5"},"cost":{"total_cost_usd":0},"context_window":{"total_input_tokens":0,"total_output_tokens":0,"context_window_size":1000000,"current_usage":null,"used_percentage":null}}"#;

    #[test]
    fn parses_the_real_snapshot() {
        let s = parse_snapshot(SNAPSHOT.as_bytes(), "raum-1", 1_796_120_000_000).unwrap();
        assert_eq!(
            s.session_id.as_deref(),
            Some("b1c29fd1-01c4-4c33-b127-3e38edb08341")
        );
        assert_eq!(s.model.as_deref(), Some("claude-haiku-5-5"));
        assert_eq!(s.cost_usd, Some(0.006_381_74));
        let ctx = s.context.unwrap();
        assert_eq!(ctx.used_tokens, 57_936);
        assert_eq!(ctx.window_tokens, 1_000_000);
        assert!(!ctx.estimated);
        assert_eq!(s.readings.len(), 1);
        let r = &s.readings[0];
        assert_eq!(r.kind, "seven_day");
        assert!((r.used_percent - 25.0).abs() < f64::EPSILON);
        assert_eq!(r.resets_at_ms, Some(1_796_263_200_000));
        assert_eq!(r.observed_at_ms, 1_796_120_000_000);
    }

    #[test]
    fn early_snapshot_has_no_readings_or_context() {
        let s = parse_snapshot(BEFORE_FIRST_REPLY.as_bytes(), "raum-1", 0).unwrap();
        assert!(s.readings.is_empty());
        assert!(s.context.is_none());
        assert!(parse_snapshot(b"{", "raum-1", 0).is_none());
    }

    #[test]
    fn iso_reset_times_are_accepted() {
        let raw = r#"{"rate_limits":{"five_hour":{"used_percentage":12.5,"resets_at":"2026-12-01T15:00:00Z"}}}"#;
        let s = parse_snapshot(raw.as_bytes(), "x", 0).unwrap();
        assert_eq!(
            s.readings[0].resets_at_ms,
            parse_rfc3339_ms("2026-12-01T15:00:00Z")
        );
    }

    #[test]
    fn settings_flag_injection() {
        let p = Path::new("/home/me/.config/raum/usage/overlay.json");
        assert_eq!(
            inject_settings_flag("claude --teammate-mode in-process", p),
            "claude --settings '/home/me/.config/raum/usage/overlay.json' --teammate-mode in-process"
        );
        assert_eq!(
            inject_settings_flag("claude", p),
            "claude --settings '/home/me/.config/raum/usage/overlay.json'"
        );
        // The user's own --settings wins; other harnesses are untouched.
        let theirs = "claude --settings ./mine.json --resume abc";
        assert_eq!(inject_settings_flag(theirs, p), theirs);
        assert_eq!(
            inject_settings_flag("claude --settings=x.json", p),
            "claude --settings=x.json"
        );
        assert_eq!(
            inject_settings_flag("codex resume abc", p),
            "codex resume abc"
        );
        assert_eq!(inject_settings_flag("claudette", p), "claudette");
    }

    #[test]
    fn overlay_and_user_status_line() {
        let overlay = overlay_settings(Path::new("/x y/tap.sh"), Some(0));
        let v: Value = serde_json::from_str(&overlay).unwrap();
        assert_eq!(v["statusLine"]["command"], "sh '/x y/tap.sh'");
        assert_eq!(v["statusLine"]["padding"], 0);
        assert_eq!(v["statusLine"]["type"], "command");

        let user =
            br#"{"statusLine":{"type":"command","command":"input=$(cat); echo hi","padding":2}}"#;
        assert_eq!(
            user_status_line(user),
            Some(("input=$(cat); echo hi".to_string(), Some(2)))
        );
        assert_eq!(user_status_line(br#"{"model":"opus"}"#), None);
        assert_eq!(
            user_status_line(br#"{"statusLine":{"type":"static","command":"x"}}"#),
            None
        );
    }

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }

    /// The generated tap writes the JSON under `$RAUM_SESSION`, passes the
    /// same input to the user's command, and refuses path-like session ids.
    #[test]
    fn tap_script_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let tap_dir = dir.path().join("tap");
        let inner = dir.path().join("inner.sh");
        std::fs::write(&inner, "cat > \"$OUT\"\nprintf 'USER-LINE'").unwrap();
        let tap = dir.path().join("tap.sh");
        std::fs::write(&tap, tap_script(&tap_dir, &inner)).unwrap();
        let out = dir.path().join("inner-saw.json");

        let run = |session: &str| {
            use std::io::Write;
            let mut child = std::process::Command::new("sh")
                .arg(&tap)
                .env("RAUM_SESSION", session)
                .env("OUT", &out)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(SNAPSHOT.as_bytes())
                .unwrap();
            child.wait_with_output().unwrap()
        };

        let output = run("raum-abc");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "USER-LINE");
        let saved = std::fs::read_to_string(tap_dir.join("raum-abc.json")).unwrap();
        assert_eq!(saved, SNAPSHOT);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), SNAPSHOT);
        assert_eq!(read_tap_dir(&tap_dir).len(), 1);

        // A path-like session id writes nothing outside (or inside) the dir.
        run("../evil");
        assert!(!dir.path().join("evil.json").exists());
        assert_eq!(std::fs::read_dir(&tap_dir).unwrap().count(), 1);
    }
}
