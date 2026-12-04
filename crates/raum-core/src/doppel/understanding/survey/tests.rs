use std::fmt::Write as _;
use std::fs;

use super::*;

/// A temporary project: files written under a root, and the
/// `git ls-files -s` output that would list them (blob = content digest).
struct Repo {
    dir: tempfile::TempDir,
    listed: Vec<(String, String)>,
}

impl Repo {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            listed: Vec::new(),
        }
    }

    fn file(mut self, rel: &str, text: &str) -> Self {
        let path = self.dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        let blob = format!("{}{}", sha8(text), "0".repeat(32));
        self.listed.retain(|(p, _)| p != rel);
        self.listed.push((rel.to_string(), blob));
        self
    }

    fn ls_files(&self) -> String {
        self.listed.iter().fold(String::new(), |mut out, (p, b)| {
            let _ = writeln!(out, "100644 {b} 0\t{p}");
            out
        })
    }

    fn survey(&self) -> Survey {
        survey(self.dir.path(), &self.ls_files())
    }
}

fn lines(n: usize, f: impl Fn(usize) -> String) -> String {
    (1..=n).map(f).collect::<Vec<_>>().join("\n") + "\n"
}

fn material<'a>(s: &'a Survey, stage: LifeStage, path: &str) -> Option<&'a Material> {
    s.material.get(&stage)?.iter().find(|m| m.path == path)
}

const BICEP: &str = r"param location string = resourceGroup().location

resource web 'Microsoft.Web/sites@2022-03-01' = {
  name: 'raum-web'
  location: location
}

resource ai 'Microsoft.Insights/components@2020-02-02' = {
  name: 'web-ai'
  location: location
  kind: 'web'
}
";

#[test]
fn azure_monitoring_is_found_in_bicep_and_appsettings() {
    let repo = Repo::new().file("infra/main.bicep", BICEP).file(
        "src/appsettings.json",
        "{\n  \"Logging\": {},\n  \"ApplicationInsights\": {\n    \"ConnectionString\": \"\"\n  }\n}\n",
    );
    let s = repo.survey();
    let observe = &s.markers[&LifeStage::Observe];
    let in_bicep = observe
        .iter()
        .find(|m| m.path == "infra/main.bicep")
        .expect("the bicep file names App Insights");
    assert_eq!(
        (in_bicep.line, in_bicep.provider, in_bicep.slot),
        (8, Some("app_insights"), "monitoring")
    );
    let in_settings = observe
        .iter()
        .find(|m| m.path == "src/appsettings.json")
        .expect("appsettings names App Insights");
    assert_eq!(
        (in_settings.line, in_settings.provider),
        (3, Some("app_insights"))
    );
    // The web app is a deploy marker in the same file.
    let deploy = &s.markers[&LifeStage::Deploy];
    assert!(
        deploy
            .iter()
            .any(|m| m.provider == Some("azure_web_app") && m.line == 3)
    );
    // The bicep file is material for how it is watched too, with its lines.
    let m = material(&s, LifeStage::Observe, "infra/main.bicep").expect("observe material");
    assert!(m.whole);
    assert!(m.lines.contains(&(9, "  name: 'web-ai'".to_string())));
    assert!(material(&s, LifeStage::Deploy, "infra/main.bicep").is_some());
}

#[test]
fn secret_files_are_never_opened() {
    let repo = Repo::new()
        .file("infra/.env", "TOKEN=hunter2-secret-value\n")
        .file("infra/id_rsa", "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n")
        .file("infra/tls.pem", "certificate\n")
        .file(
            "infra/key.yaml",
            "a: 1\n-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----\nb: 2\n",
        )
        .file(
            "infra/secret.yaml",
            "apiVersion: v1\nkind: Secret\ndata:\n  x: eA==\n",
        )
        .file("infra/app.yaml", "name: web\nDB_PASSWORD: hunter2\n");
    let s = repo.survey();
    let shown: Vec<&str> = s
        .material
        .values()
        .flatten()
        .map(|m| m.path.as_str())
        .collect();
    for never in [
        "infra/.env",
        "infra/id_rsa",
        "infra/tls.pem",
        "infra/key.yaml",
        "infra/secret.yaml",
    ] {
        assert!(!shown.contains(&never), "{never} was shown");
    }
    let app = material(&s, LifeStage::Deploy, "infra/app.yaml").unwrap();
    let text: String = app.lines.iter().map(|(_, l)| l.as_str()).collect();
    assert!(!text.contains("hunter2"), "{text}");
    assert_eq!(app.lines[1].0, 2, "a blanked value keeps its line");
}

