use super::*;
use raum_core::agent::AgentKind;
use raum_core::doppel::harness::harness_for;
use raum_core::doppel::learning::answer_convention;
use raum_core::doppel::{Convention, DeveloperLine};

const DAY: u64 = 24 * 60 * 60 * 1000;

fn merged(id: &str, line: &str, at: u64) -> Convention {
    Convention {
        id: id.into(),
        line: line.into(),
        target: "AGENTS.md".into(),
        state: ConventionState::Merged,
        created_at_ms: at - 10 * DAY,
        merged_at_ms: at,
        ..Convention::default()
    }
}

fn source(slug: &str, name: &str, kinds: &[AgentKind]) -> Source {
    Source {
        slug: slug.into(),
        name: name.into(),
        in_use: kinds.iter().filter_map(|k| harness_for(*k)).collect(),
    }
}

/// Plan 70 L9, end to end below the click: the line merged in two
/// projects is asked about in the one that merged it last, for the files
/// of the agents used there that can take it and do not say it yet.
#[test]
fn propose_asks_in_the_last_project_for_the_files_that_can_take_it() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let now = now_ms();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    // Claude Code's own file says it already.
    std::fs::write(home.join(".claude/CLAUDE.md"), "- Use bun, never npm.\n").unwrap();
    svc.mutate("shop", |l, _| {
        l.conventions
            .push(merged("a1a1a1", "Use bun, never npm.", now - 20 * DAY));
        true
    });
    svc.mutate("api", |l, _| {
        l.conventions
            .push(merged("b1b1b1", "Use bun, never npm.", now - 12 * DAY));
        true
    });
    let sources = [
        source("shop", "Shop", &[AgentKind::ClaudeCode]),
        source("api", "API", &[AgentKind::Codex, AgentKind::ClaudeCode]),
        // Not one of the two: its agent's file is not asked about.
        source("blog", "Blog", &[AgentKind::OpenCode]),
    ];
    let id = propose(&svc, &sources, home, now).expect("asked");
    let api = svc.ledger("api");
    let c = api.conventions.iter().find(|c| c.id == id).unwrap();
    assert_eq!(c.state, ConventionState::Proposed);
    assert_eq!(c.target, "~/.codex/AGENTS.md");
    let developer = c.developer.as_ref().unwrap();
    assert_eq!(developer.projects, ["Shop", "API"]);
    assert_eq!(
        developer.files,
        [home.join(".codex/AGENTS.md").display().to_string()]
    );
    assert!(svc.ledger("shop").conventions.len() == 1);
    // Asked once.
    assert!(propose(&svc, &sources, home, now).is_none());

    // Every file says it already: nothing to ask.
    let other = tempfile::tempdir().unwrap();
    let svc2 = DoppelService::with_root(other.path());
    for (slug, at) in [("shop", 20), ("api", 12)] {
        svc2.mutate(slug, |l, _| {
            l.conventions.push(merged(
                &format!("{slug}00"),
                "Use bun, never npm.",
                now - at * DAY,
            ));
            true
        });
    }
    let claude_only = [
        source("shop", "Shop", &[AgentKind::ClaudeCode]),
        source("api", "API", &[AgentKind::ClaudeCode]),
    ];
    assert!(propose(&svc2, &claude_only, home, now).is_none());
    assert!(
        svc2.ledger("api")
            .conventions
            .iter()
            .all(|c| c.developer.is_none())
    );
}

