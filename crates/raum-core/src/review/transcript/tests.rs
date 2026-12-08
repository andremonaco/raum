use super::claude::{clean_claude_user_text, encode_cwd_for_claude};
use super::*;
use std::fs;
use std::thread::sleep;
use std::time::Duration;
use tempfile::tempdir;

/// The user prompts the session-id discovery reads from a worktree's
/// newest transcript (Claude Code / Codex); empty when there is none.
fn prompts_in(kind: AgentKind, cwd: &Path, home_dir: &Path) -> Vec<String> {
    match kind {
        AgentKind::ClaudeCode => claude::discover_claude_code_transcript(cwd, home_dir)
            .map(|path| claude::parse_claude_user_prompts(&path))
            .unwrap_or_default(),
        AgentKind::Codex => codex::discover_codex_transcript(cwd, home_dir)
            .map(|path| codex::parse_codex_user_prompts(&path))
            .unwrap_or_default(),
        AgentKind::OpenCode | AgentKind::Shell => Vec::new(),
    }
}

/// Set up a fake `$HOME/.claude/projects/<encoded>/` with a single
/// jsonl and return (home, jsonl_path). Tests then write the jsonl
/// content they want to parse. Mirrors the production encoding —
/// both `/` and `.` collapse to `-`.
fn fake_claude_home(cwd: &str) -> (tempfile::TempDir, PathBuf) {
    let home = tempdir().unwrap();
    let encoded: String = cwd
        .chars()
        .map(|c| if c == '/' || c == '.' { '-' } else { c })
        .collect();
    let dir = home.path().join(".claude").join("projects").join(encoded);
    fs::create_dir_all(&dir).unwrap();
    let jsonl = dir.join("aaaa.jsonl");
    (home, jsonl)
}

#[test]
fn encodes_dotted_paths_with_dashes() {
    // Verified against a real installation: a worktree at
    // `/Users/x/repo/.raum/feat-cross-review` is stored under
    // `~/.claude/projects/-Users-x-repo--raum-feat-cross-review/`.
    // Without dot replacement, the lookup silently misses for every
    // worktree under a hidden directory.
    assert_eq!(
        encode_cwd_for_claude(Path::new("/Users/x/repo/.raum/feat-cross-review")).as_deref(),
        Some("-Users-x-repo--raum-feat-cross-review"),
    );
    assert_eq!(
        encode_cwd_for_claude(Path::new("/Users/x/Projekte/private/raum")).as_deref(),
        Some("-Users-x-Projekte-private-raum"),
    );
}

#[test]
fn finds_claude_transcript_for_dotted_worktree_path() {
    // End-to-end: worktree path with a hidden segment must resolve to
    // the right `~/.claude/projects/` directory and parse the prompts.
    let cwd = "/Users/x/repo/.raum/feat";
    let (home, jsonl) = fake_claude_home(cwd);
    fs::write(
        &jsonl,
        r#"{"type":"user","message":{"role":"user","content":"the dotted path one"}}
"#,
    )
    .unwrap();
    let prompts = prompts_in(AgentKind::ClaudeCode, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["the dotted path one"]);
}

#[test]
fn discovers_newest_claude_jsonl() {
    let home = tempdir().unwrap();
    let cwd = Path::new("/Users/foo/myrepo");
    let proj_dir = home
        .path()
        .join(".claude")
        .join("projects")
        .join("-Users-foo-myrepo");
    fs::create_dir_all(&proj_dir).unwrap();

    let older = proj_dir.join("aaaa.jsonl");
    let newer = proj_dir.join("bbbb.jsonl");
    let unrelated = proj_dir.join("notes.txt");
    fs::write(&older, b"{}").unwrap();
    sleep(Duration::from_millis(50));
    fs::write(&newer, b"{}").unwrap();
    fs::write(&unrelated, b"hi").unwrap();

    let found = discover_transcript_path(AgentKind::ClaudeCode, cwd, home.path());
    assert_eq!(found.as_deref(), Some(newer.as_path()));
}

