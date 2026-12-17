//! The Dependabot updates doppel merges where maintenance is set to Merge
//! it. Two or more at once go into one pull request: doppel makes a
//! `doppel/dependency-updates-…` branch on GitHub from the default branch,
//! merges each update's own head into it there (one that conflicts with the
//! others is left for the next group), opens the pull request and merges it
//! once its checks pass on the commit GitHub made, with a merge commit
//! where the repository allows one, so each update's own pull request shows
//! merged too. CI runs once for all of them, and nothing lands that was
//! not checked together. A group that fails its checks is closed and the
//! next one takes half as many, down to one update merged alone, so the
//! update that breaks the others is found in a few rounds. One update on
//! its own is merged as it is.

use std::path::Path;

use raum_core::config::{DependabotMerge, Level, WorkStage};
use raum_core::doppel::{
    ActivityKind, GroupMember, Ledger, ThreadMessage, ThreadRole, UpdateGroup, redact_text,
};
use raum_core::store::ConfigStore;
use tauri::{AppHandle, Manager, Runtime};
use tracing::{info, warn};

use super::revert::{RevertStep, own_pr_step};
use super::{DoppelService, MAX_MERGES_PER_BEAT, dependabot_policy, now_ms, watch};
use crate::commands::doppel::learning;
use crate::commands::doppel::publish::update_merge_refusal;
use crate::commands::github::{DependabotMergeOutcome, Folded, GROUP_BRANCH_PREFIX};
use crate::state::AppHandleState;

/// A group's title names at most this many pull requests.
const TITLE_NUMBERS: usize = 8;

/// What doppel does with the Dependabot updates it may merge this beat.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Plan<'a> {
    Nothing,
    /// Into one pull request, in this order.
    Group(Vec<&'a watch::DependabotPr>),
    /// Each merged as it is.
    Alone(Vec<&'a watch::DependabotPr>),
}

/// The updates doppel may merge now under `policy`, by number: green, in
/// the merge range, and not left alone at their head (`Ledger::ungrouped`).
pub(super) fn candidates<'a>(
    prs: &'a [watch::DependabotPr],
    policy: DependabotMerge,
    ledger: &Ledger,
) -> Vec<&'a watch::DependabotPr> {
    let mut found: Vec<_> = prs
        .iter()
        .filter(|pr| watch::can_auto_merge(pr, policy))
        .filter(|pr| ledger.ungrouped.get(&pr.number) != Some(&pr.head_sha))
        .collect();
    found.sort_by_key(|pr| pr.number);
    found
}

/// Two or more go into one group, at most `limit` (`Ledger::group_limit`,
/// after a group failed); one is merged alone, and so is each while the
/// limit is down to one, one a beat.
pub(super) fn plan(found: Vec<&watch::DependabotPr>, limit: Option<usize>) -> Plan<'_> {
    let limit = limit.unwrap_or(usize::MAX).max(1);
    match found.len() {
        0 => Plan::Nothing,
        1 => Plan::Alone(found),
        _ if limit == 1 => Plan::Alone(found.into_iter().take(1).collect()),
        _ => Plan::Group(found.into_iter().take(limit).collect()),
    }
}

/// How many go into the next group after one of `n` failed its checks.
pub(super) fn halved(n: usize) -> usize {
    (n / 2).max(1)
}

/// The group's title: what it does and which pull requests it takes.
pub(super) fn group_title(members: &[GroupMember]) -> String {
    let mut numbers: Vec<String> = members
        .iter()
        .take(TITLE_NUMBERS)
        .map(|m| format!("#{}", m.number))
        .collect();
    if members.len() > TITLE_NUMBERS {
        numbers.push("…".to_string());
    }
    format!(
        "Update {} dependencies ({})",
        members.len(),
        numbers.join(", ")
    )
}

/// The group's body: the updates in it, the ones left out, and what doppel
/// does with it.
pub(super) fn group_body(members: &[GroupMember], left_out: &[GroupMember]) -> String {
    let line = |m: &GroupMember| format!("- #{} {}", m.number, m.title);
    let mut body = String::from(
        "These Dependabot updates are merged here as Dependabot made them, so they are \
         checked together; nothing else is changed.\n\n",
    );
    body.push_str(&members.iter().map(line).collect::<Vec<_>>().join("\n"));
    if !left_out.is_empty() {
        body.push_str("\n\nLeft out, they conflict with the ones above:\n\n");
        body.push_str(&left_out.iter().map(line).collect::<Vec<_>>().join("\n"));
    }
    body.push_str("\n\ndoppel merges this pull request once its checks pass.");
    redact_text(&body)
}

