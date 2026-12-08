//! Reaching the user while they are not looking.
//!
//! * **Banners.** When something worth interrupting for (a risk, or a card
//!   in review, ship or operate — [`DoppelItem::toastworthy`]) arrives while
//!   the raum window is not focused, one OS banner goes out through raum's
//!   notification path. Never while the window is focused (the in-app toast
//!   covers that), at most once per item, and arrivals close together —
//!   one heartbeat's, or several projects' — share one banner. It reads
//!   ledgers after every `doppel-changed`, so every way an item can arrive
//!   (a look, a scout, a reflection) is covered without hooks in each. A
//!   duty about to miss its date (its urgent tell set `notified_at_ms`)
//!   arrives the same way, and leads the banner.
//! * **Presence.** When the user left (the window lost focus, or raum quit
//!   while they were in it), kept across restarts, so the frontend can ask
//!   for a briefing of what happened since.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use raum_core::doppel::{DoppelItem, Duty, DutyFilter, ItemKind, ItemStatus, Ledger, Stage};
use raum_core::paths;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Listener, Manager, Runtime, WindowEvent};
use tracing::{debug, info, warn};

use super::service::{DOPPEL_CHANGED_EVENT, DoppelService, now_ms};
use crate::state::AppHandleState;

/// Arrivals this close together share one banner.
const COALESCE: Duration = Duration::from_secs(3);
/// While the window is focused, "last seen" is refreshed this often, so a
/// quit while focused still leaves a good "left at".
const SEEN_TICK: Duration = Duration::from_secs(60);
const PRESENCE_FILE: &str = "presence.json";

/// Where the user is, as far as raum can tell. Persisted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Presence {
    focused: bool,
    /// Start of the latest absence. 0 = never away.
    left_at_ms: u64,
    /// Last moment the window was known to be focused.
    last_seen_ms: u64,
}

impl Presence {
    /// Read back at launch. raum quit while the user was in it: they left
    /// when they were last seen. Nobody is in a window that is not up yet.
    fn at_launch(self) -> Self {
        Self {
            focused: false,
            left_at_ms: if self.focused {
                self.left_at_ms.max(self.last_seen_ms)
            } else {
                self.left_at_ms
            },
            last_seen_ms: self.last_seen_ms,
        }
    }

    /// The window gained or lost focus. Returns whether anything changed.
    fn set_focused(&mut self, focused: bool, now: u64) -> bool {
        if focused == self.focused {
            return false;
        }
        self.focused = focused;
        self.last_seen_ms = now;
        if !focused {
            self.left_at_ms = now;
        }
        true
    }

    fn since(self) -> Option<u64> {
        (self.left_at_ms > 0).then_some(self.left_at_ms)
    }
}

/// Managed with `app.manage(..)`; cheap to clone.
#[derive(Debug, Clone)]
pub struct Reach {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    presence: Mutex<Presence>,
    path: PathBuf,
    /// Only items created after raum started can be news.
    started_ms: u64,
    /// Projects changed since the last flush (`""` = every project).
    pending: Mutex<HashSet<String>>,
    flush_scheduled: AtomicBool,
    /// `(project, item)` already considered — bannered, or seen arriving
    /// while the user was looking.
    announced: Mutex<HashSet<(String, String)>>,
}