#[test]
fn discover_claude_session_id_uses_newest_jsonl_stem() {
    let home = tempdir().unwrap();
    let cwd = Path::new("/Users/foo/myrepo");
    let proj_dir = home
        .path()
        .join(".claude")
        .join("projects")
        .join("-Users-foo-myrepo");
    fs::create_dir_all(&proj_dir).unwrap();

    fs::write(proj_dir.join("older-session.jsonl"), b"{}").unwrap();
    sleep(Duration::from_millis(50));
    fs::write(proj_dir.join("newer-session.jsonl"), b"{}").unwrap();

    assert_eq!(
        discover_claude_session_id(cwd, home.path()).as_deref(),
        Some("newer-session")
    );
}

#[test]
fn discover_claude_session_id_by_prompt_disambiguates_shared_cwd() {
    let home = tempdir().unwrap();
    let cwd = Path::new("/Users/foo/myrepo");
    let proj_dir = home
        .path()
        .join(".claude")
        .join("projects")
        .join("-Users-foo-myrepo");
    fs::create_dir_all(&proj_dir).unwrap();

    fs::write(
        proj_dir.join("older-session.jsonl"),
        r#"{"type":"user","message":{"role":"user","content":"target prompt"}}
"#,
    )
    .unwrap();
    sleep(Duration::from_millis(50));
    fs::write(
        proj_dir.join("newer-sibling.jsonl"),
        r#"{"type":"user","message":{"role":"user","content":"different prompt"}}
"#,
    )
    .unwrap();

    assert_eq!(
        discover_claude_session_id(cwd, home.path()).as_deref(),
        Some("newer-sibling"),
    );
    assert_eq!(
        discover_session_id_by_prompt(AgentKind::ClaudeCode, cwd, home.path(), "target prompt")
            .as_deref(),
        Some("older-session"),
    );
}

#[test]
fn missing_project_dir_returns_no_prompts() {
    let home = tempdir().unwrap();
    let cwd = Path::new("/never/seen/before");
    assert!(prompts_in(AgentKind::ClaudeCode, cwd, home.path()).is_empty());
}

#[test]
fn parses_string_content_user_prompts_in_order() {
    let cwd = "/Users/foo/repo";
    let (home, jsonl) = fake_claude_home(cwd);
    fs::write(
        &jsonl,
        r#"{"type":"user","message":{"role":"user","content":"first prompt"}}
{"type":"assistant","message":{"role":"assistant","content":"hi"}}
{"type":"user","message":{"role":"user","content":"second prompt"}}
"#,
    )
    .unwrap();
    let prompts = prompts_in(AgentKind::ClaudeCode, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["first prompt", "second prompt"]);
}

#[test]
fn parses_text_block_array_content() {
    let cwd = "/Users/foo/repo";
    let (home, jsonl) = fake_claude_home(cwd);
    fs::write(
        &jsonl,
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"hi there"}]}}
"#,
    )
    .unwrap();
    let prompts = prompts_in(AgentKind::ClaudeCode, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["hi there"]);
}

#[test]
fn skips_tool_result_entries() {
    let cwd = "/Users/foo/repo";
    let (home, jsonl) = fake_claude_home(cwd);
    fs::write(
        &jsonl,
        r#"{"type":"user","message":{"role":"user","content":"real one"}}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"file bytes"}]}}
{"type":"user","message":{"role":"user","content":"another real"}}
"#,
    )
    .unwrap();
    let prompts = prompts_in(AgentKind::ClaudeCode, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["real one", "another real"]);
}

#[test]
fn skips_pure_slash_command_machinery() {
    // Real-world: a session that starts with `/clear` records a
    // user-role entry whose content is nothing but slash-command
    // wrapper tags. That should NOT be treated as the first user
    // prompt — the next entry should win.
    let cwd = "/Users/foo/repo";
    let (home, jsonl) = fake_claude_home(cwd);
    fs::write(
        &jsonl,
        r#"{"type":"user","message":{"role":"user","content":"<command-name>/clear</command-name>\n<command-message>clear</command-message>\n<command-args></command-args>"}}
{"type":"user","message":{"role":"user","content":"the real first prompt"}}
"#,
    )
    .unwrap();
    let prompts = prompts_in(AgentKind::ClaudeCode, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["the real first prompt"]);
}

