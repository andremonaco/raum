use super::*;
use crate::doppel::harness::harness_for;

fn harnesses(kinds: &[AgentKind]) -> Vec<&'static dyn HeadlessHarness> {
    kinds.iter().filter_map(|k| harness_for(*k)).collect()
}

const ALL: [AgentKind; 3] = [AgentKind::ClaudeCode, AgentKind::Codex, AgentKind::OpenCode];

fn root(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

#[test]
fn instruction_target_prefers_the_file_most_harnesses_read() {
    let dir = root(&[("CLAUDE.md", "# Claude\n"), ("AGENTS.md", "# Agents\n")]);
    // Codex and OpenCode read AGENTS.md, Claude Code its CLAUDE.md.
    let t = instruction_target(dir.path(), &harnesses(&ALL));
    assert_eq!(t.path, "AGENTS.md");
    assert!(t.exists);
    assert_eq!(t.readers, vec![AgentKind::Codex, AgentKind::OpenCode]);
    assert_eq!(t.unseen_by, vec![AgentKind::ClaudeCode]);
    assert_eq!(t.text, "# Agents\n");
    // Only Claude Code in use: its own file.
    let t = instruction_target(dir.path(), &harnesses(&[AgentKind::ClaudeCode]));
    assert_eq!(
        (t.path.as_str(), t.readers.as_slice()),
        ("CLAUDE.md", &[AgentKind::ClaudeCode][..])
    );
    // One reader each: AGENTS.md on a tie.
    let t = instruction_target(
        dir.path(),
        &harnesses(&[AgentKind::ClaudeCode, AgentKind::Codex]),
    );
    assert_eq!(t.path, "AGENTS.md");
    // Only CLAUDE.md there: Claude Code and OpenCode (its fallback) both read
    // it, a new AGENTS.md would be read by OpenCode alone.
    let dir = root(&[("CLAUDE.md", "be brief\n")]);
    let t = instruction_target(
        dir.path(),
        &harnesses(&[AgentKind::ClaudeCode, AgentKind::OpenCode]),
    );
    assert_eq!(t.path, "CLAUDE.md");
    assert_eq!(t.readers.len(), 2);
    assert!(t.unseen_by.is_empty());
    // Codex's override file is what Codex reads when it is there.
    let dir = root(&[("AGENTS.override.md", "x\n"), ("AGENTS.md", "y\n")]);
    let t = instruction_target(dir.path(), &harnesses(&[AgentKind::Codex]));
    assert_eq!(t.path, "AGENTS.override.md");
}

#[test]
fn an_import_counts_as_reading() {
    let dir = root(&[
        ("CLAUDE.md", "Read this:\n@AGENTS.md\n"),
        ("AGENTS.md", "rules\n"),
    ]);
    let t = instruction_target(dir.path(), &harnesses(&ALL));
    assert_eq!(t.path, "AGENTS.md");
    assert_eq!(t.readers.len(), 3, "{t:?}");
    assert!(t.unseen_by.is_empty());
    assert!(imports("see @./AGENTS.md.", "@", "AGENTS.md"));
    assert!(imports("- @AGENTS.md)", "@", "AGENTS.md"));
    // Not inside a code block or a code span, and not another file.
    assert!(!imports("```\n@AGENTS.md\n```\n", "@", "AGENTS.md"));
    assert!(!imports("`@AGENTS.md`", "@", "AGENTS.md"));
    assert!(!imports("@docs/AGENTS.md", "@", "AGENTS.md"));
    // Codex has no imports: a CLAUDE.md naming AGENTS.md does not make it
    // read CLAUDE.md.
    let dir = root(&[("CLAUDE.md", "@AGENTS.md\n")]);
    let t = instruction_target(dir.path(), &harnesses(&[AgentKind::Codex]));
    assert_eq!((t.path.as_str(), t.exists), ("AGENTS.md", false));
}

#[test]
fn agents_md_when_none_exists() {
    let dir = root(&[]);
    let t = instruction_target(dir.path(), &harnesses(&ALL));
    assert_eq!(t.path, "AGENTS.md");
    assert!(!t.exists);
    assert!(t.text.is_empty());
    // Claude Code reads AGENTS.md where there is no CLAUDE.md.
    assert_eq!(t.readers, ALL.to_vec());
    // Nobody in use yet: still AGENTS.md.
    assert_eq!(instruction_target(dir.path(), &[]).path, "AGENTS.md");
    // A symlinked CLAUDE.md is not a file to write to.
    #[cfg(unix)]
    {
        let other = root(&[("elsewhere.md", "x\n")]);
        std::os::unix::fs::symlink(
            other.path().join("elsewhere.md"),
            dir.path().join("CLAUDE.md"),
        )
        .unwrap();
        let t = instruction_target(dir.path(), &harnesses(&[AgentKind::ClaudeCode]));
        assert_eq!((t.path.as_str(), t.exists), ("AGENTS.md", false));
    }
}

#[test]
fn insert_line_goes_under_a_conventions_heading() {
    let existing = "# Project\n\nIntro.\n\n## Coding conventions\n\n- Use tabs.\n- Keep it short.\n\n### Naming\n\nsnake_case.\n\n## Other\n\nText.\n";
    let out = insert_line(existing, "Run task fmt before committing.").unwrap();
    assert_eq!(
        out,
        "# Project\n\nIntro.\n\n## Coding conventions\n\n- Use tabs.\n- Keep it short.\n- Run task fmt before committing.\n\n### Naming\n\nsnake_case.\n\n## Other\n\nText.\n"
    );
    // A section of prose gets the item after a blank line; the last section
    // of the file too.
    let existing = "# Guidelines\nBe kind.";
    assert_eq!(
        insert_line(existing, "- Write tests first").unwrap(),
        "# Guidelines\nBe kind.\n\n- Write tests first\n"
    );
    // An empty section.
    assert_eq!(
        insert_line("## Rules\n## Next\nx\n", "No force pushes.").unwrap(),
        "## Rules\n\n- No force pushes.\n\n## Next\nx\n"
    );
    // A heading in a code block is not a section.
    let fenced = "Intro\n```\n## Rules\n```\n";
    assert!(
        insert_line(fenced, "Lint first.")
            .unwrap()
            .ends_with("```\n\n## Conventions\n\n- Lint first.\n")
    );
}

#[test]
fn insert_line_appends_a_section_otherwise() {
    assert_eq!(
        insert_line("# Project\n\nAbout it.\n\n", "Use bun, not npm.").unwrap(),
        "# Project\n\nAbout it.\n\n## Conventions\n\n- Use bun, not npm.\n"
    );
    assert_eq!(
        insert_line("", "Use bun, not npm.").unwrap(),
        "## Conventions\n\n- Use bun, not npm.\n"
    );
    // One line, whatever it was given.
    assert_eq!(
        insert_line("", "  use   bun\n not npm ").unwrap(),
        "## Conventions\n\n- use bun not npm\n"
    );
}

#[test]
fn insert_line_is_none_when_already_written() {
    let existing = "## Conventions\n\n- Use **bun**, not npm!\n";
    assert!(already_written(existing, "use bun not npm"));
    assert!(insert_line(existing, "Use bun, not NPM.").is_none());
    assert!(insert_line(existing, "   ").is_none());
    // A word inside another is not the line.
    assert!(!already_written("we unuse bun", "use bun"));
    assert!(insert_line(existing, "Use bun for scripts").is_some());
}

/// Plan 70 L9: in a developer's own file raum writes only inside its
/// block, and takes out only what it put there.
#[test]
fn the_raum_block_merges_with_what_the_developer_wrote() {
    let mine = "# My rules\n\nBe brief.\n";
    let one = insert_in_raum_block(mine, "Use bun, never npm.")
        .unwrap()
        .unwrap();
    assert_eq!(
        one,
        "# My rules\n\nBe brief.\n\n<!-- raum: conventions -->\n- Use bun, never npm.\n<!-- /raum \
         -->\n"
    );
    let two = insert_in_raum_block(&one, "- Run the linter first")
        .unwrap()
        .unwrap();
    assert_eq!(
        two,
        "# My rules\n\nBe brief.\n\n<!-- raum: conventions -->\n- Use bun, never npm.\n- Run the \
         linter first\n<!-- /raum -->\n"
    );
    // Said already, anywhere in the file: nothing to write.
    assert_eq!(insert_in_raum_block(&two, "use BUN never npm"), Ok(None));
    assert_eq!(insert_in_raum_block(mine, "be brief"), Ok(None));
    // A new file is only the block.
    assert_eq!(
        insert_in_raum_block("", "Use bun.").unwrap().unwrap(),
        "<!-- raum: conventions -->\n- Use bun.\n<!-- /raum -->\n"
    );
    // A block that cannot be told apart is never written to.
    for broken in [
        "<!-- raum: conventions -->\n- x\n",
        "<!-- /raum -->\n<!-- raum: conventions -->\n",
        "<!-- raum: conventions -->\n<!-- /raum -->\n<!-- raum: conventions -->\n<!-- /raum -->\n",
    ] {
        assert_eq!(
            insert_in_raum_block(broken, "Use bun."),
            Err(MalformedBlock)
        );
        assert_eq!(remove_from_raum_block(broken, "x"), None);
    }

    // Taking them out again gives back exactly what was there.
    let back = remove_from_raum_block(&two, "Run the linter first").unwrap();
    assert_eq!(back, one);
    assert_eq!(
        remove_from_raum_block(&back, "Use bun, never npm.").unwrap(),
        mine
    );
    assert_eq!(
        remove_from_raum_block(
            "<!-- raum: conventions -->\n- Use bun.\n<!-- /raum -->\n",
            "Use bun."
        ),
        Some(String::new())
    );
    // A line edited by hand, or one outside the block, is left alone.
    let edited = two.replace("- Run the linter first", "- Run the linter first, always");
    assert_eq!(
        remove_from_raum_block(&edited, "Run the linter first"),
        None
    );
    assert_eq!(remove_from_raum_block(mine, "Be brief."), None);
}