impl Reach {
    fn new(path: PathBuf, started_ms: u64) -> Self {
        let presence = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Presence>(&raw).ok())
            .unwrap_or_default()
            .at_launch();
        Self {
            inner: Arc::new(Inner {
                presence: Mutex::new(presence),
                path,
                started_ms,
                pending: Mutex::default(),
                flush_scheduled: AtomicBool::new(false),
                announced: Mutex::default(),
            }),
        }
    }

    fn presence(&self) -> Presence {
        self.inner.presence.lock().map(|p| *p).unwrap_or_default()
    }

    fn update(&self, f: impl FnOnce(&mut Presence) -> bool) {
        let Ok(mut presence) = self.inner.presence.lock() else {
            return;
        };
        if !f(&mut presence) {
            return;
        }
        let json = serde_json::to_vec(&*presence).unwrap_or_default();
        if let Err(e) = raum_core::store::atomic_write(&self.inner.path, &json) {
            debug!(error = %e, "doppel: presence not saved");
        }
    }

    pub fn set_focused(&self, focused: bool) {
        self.update(|p| p.set_focused(focused, now_ms()));
    }

    /// Start of the user's latest absence.
    pub fn since(&self) -> Option<u64> {
        self.presence().since()
    }

    /// A project's ledger changed: look for arrivals once things settle.
    fn changed<R: Runtime>(&self, app: &AppHandle<R>, slug: String) {
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending.insert(slug);
        }
        if self.inner.flush_scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let (reach, handle) = (self.clone(), app.clone());
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(COALESCE).await;
            reach.inner.flush_scheduled.store(false, Ordering::Release);
            let slugs: Vec<String> = reach
                .inner
                .pending
                .lock()
                .map(|mut p| p.drain().collect())
                .unwrap_or_default();
            let (r, h) = (reach.clone(), handle.clone());
            let banner = tauri::async_runtime::spawn_blocking(move || r.arrivals(&h, &slugs))
                .await
                .ok()
                .flatten();
            if let Some(banner) = banner {
                reach.send(banner).await;
            }
        });
    }

    /// What arrived in `slugs` that deserves a banner now, if anything.
    /// Every new urgent item is marked considered, whether or not a banner
    /// goes out — an item that arrived while the user was looking must not
    /// be bannered once they look away.
    fn arrivals<R: Runtime>(&self, app: &AppHandle<R>, slugs: &[String]) -> Option<Banner> {
        let state = app.state::<AppHandleState>();
        let (config, slugs, names) = {
            let store = state.config_store.lock().ok()?;
            let config = store.read_config().ok()?;
            let slugs: Vec<String> = if slugs.iter().any(String::is_empty) {
                store.list_project_slugs().unwrap_or_default()
            } else {
                slugs.to_vec()
            };
            let names: Vec<String> = slugs
                .iter()
                .map(|slug| {
                    store
                        .read_project(slug)
                        .ok()
                        .flatten()
                        .map_or_else(|| slug.clone(), |p| p.name)
                })
                .collect();
            (config, slugs, names)
        };
        let svc = app.state::<DoppelService>();
        let mut arrived = Vec::new();
        {
            let mut announced = self.inner.announced.lock().ok()?;
            for (slug, name) in slugs.iter().zip(names) {
                let ledger = svc.ledger(slug);
                let duties = svc.store().duties(slug, DutyFilter::Live);
                let started = self.inner.started_ms;
                let items = fresh_arrivals(&ledger, slug, started, &mut announced)
                    .into_iter()
                    .map(|item| Arrived::Item(Box::new(item)));
                let due = fresh_duty_arrivals(&duties, slug, started, &mut announced);
                for what in items.chain(due) {
                    arrived.push(Arrival {
                        slug: slug.clone(),
                        project: name.clone(),
                        what,
                    });
                }
            }
        }
        let allowed = config.doppel.enabled
            && config.doppel.banners
            && config.notifications.notify_banner_enabled;
        if arrived.is_empty() || !allowed || self.presence().focused {
            return None;
        }
        banner_for(arrived)
    }

    async fn send(&self, banner: Banner) {
        // The user may have come back while the ledgers were read.
        if self.presence().focused {
            return;
        }
        // `sessionId` carries `doppel:<slug>` so a click on the banner can
        // open that project's inbox (`notifications:clicked`).
        let args = crate::notifications::send::SendNotificationArgs {
            title: banner.title,
            body: banner.body,
            session_id: Some(format!("doppel:{}", banner.slug)),
            kind: Some("doppel".into()),
            request_id: None,
        };
        match crate::notifications::send::notifications_send(args).await {
            Ok(result) if result.delivered => {
                info!(project = %banner.slug, items = banner.items, "doppel: banner sent");
            }
            Ok(result) => debug!(error = ?result.error, "doppel: banner not delivered"),
            Err(e) => warn!(error = %e, "doppel: banner failed"),
        }
    }
}