#[test]
fn keeps_user_text_after_local_command_caveat() {
    // The `<local-command-caveat>...</local-command-caveat>` block
    // is injected ahead of a real user prompt after a slash
    // command runs. Strip the caveat, keep the prompt.
    let cwd = "/Users/foo/repo";
    let (home, jsonl) = fake_claude_home(cwd);
    fs::write(
        &jsonl,
        r#"{"type":"user","message":{"role":"user","content":"<local-command-caveat>Caveat: do not respond to these.</local-command-caveat>\nplease refactor the parser"}}
"#,
    )
    .unwrap();
    let prompts = prompts_in(AgentKind::ClaudeCode, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["please refactor the parser"]);
}

#[test]
fn clean_claude_user_text_strips_balanced_wrappers() {
    let stripped = clean_claude_user_text(
        "<command-name>/clear</command-name>\n<command-args></command-args>",
    );
    assert_eq!(stripped, None);

    let kept =
        clean_claude_user_text("<local-command-caveat>noise</local-command-caveat>\nactual prompt");
    assert_eq!(kept.as_deref(), Some("actual prompt"));

    let plain = clean_claude_user_text("just a normal prompt");
    assert_eq!(plain.as_deref(), Some("just a normal prompt"));
}

#[test]
fn skips_blank_and_malformed_lines() {
    let cwd = "/Users/foo/repo";
    let (home, jsonl) = fake_claude_home(cwd);
    fs::write(
        &jsonl,
        "\n  \n{\"type\":\"user\",\"message\":{\"content\":\"good\"}}\nNOT JSON\n{\"type\":\"user\",\"message\":{\"content\":\"\"}}\n",
    )
    .unwrap();
    let prompts = prompts_in(AgentKind::ClaudeCode, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["good"]);
}

#[test]
fn opencode_cli_session_list_picks_newest_matching_directory() {
    let cwd = Path::new("/Users/foo/repo");
    let raw = serde_json::json!([
        {
            "id": "ses_old",
            "directory": "/Users/foo/repo",
            "time": { "updated": 10 }
        },
        {
            "id": "ses_other",
            "directory": "/Users/foo/other",
            "time": { "updated": 999 }
        },
        {
            "id": "ses_new",
            "directory": "/Users/foo/repo",
            "time": { "updated": 20 }
        }
    ])
    .to_string();

    let got = super::opencode::session_id_for_directory_from_list_json(&raw, cwd);
    assert_eq!(got.as_deref(), Some("ses_new"));
}

#[test]
fn opencode_cli_session_list_accepts_project_directory_shape() {
    let cwd = Path::new("/Users/foo/repo");
    let raw = serde_json::json!([
        {
            "id": "ses_nested",
            "project": { "directory": "/Users/foo/repo" },
            "time": { "created": 1 }
        }
    ])
    .to_string();

    let got = super::opencode::session_id_for_directory_from_list_json(&raw, cwd);
    assert_eq!(got.as_deref(), Some("ses_nested"));
}

#[test]
fn opencode_cli_session_list_returns_none_for_invalid_json() {
    let got =
        super::opencode::session_id_for_directory_from_list_json("not-json", Path::new("/repo"));
    assert!(got.is_none());
}

/// Set up a fake `$HOME/.codex/sessions/2026/04/29/rollout-test.jsonl`
/// with the given content + session_meta cwd. Returns (home, jsonl).
fn fake_codex_rollout(cwd: &str, content: &str) -> (tempfile::TempDir, PathBuf) {
    let home = tempdir().unwrap();
    let dir = home
        .path()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("04")
        .join("29");
    fs::create_dir_all(&dir).unwrap();
    let jsonl = dir.join("rollout-abcd.jsonl");
    let session_meta = format!(
        "{{\"timestamp\":\"2026-04-29T12:00:00Z\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"abcd\",\"cwd\":\"{cwd}\"}}}}\n"
    );
    let body = format!("{session_meta}{content}");
    fs::write(&jsonl, body).unwrap();
    (home, jsonl)
}

