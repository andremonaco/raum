//! Who stands behind what doppel stores, and who wrote a prompt.
//!
//! Anything doppel keeps that can later steer it (a fact, a rule, a lesson)
//! carries an [`Origin`], so text anyone can write (an issue, a pull request,
//! a web page) never weighs as much as what the developer said or what raum
//! observed itself. A journalled prompt carries its [`PromptAuthor`], so
//! messages between agents and doppel's own launch prompts are not read as
//! the developer's words.

use serde::{Deserialize, Serialize};

use super::ledger::marker_ids;
use crate::session_ref::DELIVERY_TAG_PREFIX;

/// Who stands behind something stored that can steer doppel. Declared from
/// least to most trusted; `Ord` is the trust order.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// A model run that had read text from outside the project (an issue,
    /// someone's pull request, a web page) wrote it.
    ModelFromOutsideText,
    /// Written before origins were recorded.
    #[default]
    Unknown,
    /// A model run that read only the project and its sessions wrote it.
    ModelFromProject,
    /// raum's own code saw it (a learned mute, a watch report).
    ObservedByCode,
    /// The developer clicked something that says it.
    DeveloperClick,
    /// The developer typed it.
    DeveloperTyped,
}

impl Origin {
    /// What a model run writes: outside text taints the whole run.
    #[must_use]
    pub fn of_run(outside_input: bool) -> Self {
        if outside_input {
            Self::ModelFromOutsideText
        } else {
            Self::ModelFromProject
        }
    }

    /// May change the project's situation (its tempo today). Text read
    /// outside the project never may.
    #[must_use]
    pub fn may_set_situation(self) -> bool {
        self != Self::ModelFromOutsideText
    }

    /// The developer's own: only the developer may take it back.
    #[must_use]
    pub fn is_developers(self) -> bool {
        matches!(self, Self::DeveloperTyped | Self::DeveloperClick)
    }
}

/// Who wrote a journalled prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptAuthor {
    /// The developer typed it.
    Typed,
    /// raum delivered it: another session's message, or the output of a
    /// command the developer ran for the agent.
    Agent,
    /// doppel's own launch prompt (a fix or an item started from a card).
    Doppel,
}

/// Who wrote `text`, read from the markers raum puts into what it sends.
///
/// `Doppel` when the text carries a `doppel:<id>` claim marker; `Agent` when
/// it starts with raum's delivery wrapper (`[raum-msg-…` and a closing
/// `[/raum-msg-…]`); otherwise `Typed`.
#[must_use]
pub fn prompt_author(text: &str) -> PromptAuthor {
    if !marker_ids(text).is_empty() {
        return PromptAuthor::Doppel;
    }
    let opens = text
        .trim_start()
        .starts_with(&format!("[{DELIVERY_TAG_PREFIX}"));
    if opens && text.contains(&format!("[/{DELIVERY_TAG_PREFIX}")) {
        PromptAuthor::Agent
    } else {
        PromptAuthor::Typed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::model::DoppelItem;
    use crate::doppel::prompt::build_fix_prompt;
    use crate::session_ref::compose_message;

    #[test]
    fn origins_rank_from_outside_text_to_the_developer() {
        let order = [
            Origin::ModelFromOutsideText,
            Origin::Unknown,
            Origin::ModelFromProject,
            Origin::ObservedByCode,
            Origin::DeveloperClick,
            Origin::DeveloperTyped,
        ];
        assert!(order.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(Origin::default(), Origin::Unknown);

        assert_eq!(Origin::of_run(true), Origin::ModelFromOutsideText);
        assert_eq!(Origin::of_run(false), Origin::ModelFromProject);

        assert!(!Origin::ModelFromOutsideText.may_set_situation());
        for o in &order[1..] {
            assert!(o.may_set_situation(), "{o:?}");
        }

        let developers: Vec<Origin> = order.into_iter().filter(|o| o.is_developers()).collect();
        assert_eq!(developers, [Origin::DeveloperClick, Origin::DeveloperTyped]);

        assert_eq!(
            serde_json::to_value(Origin::ModelFromOutsideText).unwrap(),
            "model_from_outside_text"
        );
        assert_eq!(
            serde_json::from_str::<Origin>("\"developer_typed\"").unwrap(),
            Origin::DeveloperTyped
        );
    }

    #[test]
    fn prompt_author_tells_typed_from_delivered_and_launched() {
        let delivered = compose_message(None, &format!("{DELIVERY_TAG_PREFIX}3fa91c"), "hi there");
        assert_eq!(prompt_author(&delivered), PromptAuthor::Agent);

        let item = DoppelItem {
            id: "ab12cd".into(),
            title: "Add a test for the parser".into(),
            ..DoppelItem::default()
        };
        assert_eq!(
            prompt_author(&build_fix_prompt(&item)),
            PromptAuthor::Doppel
        );

        assert_eq!(prompt_author("fix the flaky test"), PromptAuthor::Typed);
        assert_eq!(
            prompt_author("why does [raum-msg-3fa91c show up in the log?"),
            PromptAuthor::Typed
        );
        assert_eq!(
            prompt_author("the raum-msg- tag and [/raum-msg-1] are odd"),
            PromptAuthor::Typed
        );
        // Opened but never closed: not a delivery raum made.
        assert_eq!(
            prompt_author("[raum-msg-3fa91c something I typed"),
            PromptAuthor::Typed
        );
        assert_eq!(
            serde_json::to_value(PromptAuthor::Doppel).unwrap(),
            "doppel"
        );
    }
}