/// Wire banners and presence up. Called once from Tauri `setup`, after the
/// [`DoppelService`] is managed.
pub fn install<R: Runtime>(app: &AppHandle<R>) {
    let reach = Reach::new(paths::doppel_dir().join(PRESENCE_FILE), now_ms());
    app.manage(reach.clone());

    if let Some(window) = app.get_webview_window("main") {
        reach.set_focused(window.is_focused().unwrap_or(false));
        let on_focus = reach.clone();
        window.on_window_event(move |event| {
            if let WindowEvent::Focused(focused) = event {
                on_focus.set_focused(*focused);
            }
        });
    }

    let (listener, handle) = (reach.clone(), app.clone());
    app.listen_any(DOPPEL_CHANGED_EVENT, move |event| {
        let slug = serde_json::from_str::<serde_json::Value>(event.payload())
            .ok()
            .and_then(|v| v.get("projectSlug")?.as_str().map(str::to_string))
            .unwrap_or_default();
        listener.changed(&handle, slug);
    });

    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(SEEN_TICK).await;
            reach.update(|p| {
                if !p.focused {
                    return false;
                }
                p.last_seen_ms = now_ms();
                true
            });
        }
    });
}

#[derive(Debug, Clone)]
struct Arrival {
    slug: String,
    project: String,
    what: Arrived,
}