#[test]
fn the_survey_stays_within_its_caps() {
    // 600 small matching files, 40 for each of 15 rules: the file cap.
    let mut repo = Repo::new();
    let dirs = [
        "infra",
        "deploy",
        "k8s",
        "kubernetes",
        "helm",
        "charts",
        "terraform",
        "ansible",
        "nomad",
        ".github/workflows",
        "grafana",
        ".changeset",
        ".husky",
    ];
    for n in 0..40 {
        for dir in dirs {
            repo = repo.file(&format!("{dir}/f{n:02}.yaml"), "k: v\n");
        }
        repo = repo
            .file(&format!("otel{n:02}.yaml"), "k: v\n")
            .file(&format!("prometheus{n:02}.yml"), "k: v\n");
    }
    assert_eq!(repo.listed.len(), 600);
    let s = repo.survey();
    assert_eq!(s.files_read, MAX_SURVEY_FILES);
    assert!(s.bytes_read <= MAX_SURVEY_BYTES);
    assert!(!s.unread.is_empty(), "the caps left material unread");
    let shown: usize = s.material.values().flatten().count();
    assert!(shown >= MAX_SURVEY_FILES, "{shown}");

    // Large files: the byte cap.
    let big = format!("k: {}\n", "v".repeat(250)).repeat(1_000);
    let mut repo = Repo::new();
    for n in 0..30 {
        repo = repo
            .file(&format!("infra/f{n:02}.yaml"), &big)
            .file(&format!("deploy/f{n:02}.yaml"), &big);
    }
    let s = repo.survey();
    assert!(s.bytes_read <= MAX_SURVEY_BYTES, "{}", s.bytes_read);
    assert!(
        s.bytes_read + big.len() > MAX_SURVEY_BYTES,
        "{}",
        s.bytes_read
    );
    assert!(s.unread.contains(&LifeStage::Deploy));
}

#[test]
fn excerpts_carry_the_files_own_line_numbers() {
    let doc = {
        let mut text = String::from("# raum\n\nA terminal for agents.\n\n");
        for n in 0..150 {
            let _ = write!(text, "## Part {n}\n\nWhat part {n} does.\n\n");
            text.push_str(&"filler line\n".repeat(3));
            text.push('\n');
        }
        text
    };
    let repo = Repo::new()
        .file(
            "Taskfile.yml",
            "version: '3'\ntasks:\n  build:\n    cmds: [cargo build]\n",
        )
        .file("README.md", &doc);
    let s = repo.survey();
    let task = material(&s, LifeStage::Build, "Taskfile.yml").unwrap();
    let text = excerpt(task, 10_000);
    assert!(text.starts_with("   1| version: '3'\n"), "{text}");
    assert!(text.contains("   4|     cmds: [cargo build]"), "{text}");

    // An outlined doc keeps its own numbers: headings and opening lines.
    let readme = material(&s, LifeStage::Product, "README.md").unwrap();
    assert!(!readme.whole);
    assert_eq!(readme.lines[0], (1, "# raum".to_string()));
    assert_eq!(readme.lines[1], (3, "A terminal for agents.".to_string()));
    let (n, heading) = &readme.lines[2];
    assert_eq!((*n, heading.as_str()), (5, "## Part 0"));
    assert!(!readme.lines.iter().any(|(_, l)| l == "filler line"));
    let text = excerpt(readme, 10_000);
    assert!(text.contains("   …\n   5| ## Part 0"), "{text}");
    // A closed code block ends a section's opening text.
    let fenced = format!(
        "# Use\n\n```sh\ntask dev\n```\nmore words\n\n{}",
        "## Rest\n\nfiller words\n\n".repeat(400)
    );
    let s = Repo::new().file("README.md", &fenced).survey();
    let readme = material(&s, LifeStage::Product, "README.md").unwrap();
    let kept: Vec<&str> = readme.lines.iter().map(|(_, l)| l.as_str()).collect();
    assert_eq!(&kept[..4], ["# Use", "```sh", "task dev", "```"]);
    assert_eq!(readme.lines[4], (8, "## Rest".to_string()));
    // A cut excerpt says so.
    let s = repo.survey();
    let readme = material(&s, LifeStage::Product, "README.md").unwrap();
    assert!(excerpt(readme, 60).ends_with("   …\n"));
}