/// What one beat merged as a group, said once.
pub(super) fn group_merged_line(group: &UpdateGroup) -> String {
    let names: Vec<String> = group
        .members
        .iter()
        .map(|m| format!("#{} {}", m.number, m.title))
        .collect();
    format!(
        "Merged #{} with {} Dependabot updates once its checks passed: {}.",
        group.number,
        group.members.len(),
        names.join(", ")
    )
}

/// Forget the heads of updates that are no longer open.
pub(super) fn prune_ungrouped(ledger: &mut Ledger, prs: &[watch::DependabotPr]) -> bool {
    let before = ledger.ungrouped.len();
    ledger
        .ungrouped
        .retain(|number, _| prs.iter().any(|pr| pr.number == *number));
    ledger.ungrouped.len() != before
}

/// Leave `members` alone at the heads they are at.
fn leave_alone(ledger: &mut Ledger, members: &[GroupMember]) {
    for m in members {
        ledger.ungrouped.insert(m.number, m.head_sha.clone());
    }
}

fn member(pr: &watch::DependabotPr) -> GroupMember {
    GroupMember {
        number: pr.number,
        title: redact_text(&pr.title),
        head_sha: pr.head_sha.clone(),
    }
}

/// Where opening a group got.
enum Opened {
    Group(Vec<u64>),
    /// Only this one went in cleanly: it is merged alone.
    One(u64),
    Nothing,
}

impl DoppelService {
    /// Whether doppel merges Dependabot updates in `slug` now, read fresh:
    /// maintenance at Merge it, a merge policy in force, nothing that holds
    /// a merge (`publish::update_merge_refusal`), and the shared decision
    /// on it (`DoppelService::maintains_now`). Checked again right before
    /// each write of a group.
    fn groups_updates(&self, store: &ConfigStore, slug: &str, root: &Path) -> bool {
        self.fresh(store, slug, root).is_some_and(|(cfg, ledger)| {
            cfg.level(WorkStage::Maintain) == Some(Level::Merge)
                && dependabot_policy(&cfg, &ledger) != DependabotMerge::Off
                && update_merge_refusal(&ledger, now_ms()).is_none()
        }) && self.maintains_now(store, slug)
    }

    /// Whether doppel may merge update `pr` alone in `slug` now, read
    /// fresh: in the merge range in force (`watch::can_auto_merge`) and by
    /// the shared decision on it (`DoppelService::maintains_now`). What
    /// holds every merge (`publish::update_merge_refusal`) is read beside.
    fn merges_alone(
        &self,
        store: &ConfigStore,
        slug: &str,
        root: &Path,
        pr: &watch::DependabotPr,
    ) -> bool {
        self.current_merge_policy(store, slug, root)
            .is_some_and(|policy| watch::can_auto_merge(pr, policy))
            && self.maintains_now(store, slug)
    }

