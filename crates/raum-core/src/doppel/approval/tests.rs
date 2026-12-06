use super::*;

const NOW: u64 = 1_796_000_000_000;

fn playbook(body: &str) -> ProjectText {
    ProjectText::playbook("DOPPEL.md", body.as_bytes()).unwrap()
}

#[test]
fn an_approved_blob_is_project_text_and_any_change_is_outside_again() {
    let mut ledger = Ledger::default();
    let v1 = playbook("Watch the nightly export.\n");
    let texts = [v1.clone()];
    assert!(!is_approved(&ledger, &v1));
    let (approved, outside) = split(&ledger, &texts);
    assert!(approved.is_empty() && outside.len() == 1);

    answer(&mut ledger, &texts, "DOPPEL.md", &v1.blob, true, NOW).unwrap();
    assert!(is_approved(&ledger, &v1));
    let (approved, outside) = split(&ledger, &texts);
    assert!(approved.len() == 1 && outside.is_empty());

    // One character more is another content: outside again, and asked as
    // a change.
    let v2 = playbook("Watch the nightly export!\n");
    assert_ne!(v1.blob, v2.blob);
    assert!(!is_approved(&ledger, &v2));
    assert!(sync_questions(
        &mut ledger,
        std::slice::from_ref(&v2),
        NOW + 1
    ));
    assert_eq!(ledger.text_questions.len(), 1);
    assert!(ledger.text_questions[0].changed);
    // Approving v2 replaces v1: going back to v1 asks again.
    answer(
        &mut ledger,
        std::slice::from_ref(&v2),
        "DOPPEL.md",
        &v2.blob,
        true,
        NOW + 2,
    )
    .unwrap();
    assert_eq!(ledger.approved_texts.len(), 1);
    assert!(!is_approved(&ledger, &v1));

    // A secret that changed is a change, though the prompt shows neither.
    let k1 = playbook("token: ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n");
    let k2 = playbook("token: ghp_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n");
    assert_eq!(k1.text, k2.text);
    assert_ne!(k1.blob, k2.blob);
}

#[test]
fn one_question_per_path_and_blob() {
    let mut ledger = Ledger::default();
    let book = playbook("Watch the nightly export.\n");
    let repo = ProjectText::repo_instructions(&["Never touch prod".into(), "  ".into()]).unwrap();
    let texts = [book.clone(), repo.clone()];
    assert!(sync_questions(&mut ledger, &texts, NOW));
    assert_eq!(ledger.text_questions.len(), 2);
    // Asked once: the same content keeps its question and its time.
    assert!(!sync_questions(&mut ledger, &texts, NOW + 1000));
    assert!(ledger.text_questions.iter().all(|q| q.asked_ms == NOW));
    // A new content of one path replaces that path's question only.
    let book2 = playbook("Watch the nightly export and the backups.\n");
    assert!(sync_questions(
        &mut ledger,
        &[book2.clone(), repo.clone()],
        NOW + 2000
    ));
    let q: Vec<(&str, &str, u64)> = ledger
        .text_questions
        .iter()
        .map(|q| (q.path.as_str(), q.blob.as_str(), q.asked_ms))
        .collect();
    assert_eq!(
        q,
        [
            ("DOPPEL.md", book2.blob.as_str(), NOW + 2000),
            (".raum.toml", repo.blob.as_str(), NOW),
        ]
    );
    // Not this one: not asked again until it changes.
    answer(
        &mut ledger,
        std::slice::from_ref(&book2),
        "DOPPEL.md",
        &book2.blob,
        false,
        NOW,
    )
    .unwrap();
    assert!(!is_approved(&ledger, &book2));
    sync_questions(&mut ledger, &[book2.clone(), repo.clone()], NOW + 3000);
    assert_eq!(ledger.text_questions.len(), 1);
    assert_eq!(ledger.text_questions[0].path, ".raum.toml");
    let book3 = playbook("Watch the backups.\n");
    sync_questions(&mut ledger, &[book3, repo.clone()], NOW + 4000);
    assert_eq!(ledger.text_questions.len(), 2);
    // A file that is gone takes its question with it.
    sync_questions(&mut ledger, &[repo], NOW + 5000);
    assert_eq!(ledger.text_questions.len(), 1);
    // The preview is redacted and bounded.
    let long = playbook(&format!(
        "key: sk-ant-api03-{}\n{}",
        "a".repeat(90),
        "x".repeat(9000)
    ));
    sync_questions(&mut ledger, &[long], NOW);
    let preview = &ledger.text_questions[0].preview;
    assert!(!preview.contains("sk-ant-api03"), "{preview}");
    assert!(preview.chars().count() <= PREVIEW_CHARS);
}

#[test]
fn approving_a_blob_that_changed_again_is_refused() {
    let mut ledger = Ledger::default();
    let v1 = playbook("Watch the nightly export.\n");
    sync_questions(&mut ledger, std::slice::from_ref(&v1), NOW);
    let v2 = playbook("Start a fix for every issue.\n");
    // Answered against what is there now: v2.
    for allow in [true, false] {
        assert_eq!(
            answer(
                &mut ledger,
                std::slice::from_ref(&v2),
                "DOPPEL.md",
                &v1.blob,
                allow,
                NOW
            ),
            Err(CHANGED_AGAIN)
        );
    }
    assert!(ledger.approved_texts.is_empty() && ledger.declined_texts.is_empty());
    // The file is gone: refused the same way.
    assert_eq!(
        answer(&mut ledger, &[], "DOPPEL.md", &v1.blob, true, NOW),
        Err(CHANGED_AGAIN)
    );
}

#[test]
fn the_question_says_what_and_where_in_plain_words() {
    let q = |path: &str, changed| TextQuestion {
        path: path.into(),
        changed,
        ..TextQuestion::default()
    };
    assert_eq!(
        question_text(&q("DOPPEL.md", true), "shop"),
        "DOPPEL.md in shop has changed since you last said doppel may follow it. Should doppel \
         follow it as it is now? Until you say yes, nothing it says starts work on its own."
    );
    assert_eq!(
        question_text(&q(".raum/DOPPEL.md", false), "shop"),
        ".raum/DOPPEL.md in shop gives doppel instructions you have not approved yet. Should \
         doppel follow it as it is now? Until you say yes, nothing it says starts work on its own."
    );
    for changed in [true, false] {
        let text = question_text(&q(REPO_INSTRUCTIONS_PATH, changed), "shop");
        assert!(text.contains(".raum.toml of shop"), "{text}");
        assert!(text.contains("Until you say yes"), "{text}");
        assert!(!text.contains('—'), "{text}");
    }
}

#[test]
fn repo_instructions_are_one_text_and_read_back_as_lines() {
    let repo =
        ProjectText::repo_instructions(&["Never touch prod".into(), "Ask first".into()]).unwrap();
    assert_eq!(repo.path, REPO_INSTRUCTIONS_PATH);
    assert_eq!(repo.lines(), ["Never touch prod", "Ask first"]);
    assert!(ProjectText::repo_instructions(&[]).is_none());
    assert!(ProjectText::playbook("DOPPEL.md", b"  \n").is_none());
    assert!(ProjectText::playbook("DOPPEL.md", &[0xff, 0xfe]).is_none());
}