#[test]
fn closing_message_respects_the_known_session_id() {
    let cwd = Path::new("/Users/foo/repo");
    let (claude_home, claude_jsonl) = fake_claude_home(cwd.to_str().unwrap());
    fs::write(
        claude_jsonl,
        r#"{"type":"assistant","message":{"content":"Claude reply"}}"#,
    )
    .unwrap();
    let (codex_home, _) = fake_codex_rollout(
        cwd.to_str().unwrap(),
        r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Codex reply"}}"#,
    );
    for (kind, home, id, reply) in [
        (
            AgentKind::ClaudeCode,
            claude_home.path(),
            "aaaa",
            "Claude reply",
        ),
        (AgentKind::Codex, codex_home.path(), "abcd", "Codex reply"),
    ] {
        assert_eq!(
            read_last_assistant_message(kind, cwd, home, Some(id)).as_deref(),
            Some(reply)
        );
        assert_eq!(
            read_last_assistant_message(kind, cwd, home, None).as_deref(),
            Some(reply)
        );
        assert!(read_last_assistant_message(kind, cwd, home, Some("missing")).is_none());
    }
    // A Claude Code session started elsewhere (the repository, not the
    // worktree raum has for it) is found by its id.
    assert_eq!(
        read_last_assistant_message(
            AgentKind::ClaudeCode,
            Path::new("/Users/foo/repo/.raum/feature"),
            claude_home.path(),
            Some("aaaa")
        )
        .as_deref(),
        Some("Claude reply")
    );
}

#[test]
fn codex_response_item_message_user_role_is_extracted() {
    let cwd = "/Users/foo/repo";
    let (home, _jsonl) = fake_codex_rollout(
        cwd,
        "{\"timestamp\":\"...\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"first task\"}]}}\n\
{\"timestamp\":\"...\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}}\n\
{\"timestamp\":\"...\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"follow-up\"}]}}\n",
    );
    let prompts = prompts_in(AgentKind::Codex, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["first task", "follow-up"]);
}

#[test]
fn codex_legacy_user_message_event_is_extracted() {
    let cwd = "/Users/foo/repo";
    let (home, _) = fake_codex_rollout(
        cwd,
        "{\"timestamp\":\"...\",\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"hello\"}}\n",
    );
    let prompts = prompts_in(AgentKind::Codex, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["hello"]);
}

#[test]
fn codex_picks_newest_matching_cwd() {
    let cwd = "/Users/foo/repo";
    let home = tempdir().unwrap();
    let dir = home
        .path()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("04")
        .join("29");
    fs::create_dir_all(&dir).unwrap();

    // Older rollout for our cwd.
    let older = dir.join("rollout-aaaa.jsonl");
    fs::write(
        &older,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"{cwd}\"}}}}\n\
{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"old\"}}]}}}}\n",
        ),
    )
    .unwrap();
    sleep(Duration::from_millis(50));

    // Rollout for a *different* cwd — must be ignored even though it's newer.
    let other = dir.join("rollout-bbbb.jsonl");
    fs::write(
        &other,
        "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/elsewhere\"}}\n\
{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"unrelated\"}]}}\n",
    )
    .unwrap();
    sleep(Duration::from_millis(50));

    // Newer rollout for our cwd — wins.
    let newer = dir.join("rollout-cccc.jsonl");
    fs::write(
        &newer,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"{cwd}\"}}}}\n\
{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"new\"}}]}}}}\n",
        ),
    )
    .unwrap();

    let prompts = prompts_in(AgentKind::Codex, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["new"]);
}