#[test]
fn long_files_show_windows_around_markers() {
    let workflow = lines(400, |n| match n {
        200 => "      - uses: azure/webapps-deploy@v3".to_string(),
        201 => "        with: { app-name: raum-web }".to_string(),
        _ => format!("      # step {n}"),
    });
    let repo = Repo::new().file(".github/workflows/deploy.yml", &workflow);
    let s = repo.survey();
    let m = material(&s, LifeStage::Deploy, ".github/workflows/deploy.yml").unwrap();
    assert!(!m.whole);
    let numbers: Vec<u32> = m.lines.iter().map(|(n, _)| *n).collect();
    // The head, then the window around the marker; nothing far from it.
    assert!(numbers.contains(&1) && numbers.contains(&40));
    assert!(numbers.contains(&192) && numbers.contains(&208));
    assert!(!numbers.contains(&100) && !numbers.contains(&209) && !numbers.contains(&191));
    assert!(
        m.lines
            .contains(&(200, "      - uses: azure/webapps-deploy@v3".to_string()))
    );
    assert!(excerpt(m, 100_000).contains("   …\n 192|"));
}

#[test]
fn ls_files_stage_output_parses_paths_and_blobs() {
    let out = "100644 0123456789abcdef0123456789abcdef01234567 0\tREADME.md\n\
               100644 1111111111111111111111111111111111111111 0\tdocs/my notes.md\n\
               100644 2222222222222222222222222222222222222222 0\tdocs/über.md\n\
               100644 3333333333333333333333333333333333333333 0\t\"odd\\\"name\\tx.md\"\n\
               100644 4444444444444444444444444444444444444444 0\t\"notes-\\303\\274ber.md\"\n\
               garbage line\n";
    let parsed = parse_ls_files_stage(out);
    assert_eq!(
        parsed,
        vec![
            (
                "README.md".to_string(),
                "0123456789abcdef0123456789abcdef01234567".to_string()
            ),
            (
                "docs/my notes.md".to_string(),
                "1111111111111111111111111111111111111111".to_string()
            ),
            (
                "docs/über.md".to_string(),
                "2222222222222222222222222222222222222222".to_string()
            ),
            (
                "odd\"name\tx.md".to_string(),
                "3333333333333333333333333333333333333333".to_string()
            ),
            (
                "notes-über.md".to_string(),
                "4444444444444444444444444444444444444444".to_string()
            ),
        ]
    );
}

#[test]
fn code_entries_from_manifests_lockfiles_workflows_and_bots() {
    let repo = Repo::new()
        .file("Cargo.toml", "[workspace]\nmembers = []\n")
        .file(
            "Cargo.lock",
            "# This file is automatically @generated by Cargo.\nversion = 4\n",
        )
        .file("frontend/package.json", "{\n  \"name\": \"web\"\n}\n")
        .file("frontend/tsconfig.json", "{}\n")
        .file("frontend/bun.lock", "{\n  \"lockfileVersion\": 1\n}\n")
        .file(".github/workflows/ci.yml", "name: CI\non: push\n")
        .file(".github/workflows/release.yml", "name: Release\non: push\n")
        .file(".github/dependabot.yml", "version: 2\nupdates: []\n");
    let s = repo.survey();
    let entry = |kind: &str| {
        s.code_entries
            .iter()
            .find(|d| d.slot.kind() == kind)
            .unwrap_or_else(|| panic!("no {kind} entry"))
    };
    let languages = entry("stack.languages");
    assert_eq!(
        languages.text,
        "Rust (Cargo.toml), TypeScript (frontend/package.json)"
    );
    assert_eq!(
        languages.cites[0],
        Cite::File {
            path: "Cargo.toml".into(),
            line: 1,
            quote: "[workspace]".into(),
            blob: repo.listed[0].1.clone(),
        }
    );
    assert_eq!(
        entry("dependencies.ecosystems").text,
        "cargo (Cargo.lock), bun (frontend/bun.lock)"
    );
    assert_eq!(
        entry("workflow.ci").text,
        "GitHub Actions: ci.yml, release.yml"
    );
    assert_eq!(entry("workflow.ci").cites.len(), 2);
    assert_eq!(
        entry("dependencies.upkeep").text,
        "Dependabot (.github/dependabot.yml)"
    );
    // They go into the model as code's own, cited.
    let mut model = crate::doppel::understanding::Understanding::default();
    for d in s.code_entries.clone() {
        model
            .add(d, crate::doppel::origin::Origin::ObservedByCode, 1)
            .unwrap();
    }
    assert_eq!(model.entries.len(), 4);

    // Nothing to say: no entry.
    assert!(
        Repo::new()
            .file("notes.txt", "hi\n")
            .survey()
            .code_entries
            .is_empty()
    );
}

