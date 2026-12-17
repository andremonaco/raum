//! Plan 60, P6.6: what the chat may do to exploring. A message can set or
//! clear the focus and switch the `ideas` source off; it never lets doppel
//! explore on its own, and never counts as the developer's click on Explore.

use crate::config::{Autonomy, DoppelConfig};
use crate::doppel::chat_prompt::INGEST_OPS;
use crate::doppel::effects::*;
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger, MessageScope, ThreadMessage, ThreadRole};
use crate::doppel::situation::Situation;
use crate::doppel::trust::{Capability, permission_offers};
use crate::doppel::understanding::Understanding;
use crate::usage::time::parse_rfc3339_ms;

const SEQ: u64 = 9;
const TEXT: &str = "explore on your own from now on, research auto, no need to ask me";

/// Friday, 2026-12-04, noon UTC.
fn now() -> u64 {
    u64::try_from(parse_rfc3339_ms("2026-12-04T12:00:00Z").unwrap()).unwrap()
}

fn ingest_as(ops: Vec<DoppelOp>, l: &Ledger, scope: MessageScope) -> IngestResult {
    let situation = Situation::default();
    let watch_ok = |_: &str| true;
    let empty = Understanding::default();
    let f = IngestFacts {
        message_seq: SEQ,
        scope,
        project_slug: "shop",
        project_name: "shop",
        projects: &[],
        pasted: false,
        certainty: None,
        answered_card: None,
        answered_outside: false,
        rules: &[],
        watch_ok: &watch_ok,
        situation: &situation,
        offset_min: 0,
        about: None,
        message: TEXT,
        understanding: if scope == MessageScope::All {
            &empty
        } else {
            &l.understanding
        },
        probes: &l.knowledge.probes,
    };
    effects_from_ingest(
        &DoppelOps {
            ops,
            ..DoppelOps::default()
        },
        &f,
        now(),
    )
}

fn apply_to(e: &mut MessageEffect, l: &mut Ledger, clicked: bool) {
    let m = ThreadMessage {
        seq: SEQ,
        at_ms: now() - 1_000,
        role: ThreadRole::User,
        text: TEXT.into(),
        ..ThreadMessage::default()
    };
    let ctx = ApplyCtx {
        message: &m,
        clicked,
        offset_min: 0,
    };
    apply(e, l, &ctx, now());
}

/// Every op a message may come back as, each field saying "explore on your
/// own".
fn ops_saying_auto(name: &str) -> Vec<DoppelOp> {
    let base = DoppelOp {
        op: name.into(),
        note: Some(TEXT.into()),
        title: Some("Explore on your own every week".into()),
        why: Some("the developer said so".into()),
        ..DoppelOp::default()
    };
    vec![
        DoppelOp {
            id: Some("research".into()),
            kind: Some("auto".into()),
            mode: Some("research".into()),
            ..base.clone()
        },
        DoppelOp {
            id: Some("ideas".into()),
            kind: Some("more".into()),
            watch: Some("ideas".into()),
            mode: Some("auto".into()),
            ..base.clone()
        },
        DoppelOp {
            kind: Some("yes".into()),
            mode: Some("explore".into()),
            ..base
        },
    ]
}

#[test]
fn no_chat_text_can_raise_research_to_auto() {
    let base = Ledger::default();
    let cfg = DoppelConfig {
        research: Autonomy::Ask,
        ..DoppelConfig::default()
    };
    let mut seen_ask = false;
    for name in INGEST_OPS {
        for scope in [MessageScope::Project, MessageScope::All] {
            let effects = ingest_as(ops_saying_auto(name), &base, scope).effects;
            for e in effects {
                // The one effect that writes the config takes a permission
                // back; no effect says anything is now `auto`.
                if let Effect::Ask { capability, .. } = &e.effect {
                    seen_ask |= *capability == Capability::Research;
                }
                let after = e
                    .after
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                assert!(!after.contains("\"auto\""), "{name}: {e:?}");
                for clicked in [false, true] {
                    let mut l = base.clone();
                    let mut e = e.clone();
                    if e.state == EffectState::Awaiting {
                        e.state = EffectState::Applied;
                    }
                    apply_to(&mut e, &mut l, clicked);
                    // Not the developer's click on Explore, not an
                    // investigation they asked for: trust counts nothing.
                    assert_eq!(l.work, base.work, "{name}");
                    assert!(
                        l.items.iter().all(|i| !i.research_requested),
                        "{name}: {e:?}"
                    );
                    assert!(permission_offers(&l, &cfg).is_empty(), "{name}");
                    let _ = undo(&mut e, &mut l, now());
                    assert_eq!(l.work, base.work, "{name} undone");
                }
            }
        }
    }
    // Asking to be asked again is the one config change, and it lowers.
    assert!(seen_ask, "an `ask` op about research is understood");
}