/// `codex resume` appends to the rollout of the day the session was
/// *created*, so the newest-mtime match can live in an older day directory
/// than a session started later.
#[test]
fn codex_prefers_resumed_rollout_from_an_older_day() {
    let cwd = "/Users/foo/repo";
    let home = tempdir().unwrap();
    let sessions = home.path().join(".codex").join("sessions").join("2026");
    let old_day = sessions.join("08").join("01");
    let new_day = sessions.join("08").join("05");
    fs::create_dir_all(&old_day).unwrap();
    fs::create_dir_all(&new_day).unwrap();

    let line = |text: &str| {
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"{cwd}\"}}}}\n\
{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{text}\"}}]}}}}\n",
        )
    };

    // Started later, but not touched since.
    fs::write(new_day.join("rollout-bbbb.jsonl"), line("newer session")).unwrap();
    sleep(Duration::from_millis(50));
    // Started earlier, resumed just now — newest mtime wins.
    fs::write(old_day.join("rollout-aaaa.jsonl"), line("resumed session")).unwrap();

    let prompts = prompts_in(AgentKind::Codex, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["resumed session"]);
}

#[test]
fn codex_session_id_discovery_reads_newest_matching_rollout_meta() {
    let cwd = "/Users/foo/repo";
    let home = tempdir().unwrap();
    let dir = home
        .path()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("04")
        .join("29");
    fs::create_dir_all(&dir).unwrap();

    let older = dir.join("rollout-2026-04-29T10-00-00-old-id.jsonl");
    fs::write(
        &older,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"old-id\",\"cwd\":\"{cwd}\"}}}}\n"
        ),
    )
    .unwrap();
    sleep(Duration::from_millis(50));

    let other = dir.join("rollout-2026-04-29T11-00-00-other-id.jsonl");
    fs::write(
        &other,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"other-id\",\"cwd\":\"/elsewhere\"}}\n",
    )
    .unwrap();
    sleep(Duration::from_millis(50));

    let newer = dir.join("rollout-2026-04-29T12-00-00-new-id.jsonl");
    fs::write(
        &newer,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"new-id\",\"cwd\":\"{cwd}\"}}}}\n"
        ),
    )
    .unwrap();

    assert_eq!(
        discover_codex_session_id(Path::new(cwd), home.path()).as_deref(),
        Some("new-id"),
    );
}

#[test]
fn codex_session_id_discovery_falls_back_to_uuid_filename_suffix() {
    let cwd = "/Users/foo/repo";
    let home = tempdir().unwrap();
    let dir = home
        .path()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("04")
        .join("29");
    fs::create_dir_all(&dir).unwrap();

    let id = "123e4567-e89b-12d3-a456-426614174000";
    let rollout = dir.join(format!("rollout-2026-04-29T12-00-00-{id}.jsonl"));
    fs::write(
        &rollout,
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"{cwd}\"}}}}\n"),
    )
    .unwrap();

    assert_eq!(
        discover_codex_session_id(Path::new(cwd), home.path()).as_deref(),
        Some(id),
    );
}

#[test]
fn discover_codex_session_id_by_prompt_disambiguates_shared_cwd() {
    let cwd = "/Users/foo/repo";
    let home = tempdir().unwrap();
    let dir = home
        .path()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("04")
        .join("29");
    fs::create_dir_all(&dir).unwrap();

    let older_id = "11111111-1111-1111-1111-111111111111";
    let older = dir.join(format!("rollout-2026-04-29T10-00-00-{older_id}.jsonl"));
    fs::write(
        &older,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"{cwd}\"}}}}\n\
{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"target prompt\"}}}}\n"
        ),
    )
    .unwrap();
    sleep(Duration::from_millis(50));

    let newer_id = "22222222-2222-2222-2222-222222222222";
    let newer = dir.join(format!("rollout-2026-04-29T11-00-00-{newer_id}.jsonl"));
    fs::write(
        &newer,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"{cwd}\"}}}}\n\
{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"different prompt\"}}}}\n"
        ),
    )
    .unwrap();

    assert_eq!(
        discover_codex_session_id(Path::new(cwd), home.path()).as_deref(),
        Some(newer_id),
    );
    assert_eq!(
        discover_session_id_by_prompt(
            AgentKind::Codex,
            Path::new(cwd),
            home.path(),
            "target prompt"
        )
        .as_deref(),
        Some(older_id),
    );
}