/// What arrived: a card, or a duty about to miss its date (by its title;
/// it was considered under its id).
#[derive(Debug, Clone)]
enum Arrived {
    Item(Box<DoppelItem>),
    Duty { title: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Banner {
    slug: String,
    title: String,
    body: String,
    items: usize,
}

/// Open, urgent items of `ledger` created since `started_ms` and not yet
/// considered; marks them considered.
fn fresh_arrivals(
    ledger: &Ledger,
    slug: &str,
    started_ms: u64,
    announced: &mut HashSet<(String, String)>,
) -> Vec<DoppelItem> {
    ledger
        .items
        .iter()
        .filter(|i| i.status == ItemStatus::Open && i.toastworthy())
        .filter(|i| i.created_at_ms >= started_ms)
        .filter(|i| announced.insert((slug.to_string(), i.id.clone())))
        .cloned()
        .collect()
}

/// Live duties of `slug` whose urgent tell went out since `started_ms` and
/// that were not considered yet; marks them considered.
fn fresh_duty_arrivals(
    duties: &[Duty],
    slug: &str,
    started_ms: u64,
    announced: &mut HashSet<(String, String)>,
) -> Vec<Arrived> {
    duties
        .iter()
        .filter(|d| d.state.is_live())
        .filter(|d| d.notified_at_ms.is_some_and(|at| at >= started_ms))
        .filter(|d| announced.insert((slug.to_string(), format!("duty:{}", d.id))))
        .map(|d| Arrived::Duty {
            title: d.title.clone(),
        })
        .collect()
}

/// Most pressing first: a duty about to miss its date, then risks, then the
/// stage nearest production, newest first — the order the in-app toast
/// picks by.
fn urgency(what: &Arrived) -> (bool, bool, u8, std::cmp::Reverse<u64>) {
    let item = match what {
        Arrived::Duty { .. } => return (false, false, 0, std::cmp::Reverse(u64::MAX)),
        Arrived::Item(item) => item,
    };
    let stage = match item.stage() {
        Stage::Operate => 0,
        Stage::Ship => 1,
        Stage::Review => 2,
        Stage::Build => 3,
        Stage::Plan => 4,
        Stage::Ideate => 5,
    };
    (
        true,
        item.kind != ItemKind::Risk,
        stage,
        std::cmp::Reverse(item.created_at_ms),
    )
}

/// One banner for everything that arrived together.
fn banner_for(mut arrived: Vec<Arrival>) -> Option<Banner> {
    arrived.sort_by_key(|a| urgency(&a.what));
    let top = arrived.first()?;
    let one_project = arrived.iter().all(|a| a.slug == top.slug);
    let more = arrived.len() - 1;
    let title = if one_project {
        format!("doppel · {}", top.project)
    } else {
        "doppel".to_string()
    };
    let lead = match &top.what {
        Arrived::Duty { title, .. } => format!("Due soon: {title}"),
        Arrived::Item(item) if item.kind == ItemKind::Risk => format!("Risk: {}", item.title),
        Arrived::Item(item) => item.title.clone(),
    };
    let body = match (more, one_project) {
        (0, _) => lead,
        (n, true) => format!("{lead} — and {n} more"),
        (n, false) => format!("{lead} ({}) — and {n} more", top.project),
    };
    Some(Banner {
        slug: top.slug.clone(),
        title,
        body,
        items: arrived.len(),
    })
}

/// The window gained (`true`) or lost focus. The frontend calls this on
/// focus and blur; raum also listens to the window itself.
#[tauri::command(async)]
pub fn doppel_presence<R: Runtime>(app: AppHandle<R>, focused: bool) {
    if let Some(reach) = app.try_state::<Reach>() {
        reach.set_focused(focused);
    }
}

/// When the user last left raum (window blurred, or raum quit while they
/// were in it) — what to brief them from. `None` when never.
#[tauri::command(async)]
pub fn doppel_briefing_since<R: Runtime>(app: AppHandle<R>) -> Option<u64> {
    app.try_state::<Reach>().and_then(|reach| reach.since())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: ItemKind, watch: Option<&str>, created: u64) -> DoppelItem {
        DoppelItem {
            id: id.into(),
            title: format!("title {id}"),
            kind,
            watch: watch.map(str::to_string),
            created_at_ms: created,
            ..DoppelItem::default()
        }
    }

    #[test]
    fn only_new_urgent_open_items_are_news_and_only_once() {
        let mut ledger = Ledger {
            items: vec![
                item("risk01", ItemKind::Risk, None, 200),
                item("ci0001", ItemKind::Gap, Some("ci"), 300),
                item("idea01", ItemKind::Next, Some("ideas"), 300),
                item("old001", ItemKind::Risk, None, 50), // before raum started
            ],
            ..Ledger::default()
        };
        let mut closed = item("done01", ItemKind::Risk, None, 300);
        closed.status = ItemStatus::Done;
        ledger.items.push(closed);
        let mut announced = HashSet::new();
        let ids = |v: Vec<DoppelItem>| v.into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(
            ids(fresh_arrivals(&ledger, "p", 100, &mut announced)),
            ["risk01", "ci0001"]
        );
        assert!(
            fresh_arrivals(&ledger, "p", 100, &mut announced).is_empty(),
            "at most once per item"
        );
        // The same id in another project is another item.
        assert_eq!(fresh_arrivals(&ledger, "q", 100, &mut announced).len(), 2);
    }

    #[test]
    fn arrivals_together_share_one_banner_led_by_the_most_pressing() {
        let arrival = |slug: &str, item: DoppelItem| Arrival {
            slug: slug.into(),
            project: format!("Project {slug}"),
            what: Arrived::Item(Box::new(item)),
        };
        let one = banner_for(vec![arrival(
            "p",
            item("pr0001", ItemKind::LooseEnd, Some("pull_requests"), 5),
        )])
        .unwrap();
        assert_eq!(one.title, "doppel · Project p");
        assert_eq!(one.body, "title pr0001");
        assert_eq!(one.slug, "p");

        let several = banner_for(vec![
            arrival(
                "p",
                item("pr0001", ItemKind::LooseEnd, Some("pull_requests"), 9),
            ),
            arrival("p", item("dep001", ItemKind::Gap, Some("deployments"), 5)),
            arrival("p", item("risk01", ItemKind::Risk, Some("sessions"), 1)),
        ])
        .unwrap();
        assert_eq!(several.body, "Risk: title risk01 — and 2 more");
        assert_eq!(several.items, 3);

        let across = banner_for(vec![
            arrival(
                "p",
                item("pr0001", ItemKind::LooseEnd, Some("pull_requests"), 9),
            ),
            arrival("q", item("dep001", ItemKind::Gap, Some("deployments"), 5)),
        ])
        .unwrap();
        assert_eq!(across.title, "doppel");
        assert_eq!(across.slug, "q", "operate before review");
        assert_eq!(across.body, "title dep001 (Project q) — and 1 more");
        assert_eq!(banner_for(Vec::new()), None);
    }

    #[test]
    fn urgent_duty_banner_comes_first() {
        use raum_core::doppel::{DutyKind, DutyState};
        let duty = |id: &str, state, notified: Option<u64>| Duty {
            id: id.into(),
            kind: DutyKind::Fix,
            state,
            title: format!("Fix: {id}"),
            notified_at_ms: notified,
            ..Duty::default()
        };
        let duties = [
            duty("d_due", DutyState::Blocked, Some(150)),
            duty("d_before", DutyState::Blocked, Some(50)), // told before raum started
            duty("d_quiet", DutyState::Blocked, None),      // never urgent
            duty("d_closed", DutyState::Done, Some(150)),
        ];
        let mut announced = HashSet::new();
        let fresh = fresh_duty_arrivals(&duties, "q", 100, &mut announced);
        assert_eq!(fresh.len(), 1);
        assert!(matches!(&fresh[0], Arrived::Duty { title } if title == "Fix: d_due"));
        assert!(
            fresh_duty_arrivals(&duties, "q", 100, &mut announced).is_empty(),
            "at most once"
        );

        let banner = banner_for(vec![
            Arrival {
                slug: "p".into(),
                project: "Project p".into(),
                what: Arrived::Item(Box::new(item(
                    "risk01",
                    ItemKind::Risk,
                    Some("sessions"),
                    9,
                ))),
            },
            Arrival {
                slug: "q".into(),
                project: "Project q".into(),
                what: fresh.into_iter().next().unwrap(),
            },
        ])
        .unwrap();
        assert_eq!(banner.slug, "q", "the due duty leads, even before a risk");
        assert_eq!(banner.body, "Due soon: Fix: d_due (Project q) — and 1 more");
    }

    #[test]
    fn presence_knows_when_the_user_left() {
        let mut p = Presence::default();
        assert_eq!(p.since(), None, "never away");
        assert!(p.set_focused(true, 10));
        assert!(!p.set_focused(true, 11), "already focused");
        assert_eq!(p.since(), None);
        assert!(p.set_focused(false, 20));
        assert_eq!(p.since(), Some(20));
        // Coming back does not move when they left.
        p.set_focused(true, 90);
        assert_eq!(p.since(), Some(20));
        // Quit while in raum, last seen at 150: next launch says 150.
        p.last_seen_ms = 150;
        let relaunched = p.at_launch();
        assert!(!relaunched.focused);
        assert_eq!(relaunched.since(), Some(150));
        // Quit while away: the blur stands.
        let mut away = Presence::default();
        away.set_focused(true, 10);
        away.set_focused(false, 40);
        assert_eq!(away.at_launch().since(), Some(40));
    }

    #[test]
    fn presence_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PRESENCE_FILE);
        let reach = Reach::new(path.clone(), 0);
        assert_eq!(reach.since(), None);
        reach.set_focused(true);
        reach.set_focused(false);
        let left = reach.since().unwrap();
        assert_eq!(Reach::new(path, 0).since(), Some(left));
    }
}
