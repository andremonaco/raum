//! Tempo is cadence only: a quiet project is polled less often, never on
//! fewer watches (plan 30, P3.3).

use super::*;
use raum_core::doppel::{Tempo, WATCH_CI, WATCHES};

#[test]
fn quiet_project_polls_every_watch() {
    let quiet = Ledger::default();
    assert_eq!(quiet.tempo(now_ms()), Tempo::Quiet);
    let cfg = DoppelConfig::default();
    for watch in WATCHES {
        assert!(
            !watch_skipped(&quiet, &cfg, false, watch),
            "{watch} runs on a quiet project"
        );
    }
    // Only a mute skips one, in the settings or by an instruction.
    let muted = DoppelConfig {
        muted: vec![WATCH_ISSUES.to_string()],
        ..DoppelConfig::default()
    };
    assert!(watch_skipped(&quiet, &muted, false, WATCH_ISSUES));
    assert!(!watch_skipped(&quiet, &muted, false, WATCH_CI));
    // Dependabot pull requests are polled for merging even when muted.
    let dependabot = DoppelConfig {
        muted: vec![WATCH_DEPENDABOT_PRS.to_string()],
        ..DoppelConfig::default()
    };
    assert!(watch_skipped(
        &quiet,
        &dependabot,
        false,
        WATCH_DEPENDABOT_PRS
    ));
    assert!(!watch_skipped(
        &quiet,
        &dependabot,
        true,
        WATCH_DEPENDABOT_PRS
    ));
}