/// Plan 70 L9: Allow writes inside raum's block and nowhere else, leaves a
/// file it cannot merge with alone, and the receipt's Undo takes the line
/// out of exactly the files it went into, where it is still as written.
#[test]
fn user_file_write_merges_inside_the_raum_block_and_undoes() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    let home_dir = tempfile::tempdir().unwrap();
    let home = home_dir.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::create_dir_all(home.join(".config/opencode")).unwrap();
    let mine = "# Mine\n\nBe brief.\n";
    let claude = home.join(".claude/CLAUDE.md");
    let codex = home.join(".codex/AGENTS.md");
    let opencode = home.join(".config/opencode/AGENTS.md");
    let dotfiles = home.join("dotfiles-agents.md");
    std::fs::write(&claude, mine).unwrap();
    std::fs::write(&dotfiles, "theirs\n").unwrap();
    std::os::unix::fs::symlink(&dotfiles, &opencode).unwrap();
    let files: Vec<String> = [&claude, &codex, &opencode]
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let now = now_ms();
    svc.mutate("api", |l, _| {
        l.conventions.push(Convention {
            id: "d1d1d1".into(),
            line: "Use bun, never npm.".into(),
            target: "your files".into(),
            state: ConventionState::Proposed,
            created_at_ms: now,
            developer: Some(DeveloperLine {
                projects: vec!["Shop".into(), "API".into()],
                files,
                written: Vec::new(),
            }),
            ..Convention::default()
        });
        true
    });
    // Nothing is written before the Allow.
    assert_eq!(
        write(&svc, "api", "d1d1d1", home),
        "That line is no longer waiting to be written."
    );
    svc.mutate("api", |l, now| {
        answer_convention(l, "d1d1d1", true, now).is_ok()
    });
    let said = write(&svc, "api", "d1d1d1", home);
    assert_eq!(
        said,
        "Added \"Use bun, never npm\" to ~/.claude/CLAUDE.md and ~/.codex/AGENTS.md. Undo in this \
         message's ⋯ menu takes it out again. Left alone: ~/.config/opencode/AGENTS.md (it is a \
         link)."
    );
    assert!(!said.contains('—'));
    assert_eq!(
        std::fs::read_to_string(&claude).unwrap(),
        "# Mine\n\nBe brief.\n\n<!-- raum: conventions -->\n- Use bun, never npm.\n<!-- /raum \
         -->\n"
    );
    assert_eq!(
        std::fs::read_to_string(&codex).unwrap(),
        "<!-- raum: conventions -->\n- Use bun, never npm.\n<!-- /raum -->\n"
    );
    // The link and what it points at are untouched.
    assert!(
        std::fs::symlink_metadata(&opencode)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read_to_string(&dotfiles).unwrap(), "theirs\n");
    // The receipt carries the line, so its menu has Undo.
    let receipt = svc
        .store()
        .read_thread("api", 10)
        .into_iter()
        .rev()
        .find(|m| m.text == said)
        .expect("the receipt");
    assert_eq!(receipt.convention_ids, ["d1d1d1"]);
    let ledger = svc.ledger("api");
    assert_eq!(developer::undoable(&ledger).len(), 1);
    assert_eq!(
        ledger.conventions[0].developer.as_ref().unwrap().written,
        [claude.display().to_string(), codex.display().to_string()]
    );

    // The developer wrote more below it meanwhile: kept.
    let edited = format!("{}More.\n", std::fs::read_to_string(&claude).unwrap());
    std::fs::write(&claude, &edited).unwrap();
    let undone = undo(&svc, "api", "d1d1d1", home).unwrap();
    assert_eq!(
        undone,
        "Took \"Use bun, never npm\" out of ~/.claude/CLAUDE.md and ~/.codex/AGENTS.md. I won't \
         ask about this line again."
    );
    assert_eq!(
        std::fs::read_to_string(&claude).unwrap(),
        "# Mine\n\nBe brief.\n\nMore.\n"
    );
    // A file that held nothing but raum's line is gone again.
    assert!(!codex.exists());
    assert_eq!(
        svc.ledger("api").conventions[0].state,
        ConventionState::Declined
    );
    assert!(undo(&svc, "api", "d1d1d1", home).is_err());
}

/// An Undo after the line was edited by hand leaves that file as it is.
#[test]
fn undo_leaves_a_line_edited_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    let home_dir = tempfile::tempdir().unwrap();
    let home = home_dir.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    let claude = home.join(".claude/CLAUDE.md");
    let now = now_ms();
    svc.mutate("api", |l, _| {
        l.conventions.push(Convention {
            id: "e1e1e1".into(),
            line: "Use tabs.".into(),
            state: ConventionState::Accepted,
            answered_at_ms: now,
            developer: Some(DeveloperLine {
                projects: vec!["A".into(), "B".into()],
                files: vec![claude.display().to_string()],
                written: Vec::new(),
            }),
            ..Convention::default()
        });
        true
    });
    write(&svc, "api", "e1e1e1", home);
    let by_hand = std::fs::read_to_string(&claude)
        .unwrap()
        .replace("- Use tabs.", "- Use tabs, width 4.");
    std::fs::write(&claude, &by_hand).unwrap();
    assert_eq!(
        undo(&svc, "api", "e1e1e1", home).unwrap(),
        "\"Use tabs\" was not in your files as I wrote it; I left them as they are. I won't ask \
         about this line again."
    );
    assert_eq!(std::fs::read_to_string(&claude).unwrap(), by_hand);

    // An accepted line never written within the hour failed, so it no
    // longer holds up the next question.
    let mut ledger = Ledger::default();
    ledger.conventions.push(Convention {
        id: "f1f1f1".into(),
        state: ConventionState::Accepted,
        answered_at_ms: now - 2 * STALE_ACCEPTED_MS,
        developer: Some(DeveloperLine::default()),
        ..Convention::default()
    });
    assert!(fail_stale(&mut ledger, now));
    assert_eq!(ledger.conventions[0].state, ConventionState::Failed);
}