fn shown_bicep() -> Shown {
    let repo = Repo::new().file("infra/main.bicep", BICEP);
    let s = repo.survey();
    let mut shown = Shown::default();
    let m = material(&s, LifeStage::Deploy, "infra/main.bicep").unwrap();
    shown.show(m, s.blobs.get("infra/main.bicep"));
    shown.chats.insert(2, ("Claude Code".into(), 77));
    shown
}

#[test]
fn a_quote_within_three_lines_verifies_and_moves_the_line() {
    let shown = shown_bicep();
    let cite = parse_cite(r#"infra/main.bicep:6 "name:   'web-ai'""#).unwrap();
    let Some(Cite::File {
        path,
        line,
        quote,
        blob,
    }) = verify(&cite, &shown)
    else {
        panic!("verified");
    };
    assert_eq!((path.as_str(), line), ("infra/main.bicep", 9));
    assert_eq!(quote, "name: 'web-ai'");
    assert_eq!(blob, shown.blobs["infra/main.bicep"]);
    // Four lines away is too far; the wrong case is another quote.
    let far = parse_cite(r#"infra/main.bicep:13 "name: 'web-ai'""#).unwrap();
    assert_eq!(verify(&far, &shown), None);
    let case = parse_cite(r#"infra/main.bicep:9 "NAME: 'web-ai'""#).unwrap();
    assert_eq!(verify(&case, &shown), None);
    // Too short a quote proves nothing.
    let short = parse_cite(r#"infra/main.bicep:9 "na""#).unwrap();
    assert_eq!(verify(&short, &shown), None);
    // Not a cite at all.
    assert_eq!(parse_cite("the bicep file"), None);
}

#[test]
fn a_cite_to_a_file_not_shown_is_refused() {
    let shown = shown_bicep();
    let cite = parse_cite(r#"infra/other.bicep:9 "name: 'web-ai'""#).unwrap();
    assert_eq!(verify(&cite, &shown), None);
    // A line of a shown file that was not itself shown.
    let mut partial = Shown::default();
    partial.files.insert(
        "deploy.yml".into(),
        BTreeMap::from([(1, "name: deploy".to_string())]),
    );
    let unseen = parse_cite(r#"deploy.yml:30 "azure/webapps-deploy""#).unwrap();
    assert_eq!(verify(&unseen, &partial), None);
}

#[test]
fn a_scope_value_must_appear_on_its_line() {
    let shown = shown_bicep();
    assert_eq!(
        verify_value("web-ai", "infra/main.bicep", 8, &shown),
        Some(9)
    );
    assert_eq!(
        verify_value("web-ai", "infra/main.bicep", 9, &shown),
        Some(9)
    );
    assert_eq!(verify_value("web-ai", "infra/main.bicep", 11, &shown), None);
    assert_eq!(verify_value("rg-web", "infra/main.bicep", 9, &shown), None);
    assert_eq!(verify_value("web-ai", "infra/other.bicep", 9, &shown), None);
    assert_eq!(verify_value("", "infra/main.bicep", 9, &shown), None);
}

#[test]
fn a_chat_cite_must_name_a_chat_shown() {
    let shown = shown_bicep();
    assert_eq!(
        verify(&parse_cite("chat 2").unwrap(), &shown),
        Some(Cite::Chat {
            harness: "Claude Code".into(),
            at_ms: 77
        })
    );
    assert_eq!(parse_cite("Chat #2"), Some(RawCite::Chat { n: 2 }));
    assert_eq!(verify(&parse_cite("chat 3").unwrap(), &shown), None);
}

#[test]
fn a_stage_digest_changes_when_its_material_changes() {
    let base = Repo::new()
        .file(".github/workflows/ci.yml", "name: CI\n")
        .file("Cargo.toml", "[package]\nname = \"x\"\n");
    let before = base.survey();
    // The same files: the same digests.
    assert_eq!(base.survey().digests, before.digests);

    let edited = base.file(".github/workflows/ci.yml", "name: CI\non: push\n");
    let after = edited.survey();
    assert_ne!(
        after.digests[&LifeStage::Workflow],
        before.digests[&LifeStage::Workflow]
    );
    assert_eq!(
        after.digests[&LifeStage::Stack],
        before.digests[&LifeStage::Stack]
    );

    // A new bicep file is new deploy material.
    let more = edited.file("infra/main.bicep", BICEP);
    let grown = more.survey();
    assert_ne!(
        grown.digests.get(&LifeStage::Deploy),
        after.digests.get(&LifeStage::Deploy)
    );
}
