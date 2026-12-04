//! Fixtures for the state and overview tests: a model noted the way a
//! study notes it, the built-in sources as a fresh project has them.

use std::collections::BTreeMap;

use super::{
    Cite, EntryDraft, NowLine, Part, ScopeFrom, ScopeValue, SightInput, StageSight, no_log_reader,
    parse_slot, stage_sights,
};
use crate::config::DoppelConfig;
use crate::doppel::model::Ledger;
use crate::doppel::origin::Origin;
use crate::doppel::sources::{SourceState, SourceView, source_views};

/// 4 Dec 2026, 12:00 UTC.
pub const NOW: u64 = 1_796_385_600_000;
pub const DAY: u64 = 24 * 60 * 60 * 1000;

pub fn file(path: &str, line: u32, quote: &str) -> Cite {
    Cite::File {
        path: path.into(),
        line,
        quote: quote.into(),
        blob: "b1".into(),
    }
}

fn add(
    l: &mut Ledger,
    slot: &str,
    text: &str,
    absent: bool,
    cite: Cite,
    part: Option<Part>,
) -> String {
    l.understanding
        .add(
            EntryDraft {
                slot: parse_slot(slot).unwrap(),
                text: text.into(),
                absent,
                cites: vec![cite],
                part,
            },
            Origin::ModelFromProject,
            NOW,
        )
        .unwrap()
}

/// An entry a study noted from a file line.
pub fn note(l: &mut Ledger, slot: &str, text: &str, cite: Cite) -> String {
    add(l, slot, text, false, cite, None)
}

/// "Does not apply here", with its reason.
pub fn none(l: &mut Ledger, slot: &str, reason: &str, cite: Cite) -> String {
    add(l, slot, reason, true, cite, None)
}

/// A part `provider:name` with `scope` values from the file it is cited in.
pub fn part(
    l: &mut Ledger,
    slot: &str,
    provider: &str,
    name: &str,
    scope: &[(&str, &str)],
    cite: Cite,
) -> String {
    let path = match &cite {
        Cite::File { path, .. } => path.clone(),
        _ => String::new(),
    };
    let scope: BTreeMap<String, ScopeValue> = scope
        .iter()
        .map(|(k, v)| {
            (
                (*k).to_string(),
                ScopeValue {
                    value: (*v).to_string(),
                    from: ScopeFrom::File {
                        path: path.clone(),
                        line: 2,
                    },
                },
            )
        })
        .collect();
    add(
        l,
        slot,
        &format!("Runs as {name}"),
        false,
        cite,
        Some(Part {
            provider: provider.into(),
            name: name.into(),
            scope,
            deployed: Some(true),
        }),
    )
}

/// The built-in sources of a project nobody changed anything for.
pub fn sources() -> Vec<SourceView> {
    source_views(
        &DoppelConfig::default(),
        &SourceState::default(),
        |_| false,
        0,
    )
}

pub fn sights(l: &Ledger, sources: &[SourceView], observe_off: bool) -> Vec<StageSight> {
    stage_sights(&SightInput {
        ledger: l,
        sources,
        observe_off,
        operate: &no_log_reader,
        now_ms: NOW,
        offset_min: 0,
    })
}

/// The "right now" texts of one stage.
pub fn now_texts(sights: &[StageSight], stage: super::LifeStage) -> Vec<String> {
    sights
        .iter()
        .find(|s| s.stage == stage)
        .map(|s| s.now.iter().map(|l: &NowLine| l.text.clone()).collect())
        .unwrap_or_default()
}

/// A shop on Fly.io whose study converged: every stage but how it is
/// watched and how secrets are kept has something.
pub fn shop() -> Ledger {
    let mut l = Ledger::default();
    note(
        &mut l,
        "product.what",
        "An online shop for handmade lamps",
        file("README.md", 1, "# Lamp shop"),
    );
    note(
        &mut l,
        "product.users",
        "Customers who buy lamps",
        file("README.md", 3, "for our customers"),
    );
    note(
        &mut l,
        "stack.languages",
        "TypeScript with Next.js",
        file("package.json", 5, "\"next\": \"15.1.0\""),
    );
    note(
        &mut l,
        "stack.components",
        "One Next.js app",
        file("package.json", 2, "\"name\": \"shop\""),
    );
    note(
        &mut l,
        "build.build",
        "`npm run build`",
        file("package.json", 7, "\"build\": \"next build\""),
    );
    note(
        &mut l,
        "build.test",
        "`npm test`",
        file("package.json", 8, "\"test\": \"vitest\""),
    );
    note(
        &mut l,
        "workflow.flow",
        "Pull requests into main, squash-merged",
        file("CONTRIBUTING.md", 4, "squash"),
    );
    note(
        &mut l,
        "workflow.ci",
        "GitHub Actions `ci.yml` runs lint and tests on every push",
        file(".github/workflows/ci.yml", 1, "name: ci"),
    );
    none(
        &mut l,
        "release.process",
        "it is deployed from main, not released",
        file("README.md", 9, "deploys from main"),
    );
    part(
        &mut l,
        "deploy.targets",
        "fly",
        "shop-web",
        &[],
        file("fly.toml", 1, "app = \"shop-web\""),
    );
    note(
        &mut l,
        "deploy.pipeline",
        "`fly deploy` from the `deploy.yml` workflow",
        file(".github/workflows/deploy.yml", 12, "fly deploy"),
    );
    note(
        &mut l,
        "dependencies.ecosystems",
        "npm with package-lock.json",
        file("package-lock.json", 1, "\"lockfileVersion\": 3"),
    );
    note(
        &mut l,
        "dependencies.upkeep",
        "Dependabot opens npm updates weekly",
        file(".github/dependabot.yml", 3, "package-ecosystem: npm"),
    );
    l.understanding.round.converged_ms = NOW - 60_000;
    l.understanding.round.listed =
        "3 docs, 12 chats (Claude Code) and 2 infrastructure files".into();
    l
}
