//! Who stands behind what doppel stores, and who wrote a prompt.
//!
//! What doppel keeps that can later steer it (a fact, a rule) carries an
//! [`Origin`], so text anyone can write (an issue, a pull request,
//! a web page) never weighs as much as what the developer said or what raum
//! observed itself. Who wrote a journalled prompt is a [`PromptAuthor`],
//! decided where raum delivers it (`crate::provenance`).

use serde::{Deserialize, Serialize};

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
    /// Nothing recorded (serde: left out of what is written).
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        *self == Self::Unknown
    }

    /// What a model run writes: outside text taints the whole run.
    #[must_use]
    pub fn of_run(outside_input: bool) -> Self {
        if outside_input {
            Self::ModelFromOutsideText
        } else {
            Self::ModelFromProject
        }
    }

    /// Someone raum trusts stands behind it: the developer, raum's own code,
    /// or a model run that read only the project. Not vouched for: what a
    /// run wrote after reading text from outside the project, and what was
    /// stored before origins were recorded (`Unknown`: nobody can say it
    /// was not outside text). The one test for "outside" on an origin.
    #[must_use]
    pub fn vouched(self) -> bool {
        self > Self::Unknown
    }

    /// The developer's own: only the developer may take it back.
    #[must_use]
    pub fn is_developers(self) -> bool {
        matches!(self, Self::DeveloperTyped | Self::DeveloperClick)
    }
}

pub use crate::provenance::PromptAuthor;

#[cfg(test)]
mod tests {
    use super::*;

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

        let vouched: Vec<Origin> = order.into_iter().filter(|o| o.vouched()).collect();
        assert_eq!(
            vouched,
            [
                Origin::ModelFromProject,
                Origin::ObservedByCode,
                Origin::DeveloperClick,
                Origin::DeveloperTyped
            ]
        );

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
}