    /// Merge the Dependabot updates doppel may this beat: follow the group
    /// that is open, or open one, or merge one alone. Returns the numbers
    /// of the updates in the open group, which no duty speaks about.
    pub(super) async fn merge_updates<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        prs: &[watch::DependabotPr],
        policy: DependabotMerge,
        manual: bool,
    ) -> Vec<u64> {
        self.mutate(slug, |ledger, _| prune_ungrouped(ledger, prs));
        let ledger = self.ledger(slug);
        if let Some(group) = ledger.update_group {
            self.follow_group(app, slug, root, &group).await;
            return self
                .ledger(slug)
                .update_group
                .map(|g| g.members.iter().map(|m| m.number).collect())
                .unwrap_or_default();
        }
        if update_merge_refusal(&ledger, now_ms()).is_some() {
            return Vec::new();
        }
        let found = candidates(prs, policy, &ledger);
        let alone = match plan(found, ledger.group_limit) {
            Plan::Nothing => return Vec::new(),
            Plan::Alone(alone) => alone,
            Plan::Group(members) => {
                match self.open_group(app, slug, root, &members, manual).await {
                    Opened::Group(numbers) => return numbers,
                    Opened::One(number) => members
                        .into_iter()
                        .filter(|pr| pr.number == number)
                        .collect(),
                    Opened::Nothing => return Vec::new(),
                }
            }
        };
        self.merge_alone(app, slug, root, &alone, manual).await;
        Vec::new()
    }

    /// Make the group's branch on GitHub, merge each update into it, and
    /// open its pull request when two or more went in.
    async fn open_group<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        prs: &[&watch::DependabotPr],
        manual: bool,
    ) -> Opened {
        let Some(first) = prs.first() else {
            return Opened::Nothing;
        };
        let url = first.url.clone();
        let repo = match crate::commands::github::group_repo(root, &url).await {
            Ok(repo) => repo,
            Err(e) => {
                warn!(project = slug, error = %e, "doppel: reading the repository for a group failed");
                return Opened::Nothing;
            }
        };
        let state = app.state::<AppHandleState>();
        let allowed = || {
            state
                .config_store
                .lock()
                .is_ok_and(|store| self.groups_updates(&store, slug, root))
        };
        let branch = format!("{GROUP_BRANCH_PREFIX}{}", now_ms() / 1000);
        let activity = self.begin_activity(app, slug, ActivityKind::Merging, None, None, !manual);
        activity.set_detail(Some(format!("{} updates together", prs.len())));
        match crate::commands::github::create_group_branch(
            root,
            &url,
            &branch,
            &repo.base_sha,
            allowed,
        )
        .await
        {
            Ok(true) => {}
            Ok(false) => return Opened::Nothing,
            Err(e) => {
                warn!(project = slug, error = %e, "doppel: making a group branch failed");
                return Opened::Nothing;
            }
        }
        let mut members = Vec::new();
        let mut left_out = Vec::new();
        let mut head = repo.base_sha.clone();
        for pr in prs {
            let message = format!("Merge #{} {}", pr.number, redact_text(&pr.title));
            match crate::commands::github::fold_into_group(
                root,
                &url,
                &branch,
                &pr.head_sha,
                &message,
                allowed,
            )
            .await
            {
                Ok(Some(Folded::Merged(sha))) => {
                    head = sha;
                    members.push(member(pr));
                }
                Ok(Some(Folded::Conflict)) => left_out.push(member(pr)),
                // Already in the default branch: nothing of it to merge.
                Ok(Some(Folded::Nothing)) => {
                    self.mutate(slug, |ledger, _| {
                        leave_alone(ledger, &[member(pr)]);
                        true
                    });
                }
                Ok(None) => break,
                Err(e) => {
                    warn!(project = slug, pr = pr.number, error = %e, "doppel: merging into a group failed");
                    break;
                }
            }
        }
        if members.len() < 2 {
            crate::commands::github::delete_group_branch(root, &url, &branch).await;
            return match members.as_slice() {
                [one] => Opened::One(one.number),
                _ => Opened::Nothing,
            };
        }
        let title = group_title(&members);
        let body = group_body(&members, &left_out);
        let opened = match crate::commands::github::open_group_pr(
            root,
            &url,
            &branch,
            &repo.default_branch,
            &title,
            &body,
            allowed,
        )
        .await
        {
            Ok(Some(opened)) => opened,
            Ok(None) => {
                crate::commands::github::delete_group_branch(root, &url, &branch).await;
                return Opened::Nothing;
            }
            Err(e) => {
                warn!(project = slug, error = %e, "doppel: opening a group failed");
                crate::commands::github::delete_group_branch(root, &url, &branch).await;
                return Opened::Nothing;
            }
        };
        if opened.head_sha != head {
            warn!(
                project = slug,
                pr = opened.number,
                "doppel: a group opened at another commit than made"
            );
        }
        info!(
            project = slug,
            pr = opened.number,
            updates = members.len(),
            "doppel: opened a group of updates"
        );
        let numbers: Vec<u64> = members.iter().map(|m| m.number).collect();
        let group = UpdateGroup {
            number: opened.number,
            url: redact_text(&opened.url),
            title,
            branch,
            head_sha: opened.head_sha,
            opened_ms: now_ms(),
            members,
            merge_commit: repo.merge_commits,
        };
        let waiting = if left_out.is_empty() {
            String::new()
        } else {
            format!(
                " {} conflict with them and wait for the next group.",
                left_out.len()
            )
        };
        let text = format!(
            "Grouped {} updates in #{}. I merge them together once its checks pass.{waiting}",
            numbers.len(),
            group.number
        );
        self.mutate(slug, |ledger, _| {
            ledger.update_group = Some(group);
            true
        });
        self.post_on_updates(slug, text);
        Opened::Group(numbers)
    }

    /// Follow the open group: merge it once green at the commit GitHub
    /// made; one that fails is closed and the next takes half; one someone
    /// else closed, changed or merged is theirs.
    async fn follow_group<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        group: &UpdateGroup,
    ) {
        let (state, head, rollup) = match crate::commands::github::pr_state(
            root,
            group.number,
            &group.url,
        )
        .await
        {
            Ok(read) => read,
            Err(e) => {
                warn!(project = slug, pr = group.number, error = %e, "doppel: reading a group failed");
                return;
            }
        };
        let checks = watch::rollup(Some(&rollup));
        let step = own_pr_step(
            &group.head_sha,
            group.opened_ms,
            &state,
            &head,
            checks,
            now_ms(),
        );
        match step {
            RevertStep::Wait => {}
            RevertStep::Merge => self.merge_group(app, slug, root, group, &head).await,
            // Merged by someone: what is in it is in the default branch.
            RevertStep::Done => {
                self.mutate(slug, |ledger, _| {
                    leave_alone(ledger, &group.members);
                    ledger.update_group = None;
                    ledger.group_limit = None;
                    true
                });
            }
            RevertStep::Yours("fails its checks") => {
                let s = app.state::<AppHandleState>();
                let allowed = || {
                    s.config_store
                        .lock()
                        .is_ok_and(|store| self.handles_maintenance(&store, slug, root))
                };
                if let Err(e) = crate::commands::github::close_group(
                    root,
                    group.number,
                    &group.url,
                    &group.branch,
                    allowed,
                )
                .await
                {
                    warn!(project = slug, pr = group.number, error = %e, "doppel: closing a group failed");
                }
                let next = halved(group.members.len());
                self.mutate(slug, |ledger, _| {
                    ledger.update_group = None;
                    ledger.group_limit = Some(next);
                    true
                });
                self.post_on_updates(
                    slug,
                    format!(
                        "#{} fails its checks with these {} updates together, so I closed it and \
                         try fewer at a time.",
                        group.number,
                        group.members.len()
                    ),
                );
            }
            RevertStep::Yours(why) => {
                self.mutate(slug, |ledger, _| {
                    leave_alone(ledger, &group.members);
                    ledger.update_group = None;
                    true
                });
                self.post_on_updates(
                    slug,
                    format!(
                        "#{} {why}, so its {} updates are yours now.",
                        group.number,
                        group.members.len()
                    ),
                );
            }
        }
    }

    /// Merge the group at `head`, where nothing holds it.
    async fn merge_group<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        group: &UpdateGroup,
        head: &str,
    ) {
        let state = app.state::<AppHandleState>();
        let allowed = || {
            state
                .config_store
                .lock()
                .is_ok_and(|store| self.groups_updates(&store, slug, root))
                && self
                    .ledger(slug)
                    .update_group
                    .is_some_and(|g| g.number == group.number && g.head_sha == head)
        };
        let result = crate::commands::github::merge_group(
            root,
            group.number,
            &group.url,
            head,
            group.merge_commit,
            allowed,
        )
        .await;
        match result {
            Ok(DependabotMergeOutcome::Waiting) => {}
            Ok(DependabotMergeOutcome::Merged) => {
                info!(
                    project = slug,
                    pr = group.number,
                    updates = group.members.len(),
                    "doppel: merged a group of updates"
                );
                self.mutate(slug, |ledger, now| {
                    leave_alone(ledger, &group.members);
                    ledger.update_group = None;
                    ledger.group_limit = None;
                    ledger.note_merged(group.number, &group.url, &group.title, now);
                    true
                });
                learning::acted(
                    self,
                    slug,
                    &format!("pr:{}", group.number),
                    &group.title,
                    "merge",
                );
                let line = ThreadMessage {
                    at_ms: now_ms(),
                    role: ThreadRole::Event,
                    text: group_merged_line(group),
                    duty_id: self.updates_duty(slug),
                    ..ThreadMessage::default()
                };
                self.tell_merge(slug, line, vec![group.number]);
            }
            Err(e) => {
                warn!(project = slug, pr = group.number, error = %e, "doppel: merging a group failed");
                self.mutate(slug, |ledger, _| {
                    leave_alone(ledger, &group.members);
                    ledger.update_group = None;
                    true
                });
                self.post_on_updates(
                    slug,
                    format!(
                        "GitHub did not merge #{}, so its {} updates are yours now.",
                        group.number,
                        group.members.len()
                    ),
                );
            }
        }
    }

    /// Merge each of `prs` as it is (squash, at the head polled), at most
    /// [`MAX_MERGES_PER_BEAT`]; what merged is one line.
    async fn merge_alone<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        prs: &[&watch::DependabotPr],
        manual: bool,
    ) {
        let held = || update_merge_refusal(&self.ledger(slug), now_ms());
        let activity = self.begin_activity(app, slug, ActivityKind::Merging, None, None, !manual);
        let mut attempts = 0;
        let mut merged: Vec<(u64, String)> = Vec::new();
        for pr in prs {
            if held().is_some() {
                break;
            }
            activity.set_detail(Some(format!("#{}", pr.number)));
            let state = app.state::<AppHandleState>();
            let result = crate::commands::github::merge_dependabot_pr(
                root,
                pr.number,
                &pr.url,
                &pr.head_sha,
                || {
                    state
                        .config_store
                        .lock()
                        .is_ok_and(|store| self.merges_alone(&store, slug, root, pr))
                        && held().is_none()
                },
            )
            .await;
            match result {
                Ok(DependabotMergeOutcome::Waiting) => continue,
                Ok(DependabotMergeOutcome::Merged) => {
                    let title = redact_text(&pr.title);
                    let url = redact_text(&pr.url);
                    info!(
                        project = slug,
                        pr = pr.number,
                        "doppel: merged Dependabot PR"
                    );
                    merged.push((pr.number, format!("#{} {title}", pr.number)));
                    self.mutate(slug, |ledger, now| {
                        // One merged alone settles a group that failed.
                        ledger.group_limit = None;
                        ledger.note_merged(pr.number, &url, &title, now)
                    });
                    learning::acted(self, slug, &format!("pr:{}", pr.number), &title, "merge");
                }
                Err(e) => {
                    warn!(project = slug, pr = pr.number, error = %e, "doppel: merge failed");
                }
            }
            attempts += 1;
            if attempts == MAX_MERGES_PER_BEAT {
                break;
            }
        }
        drop(activity);
        self.tell_merged(slug, &merged);
    }

    /// Post `text` on the project's dependency updates job, when it has one.
    fn post_on_updates(&self, slug: &str, text: String) {
        self.post_message(
            slug,
            ThreadMessage {
                at_ms: now_ms(),
                role: ThreadRole::Event,
                text,
                duty_id: self.updates_duty(slug),
                ..ThreadMessage::default()
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::doppel::watch::{Checks, DependabotPr};

    fn pr(number: u64, title: &str, checks: Checks) -> DependabotPr {
        DependabotPr {
            number,
            title: title.into(),
            url: format!("https://github.com/o/r/pull/{number}"),
            head_sha: format!("{number:040}"),
            mergeable: true,
            draft: false,
            checks,
            head_ref: format!("dependabot/cargo/p{number}"),
            created_ms: 0,
            conflicting: false,
            failing: Vec::new(),
            bot_only: true,
        }
    }

    fn numbers(prs: &[&DependabotPr]) -> Vec<u64> {
        prs.iter().map(|pr| pr.number).collect()
    }

    #[test]
    fn green_updates_in_range_go_together_and_one_goes_alone() {
        let prs = vec![
            pr(9, "Bump b from 1.0.0 to 1.0.1", Checks::Green),
            pr(4, "Bump a from 1.0.0 to 1.0.1", Checks::Green),
            pr(5, "Bump c from 1.0.0 to 1.0.1", Checks::Pending),
            pr(6, "Bump d from 1.0.0 to 2.0.0", Checks::Green),
            pr(7, "Bump e from 1.0.0 to 1.0.1", Checks::Green),
        ];
        let mut ledger = Ledger::default();
        // #7 is left alone at its head: in a group someone closed.
        ledger.ungrouped.insert(7, format!("{:040}", 7));
        let found = candidates(&prs, DependabotMerge::Patch, &ledger);
        assert_eq!(numbers(&found), vec![4, 9], "by number, green, patch");
        match plan(found, None) {
            Plan::Group(members) => assert_eq!(numbers(&members), vec![4, 9]),
            other => panic!("{other:?}"),
        }
        // A new head of #7 is a new update.
        ledger.ungrouped.insert(7, "another".into());
        assert_eq!(
            numbers(&candidates(&prs, DependabotMerge::Patch, &ledger)),
            vec![4, 7, 9]
        );
        let one = [pr(4, "Bump a from 1.0.0 to 1.0.1", Checks::Green)];
        assert!(matches!(
            plan(
                candidates(&one, DependabotMerge::Patch, &Ledger::default()),
                None
            ),
            Plan::Alone(_)
        ));
        assert_eq!(plan(Vec::new(), None), Plan::Nothing);
    }

    #[test]
    fn after_a_red_group_the_next_takes_half_down_to_one_alone() {
        let prs: Vec<_> = (1..=8)
            .map(|n| pr(n, &format!("Bump p{n} from 1.0.0 to 1.0.1"), Checks::Green))
            .collect();
        let found = || candidates(&prs, DependabotMerge::Patch, &Ledger::default());
        assert_eq!(halved(8), 4);
        assert_eq!(halved(3), 1);
        assert_eq!(halved(1), 1);
        match plan(found(), Some(halved(8))) {
            Plan::Group(members) => assert_eq!(numbers(&members), vec![1, 2, 3, 4]),
            other => panic!("{other:?}"),
        }
        match plan(found(), Some(1)) {
            Plan::Alone(alone) => assert_eq!(numbers(&alone), vec![1], "one a beat"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_group_says_what_it_takes_and_leaves_out() {
        let m = |n: u64| GroupMember {
            number: n,
            title: format!("Bump p{n} from 1.0.0 to 1.0.1"),
            head_sha: String::new(),
        };
        assert_eq!(group_title(&[m(4), m(9)]), "Update 2 dependencies (#4, #9)");
        let many: Vec<_> = (1..=10).map(m).collect();
        assert_eq!(
            group_title(&many),
            "Update 10 dependencies (#1, #2, #3, #4, #5, #6, #7, #8, …)"
        );
        let body = group_body(&[m(4), m(9)], &[m(5)]);
        assert!(body.contains("- #4 Bump p4 from 1.0.0 to 1.0.1\n- #9 Bump p9"));
        assert!(body.contains("Left out, they conflict with the ones above:\n\n- #5 Bump p5"));
        assert!(!group_body(&[m(4), m(9)], &[]).contains("Left out"));
        let group = UpdateGroup {
            number: 70,
            members: vec![m(4), m(9)],
            ..UpdateGroup::default()
        };
        assert_eq!(
            group_merged_line(&group),
            "Merged #70 with 2 Dependabot updates once its checks passed: \
             #4 Bump p4 from 1.0.0 to 1.0.1, #9 Bump p9 from 1.0.0 to 1.0.1."
        );
    }

    #[test]
    fn heads_of_updates_no_longer_open_are_forgotten() {
        let mut ledger = Ledger::default();
        ledger.ungrouped.insert(4, "a".into());
        ledger.ungrouped.insert(5, "b".into());
        let open = [pr(5, "Bump b from 1.0.0 to 1.0.1", Checks::Green)];
        assert!(prune_ungrouped(&mut ledger, &open));
        assert_eq!(
            ledger.ungrouped.keys().copied().collect::<Vec<_>>(),
            vec![5]
        );
        assert!(!prune_ungrouped(&mut ledger, &open));
    }
}