#[test]
fn codex_skips_synthetic_agents_md_injection() {
    // Real-world: every newer Codex rollout starts with a
    // synthetic `role=user` message whose content is the project's
    // AGENTS.md text. That MUST NOT surface as the first user
    // prompt — the typed prompt should win.
    let cwd = "/Users/foo/repo";
    let (home, _) = fake_codex_rollout(
        cwd,
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"# AGENTS.md instructions for /Users/foo/repo\\n\\n<INSTRUCTIONS>...\"}]}}\n\
{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"the real first prompt\"}]}}\n\
{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"the real first prompt\"}}\n",
    );
    let prompts = prompts_in(AgentKind::Codex, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["the real first prompt"]);
}

#[test]
fn codex_skips_turn_aborted_synthetic_blocks() {
    // After a Ctrl-C cancel Codex injects a `<turn_aborted>`
    // notice as a `role=user` message. Filter the same way as
    // AGENTS.md so the next typed prompt wins.
    let cwd = "/Users/foo/repo";
    let (home, _) = fake_codex_rollout(
        cwd,
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"<turn_aborted>\\nthe user interrupted\\n</turn_aborted>\"}]}}\n\
{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"try again\"}]}}\n",
    );
    let prompts = prompts_in(AgentKind::Codex, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["try again"]);
}

#[test]
fn codex_prefers_event_msg_when_both_shapes_present() {
    // Newer Codex logs the same typed prompt under BOTH shapes.
    // Without de-duplication we'd surface every prompt twice.
    // Preferring `event_msg` also implicitly drops the AGENTS.md
    // injection, which only appears under the `response_item`
    // shape.
    let cwd = "/Users/foo/repo";
    let (home, _) = fake_codex_rollout(
        cwd,
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"# AGENTS.md instructions for /Users/foo/repo\\n...\"}]}}\n\
{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"first\"}]}}\n\
{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"first\"}}\n\
{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"second\"}]}}\n\
{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"second\"}}\n",
    );
    let prompts = prompts_in(AgentKind::Codex, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["first", "second"]);
}

#[test]
fn codex_ignores_assistant_and_tool_blocks() {
    let cwd = "/Users/foo/repo";
    let (home, _) = fake_codex_rollout(
        cwd,
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"real\"}]}}\n\
{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"ls\"}}\n\
{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call_output\",\"output\":\"...\"}}\n",
    );
    let prompts = prompts_in(AgentKind::Codex, Path::new(cwd), home.path());
    assert_eq!(prompts, vec!["real"]);
}

#[test]
fn codex_missing_session_dir_returns_empty() {
    let home = tempdir().unwrap();
    let cwd = Path::new("/Users/foo/repo");
    assert!(prompts_in(AgentKind::Codex, cwd, home.path()).is_empty());
}

#[test]
fn empty_cwd_yields_nothing() {
    let home = tempdir().unwrap();
    assert_eq!(encode_cwd_for_claude(Path::new("")), None);
    assert!(prompts_in(AgentKind::ClaudeCode, Path::new(""), home.path()).is_empty());
}

#[test]
fn claude_id_lookup_picks_exact_jsonl_even_when_others_are_newer() {
    // Multi-pane regression: previously every pane in the same
    // worktree resolved to the same "newest jsonl". With the
    // captured harness session id, the lookup targets exactly the
    // file Claude assigned to that pane.
    let cwd = "/Users/foo/repo";
    let home = tempdir().unwrap();
    let encoded: String = cwd
        .chars()
        .map(|c| if c == '/' || c == '.' { '-' } else { c })
        .collect();
    let dir = home.path().join(".claude").join("projects").join(encoded);
    fs::create_dir_all(&dir).unwrap();

    // Older jsonl that belongs to *our* session.
    let ours = dir.join("aaaa-1111.jsonl");
    fs::write(
        &ours,
        r#"{"type":"user","message":{"role":"user","content":"my real task"}}
"#,
    )
    .unwrap();
    sleep(Duration::from_millis(50));

    // Newer jsonl from a different session in the same worktree.
    // This is the file the directory-newest heuristic would pick.
    let other = dir.join("bbbb-2222.jsonl");
    fs::write(
        &other,
        r#"{"type":"user","message":{"role":"user","content":"someone else's task"}}
"#,
    )
    .unwrap();

    assert_eq!(
        claude_transcript_path_for_id(Path::new(cwd), home.path(), "aaaa-1111"),
        Some(ours)
    );
}

#[test]
fn claude_id_lookup_returns_empty_when_file_missing() {
    // No fallback to newest-jsonl: if the captured id doesn't
    // resolve to a file we return empty rather than surface a
    // sibling session's prompts. Falling back was the original bug
    // — multiple panes sharing one worktree all saw the same
    // "newest" jsonl as their Task.
    let cwd = "/Users/foo/repo";
    let (home, jsonl) = fake_claude_home(cwd);
    fs::write(
        &jsonl,
        r#"{"type":"user","message":{"role":"user","content":"some other session's prompt"}}
"#,
    )
    .unwrap();

    let found = claude_transcript_path_for_id(Path::new(cwd), home.path(), "missing-id");
    assert!(
        found.is_none(),
        "expected no file, got {found:?} — a fallback would surface another session's transcript",
    );
}

#[test]
fn codex_id_lookup_picks_rollout_by_filename_suffix() {
    // Codex rollout filenames embed the session id as the trailing
    // segment before `.jsonl`. The id-targeted lookup walks the
    // YYYY/MM/DD tree until it hits the matching file.
    let home = tempdir().unwrap();
    let dir = home
        .path()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("04")
        .join("29");
    fs::create_dir_all(&dir).unwrap();

    // Other rollout in the same date — must not be picked even if
    // it happens to live next to ours.
    let other = dir.join("rollout-2026-04-29T10-00-00-other-id.jsonl");
    fs::write(
        &other,
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"unrelated\"}}\n",
    )
    .unwrap();

    // Ours: id matches the suffix the lookup targets.
    let ours = dir.join("rollout-2026-04-29T11-00-00-target-id.jsonl");
    fs::write(
        &ours,
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"target task\"}}\n",
    )
    .unwrap();

    assert_eq!(
        codex_rollout_path_for_id(&home.path().join(".codex"), "target-id"),
        Some(ours)
    );
}

/// A rollout raum cannot see is "unknown", not "not interactive": the app
/// then decides by the pane's screen instead of dropping the turn end.
#[test]
fn a_rollout_outside_the_visible_codex_home_is_unknown() {
    let home = tempdir().unwrap();
    let id = "00000000-0000-4000-8000-000000000001";
    assert_eq!(codex_rollout_path_for_id(home.path(), id), None);
    let day = home.path().join("sessions/2026/12/03");
    fs::create_dir_all(&day).unwrap();
    let path = day.join(format!("rollout-2026-12-03T10-00-00-{id}.jsonl"));
    let meta = serde_json::json!({
        "type": "session_meta",
        "payload": { "id": id, "source": "cli" }
    });
    fs::write(&path, format!("{meta}\n")).unwrap();
    let found = codex_rollout_path_for_id(home.path(), id);
    assert_eq!(found.as_deref(), Some(path.as_path()));
    assert!(found.is_some_and(|p| rollout_is_interactive(&p, id)));
}

#[test]
fn codex_notify_may_only_bind_the_exact_interactive_rollout() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("rollout.jsonl");
    for (source, interactive) in [
        (serde_json::json!("cli"), true),
        (serde_json::json!("exec"), false),
        (serde_json::json!("subagent"), false),
        (serde_json::json!({"subagent": "review"}), false),
        (serde_json::Value::Null, false),
    ] {
        let meta = serde_json::json!({
            "type": "session_meta",
            "payload": { "id": "session-id", "source": source }
        });
        fs::write(&path, format!("{meta}\n")).unwrap();
        assert_eq!(rollout_is_interactive(&path, "session-id"), interactive);
        assert!(!rollout_is_interactive(&path, "different-id"));
    }
}
