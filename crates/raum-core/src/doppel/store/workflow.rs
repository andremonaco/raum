//! The tables of learned responsibilities and reply detail
//! (enable-proactive-doppel, tasks 4.1–4.7; the logic is
//! `doppel::workflow` and `doppel::learning`).
//!
//! * `workflow_incidents`: what the CI watch read about each failing
//!   interval of a workflow, keyed by its condition duty.
//! * `workflow_examples`: one per incident the owner had investigated, by
//!   ids and dates only, with what became of it ([`Disposition`]).
//! * `workflow_responsibilities`: one row per catalog entry and workflow:
//!   the question doppel asked and the owner's answer, with its receipts.
//! * `workflow_runs`: at most one per responsibility and incident, ever:
//!   the key that keeps a second delivery, a restart or a retry from
//!   starting a second investigation.
//! * `workflow_state`: per project, when identities were first recorded and
//!   the owner's reply detail there.
//! * `reply_shared`: app-wide, the one reply detail the owner chose for
//!   every project: the enum and when, nothing else. No project, id,
//!   remark or lesson can be stored in it.
//!
//! Every per-project row keeps its whole record as JSON in `body`; the
//! other columns index it and are rewritten from it on every write. All of
//! them are per project ([`TABLES`]): `forget` clears them, adopting a
//! removed project carries them.

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::de::DeserializeOwned;
use tracing::warn;

use super::{DbError, DoppelStore, ensure_live, sql_int};
use crate::doppel::learning::ReplyDetail;
use crate::doppel::workflow::{
    Answered, CATALOG_CI, Disposition, EXAMPLE_WINDOW_MS, Example, Incident, IncidentChange,
    IncidentState, NewOffer, Responsibility, ResponsibilityAction, RunState, Status, WorkflowRun,
    WorkflowState, disposition_for,
};
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// The schema of this module, to be appended to `MIGRATIONS` as one
/// migration. Every statement is `IF NOT EXISTS`, so running it again (a
/// development database brought back to migration 3) changes nothing.
pub(super) const MIGRATION: &str = "CREATE TABLE IF NOT EXISTS workflow_state (
        project TEXT PRIMARY KEY,
        body TEXT NOT NULL
     ) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS workflow_incidents (
        project TEXT NOT NULL,
        id TEXT NOT NULL,
        scope TEXT NOT NULL,
        run_id INTEGER NOT NULL,
        state TEXT NOT NULL,
        opened_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, id)
     ) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS workflow_incidents_by_scope
        ON workflow_incidents (project, scope, opened_at_ms);
     CREATE TABLE IF NOT EXISTS workflow_examples (
        project TEXT NOT NULL,
        incident_id TEXT NOT NULL,
        scope TEXT NOT NULL,
        item_id TEXT NOT NULL,
        disposition TEXT NOT NULL,
        offer_id TEXT,
        expires_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, incident_id)
     ) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS workflow_examples_by_scope
        ON workflow_examples (project, scope, disposition);
     CREATE TABLE IF NOT EXISTS workflow_responsibilities (
        project TEXT NOT NULL,
        id TEXT NOT NULL,
        catalog TEXT NOT NULL,
        scope TEXT NOT NULL,
        status TEXT NOT NULL,
        revision INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, id),
        UNIQUE (project, catalog, scope)
     );
     CREATE TABLE IF NOT EXISTS workflow_runs (
        project TEXT NOT NULL,
        responsibility_id TEXT NOT NULL,
        incident_id TEXT NOT NULL,
        state TEXT NOT NULL,
        item_id TEXT,
        updated_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, responsibility_id, incident_id)
     ) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS workflow_runs_by_item
        ON workflow_runs (project, item_id) WHERE item_id IS NOT NULL;
     CREATE TABLE IF NOT EXISTS reply_shared (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        detail TEXT NOT NULL CHECK (detail IN ('concise', 'detailed')),
        set_at_ms INTEGER NOT NULL
     );";

/// The per-project tables of this module: for `PROJECT_TABLES` and
/// `DATA_TABLES`. `reply_shared` is app-wide and in neither.
pub(super) const TABLES: &[&str] = &[
    "workflow_state",
    "workflow_incidents",
    "workflow_examples",
    "workflow_responsibilities",
    "workflow_runs",
];

/// Closed incidents and settled runs are kept this long. The newest
/// incident of each workflow is always kept (it says whether CI recovered
/// since), and so is every run of an incident still open.
const KEEP_MS: u64 = EXAMPLE_WINDOW_MS;

impl DoppelStore {
    /// What the project keeps beside its rows; the default when nothing
    /// (or nothing readable) is stored.
    pub fn workflow_state(&self, slug: &str) -> WorkflowState {
        self.read_or_empty(slug, |conn| {
            Ok(read_state(conn, slug)?.into_iter().collect())
        })
        .pop()
        .unwrap_or_default()
    }

    /// Change the project's state in one transaction; `f` returns whether
    /// it changed anything. Returns the state as it stands after.
    pub fn update_workflow_state(
        &self,
        slug: &str,
        mut f: impl FnMut(&mut WorkflowState) -> bool,
    ) -> Result<WorkflowState, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let mut state = read_state(&tx, slug)?.unwrap_or_default();
            if f(&mut state) {
                tx.execute(
                    "INSERT INTO workflow_state (project, body) VALUES (?1, ?2)
                     ON CONFLICT (project) DO UPDATE SET body = excluded.body",
                    params![slug, serde_json::to_string(&state)?],
                )?;
                tx.commit()?;
            }
            Ok(state)
        })?)
    }

    /// When the CI watch first recorded identities in this project: `now_ms`
    /// on the first call, the same ever after.
    pub fn workflow_capture_since(&self, slug: &str, now_ms: u64) -> Result<u64, StoreError> {
        let state = self.update_workflow_state(slug, |s| {
            if s.capture_since_ms.is_some() {
                return false;
            }
            s.capture_since_ms = Some(now_ms);
            true
        })?;
        Ok(state.capture_since_ms.unwrap_or(now_ms))
    }

    /// The project's incidents, oldest first.
    pub fn workflow_incidents(&self, slug: &str) -> Vec<Incident> {
        self.read_or_empty(slug, |conn| {
            read_bodies(
                conn,
                "SELECT body FROM workflow_incidents WHERE project = ?1 ORDER BY opened_at_ms, id",
                params![slug],
            )
        })
    }

    /// Apply what `workflow::sync_incidents` decided, in one transaction: a
    /// bind is written once (a second one for the same condition changes
    /// nothing), a close only closes an open incident, a quarantine is never
    /// lifted. Old rows go in the same transaction. Returns how many changes
    /// were written.
    pub fn workflow_apply_incidents(
        &self,
        slug: &str,
        changes: &[IncidentChange],
        now_ms: u64,
    ) -> Result<usize, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let mut written = 0;
            for change in changes {
                written += usize::from(apply_incident(&tx, slug, change, now_ms)?);
            }
            prune(&tx, slug, now_ms)?;
            tx.commit()?;
            Ok(written)
        })?)
    }

    /// Keep `example`, once per incident: `false` when its incident has one
    /// already.
    pub fn workflow_record_example(
        &self,
        slug: &str,
        example: &Example,
    ) -> Result<bool, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let written = tx.execute(
                "INSERT INTO workflow_examples (project, incident_id, scope, item_id, disposition,
                    offer_id, expires_at_ms, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (project, incident_id) DO NOTHING",
                params![
                    slug,
                    example.incident_id,
                    example.workflow.scope(),
                    example.item_id,
                    example.disposition.as_str(),
                    example.offer_id,
                    sql_int(example.expires_at_ms),
                    serde_json::to_string(example)?,
                ],
            )?;
            tx.commit()?;
            Ok(written == 1)
        })?)
    }

    /// The project's examples, oldest first.
    pub fn workflow_examples(&self, slug: &str) -> Vec<Example> {
        self.read_or_empty(slug, |conn| {
            read_bodies(
                conn,
                "SELECT body FROM workflow_examples WHERE project = ?1
                 ORDER BY expires_at_ms, incident_id",
                params![slug],
            )
        })
    }

    /// The project's responsibilities, oldest change first.
    pub fn workflow_responsibilities(&self, slug: &str) -> Vec<Responsibility> {
        self.read_or_empty(slug, |conn| {
            read_bodies(
                conn,
                "SELECT body FROM workflow_responsibilities WHERE project = ?1
                 ORDER BY updated_at_ms, id",
                params![slug],
            )
        })
    }

    /// Ask `offer`'s question, in one transaction: refused (`None`) when its
    /// workflow has a question open, accepted, declined or stopped, when a
    /// row for it cannot be read, or when one of its examples is no longer
    /// free to show (shown meanwhile, withdrawn, forgotten, gone). Its
    /// examples are reserved for it.
    pub fn workflow_offer(
        &self,
        slug: &str,
        offer: &NewOffer,
        question: &str,
        now_ms: u64,
    ) -> Result<Option<Responsibility>, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let scope = offer.workflow.scope();
            let Ok(previous) = scope_row(&tx, slug, CATALOG_CI, &scope)? else {
                return Ok(None);
            };
            if previous.as_ref().is_some_and(|p| p.status.blocks_offer()) {
                return Ok(None);
            }
            for shown in &offer.examples {
                let free = read_example(&tx, slug, &shown.incident_id)?.is_some_and(|e| {
                    e.disposition == Disposition::Eligible && e.workflow.scope() == scope
                });
                if !free {
                    return Ok(None);
                }
            }
            let row =
                Responsibility::offered(offer, question.to_string(), previous.as_ref(), now_ms);
            write_responsibility(&tx, slug, &row)?;
            set_dispositions(
                &tx,
                slug,
                &row.examples,
                Disposition::Offered,
                Some(&row.offer_id),
            )?;
            tx.commit()?;
            Ok(Some(row))
        })?)
    }

    /// Bind the thread message that asks question `offer_id`, once.
    /// `false`: not that question any more, or bound already.
    pub fn workflow_set_message(
        &self,
        slug: &str,
        id: &str,
        offer_id: &str,
        seq: u64,
    ) -> Result<bool, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(mut row) = read_responsibility(&tx, slug, id)? else {
                return Ok(false);
            };
            if row.offer_id != offer_id
                || row.status != Status::Offered
                || row.message_seq.is_some()
            {
                return Ok(false);
            }
            row.message_seq = Some(seq);
            write_responsibility(&tx, slug, &row)?;
            tx.commit()?;
            Ok(true)
        })?)
    }

    /// The owner's `action` on responsibility `id`, as they saw it at
    /// revision `expected`, in one transaction: the transition, what its
    /// examples become (forgetting reaches every example of the workflow),
    /// and, whenever it is not active after, every investigation still
    /// waiting to start cancelled.
    pub fn workflow_answer(
        &self,
        slug: &str,
        id: &str,
        action: ResponsibilityAction,
        expected: Option<u32>,
        now_ms: u64,
    ) -> Result<Answered, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(mut row) = read_responsibility(&tx, slug, id)? else {
                return Ok(Answered::Missing);
            };
            let transition = match row.apply(action, expected, now_ms) {
                Ok(t) => t,
                Err(why) => return Ok(Answered::Refused(why)),
            };
            if row.status == Status::Forgotten {
                let all = scope_examples(&tx, slug, &row.workflow.scope())?;
                set_dispositions(&tx, slug, &all, Disposition::Forgotten, None)?;
            } else if let Some(d) = disposition_for(row.status) {
                set_dispositions(&tx, slug, &row.examples, d, Some(&row.offer_id))?;
            }
            if row.status != Status::Active {
                cancel_reserved(&tx, slug, &row.id, now_ms)?;
            }
            write_responsibility(&tx, slug, &row)?;
            tx.commit()?;
            Ok(Answered::Done {
                row: Box::new(row),
                transition,
            })
        })?)
    }

    /// Code takes back question `id` while it is unanswered: the examples in
    /// `holding` may count again, the others are withdrawn for good.
    /// `None`: not an open question.
    pub fn workflow_withdraw(
        &self,
        slug: &str,
        id: &str,
        holding: &[String],
        now_ms: u64,
    ) -> Result<Option<Responsibility>, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(mut row) = read_responsibility(&tx, slug, id)? else {
                return Ok(None);
            };
            if row.status != Status::Offered {
                return Ok(None);
            }
            row.withdraw(now_ms);
            let (held, gone): (Vec<String>, Vec<String>) = row
                .examples
                .iter()
                .cloned()
                .partition(|e| holding.contains(e));
            set_dispositions(&tx, slug, &held, Disposition::Eligible, None)?;
            set_dispositions(&tx, slug, &gone, Disposition::Withdrawn, None)?;
            write_responsibility(&tx, slug, &row)?;
            tx.commit()?;
            Ok(Some(row))
        })?)
    }

    /// The project's runs, oldest first.
    pub fn workflow_runs(&self, slug: &str) -> Vec<WorkflowRun> {
        self.read_or_empty(slug, |conn| {
            read_bodies(
                conn,
                "SELECT body FROM workflow_runs WHERE project = ?1
                 ORDER BY updated_at_ms, responsibility_id, incident_id",
                params![slug],
            )
        })
    }

    /// Take incident `run.incident_id` for `run.responsibility_id`, in one
    /// transaction, while that responsibility is still active at the
    /// revision the run names. `false`: it was taken before (by any state:
    /// one run per pair, ever), or the responsibility changed meanwhile.
    pub fn workflow_reserve_run(&self, slug: &str, run: &WorkflowRun) -> Result<bool, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let current = read_responsibility(&tx, slug, &run.responsibility_id)?;
            if !current.is_some_and(|r| r.status == Status::Active && r.revision == run.revision) {
                return Ok(false);
            }
            let written = tx.execute(
                "INSERT INTO workflow_runs (project, responsibility_id, incident_id, state, item_id,
                    updated_at_ms, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (project, responsibility_id, incident_id) DO NOTHING",
                params![
                    slug,
                    run.responsibility_id,
                    run.incident_id,
                    run.state.as_str(),
                    run.item_id,
                    sql_int(run.updated_at_ms),
                    serde_json::to_string(run)?,
                ],
            )?;
            tx.commit()?;
            Ok(written == 1)
        })?)
    }

    /// Bind the incident to its actual research attempt after preparation.
    /// A recovery, stop or change of terms since selection blocks this launch.
    pub fn workflow_bind_attempt(
        &self,
        slug: &str,
        reference: &str,
        attempt_id: i64,
        now_ms: u64,
    ) -> Result<bool, StoreError> {
        let Some((id, incident_id)) = reference
            .strip_prefix("auto:")
            .and_then(|s| s.split_once(':'))
        else {
            return Ok(false);
        };
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let (Some(row), Some(incident), Some(mut run)) = (
                read_responsibility(&tx, slug, id)?,
                read_incident(&tx, slug, incident_id)?,
                read_run(&tx, slug, id, incident_id)?,
            ) else {
                return Ok(false);
            };
            if run.state != RunState::Reserved
                || run.revision != row.revision
                || !crate::doppel::workflow::matches(&row, &incident)
            {
                return Ok(false);
            }
            run.attempt_id = Some(attempt_id);
            run.state = RunState::Started;
            run.updated_at_ms = now_ms;
            write_run(&tx, slug, &run)?;
            tx.commit()?;
            Ok(true)
        })?)
    }

    /// Change one run in one transaction; `f` returns whether it changed
    /// anything. `None`: no such run.
    pub fn workflow_update_run(
        &self,
        slug: &str,
        responsibility_id: &str,
        incident_id: &str,
        now_ms: u64,
        mut f: impl FnMut(&mut WorkflowRun) -> bool,
    ) -> Result<Option<WorkflowRun>, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(mut run) = read_run(&tx, slug, responsibility_id, incident_id)? else {
                return Ok(None);
            };
            if f(&mut run) {
                run.responsibility_id = responsibility_id.to_string();
                run.incident_id = incident_id.to_string();
                run.updated_at_ms = now_ms;
                write_run(&tx, slug, &run)?;
                tx.commit()?;
            }
            Ok(Some(run))
        })?)
    }

    /// The reply detail the owner chose for every project, if any.
    pub fn reply_shared(&self) -> Option<ReplyDetail> {
        self.with_db(None, |conn| {
            let detail: Option<String> = conn
                .query_row("SELECT detail FROM reply_shared WHERE id = 1", [], |r| {
                    r.get(0)
                })
                .optional()?;
            Ok(detail.as_deref().and_then(ReplyDetail::parse))
        })
        .unwrap_or_else(|e| {
            warn!(error = %e, "doppel: reading the shared reply detail failed");
            None
        })
    }

    /// Set (or, with `None`, remove) the reply detail for every project.
    /// Only the choice and when are stored: removing it leaves no copy.
    pub fn set_reply_shared(
        &self,
        detail: Option<ReplyDetail>,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        Ok(self.with_db(None, |conn| {
            match detail {
                Some(d) => conn.execute(
                    "INSERT INTO reply_shared (id, detail, set_at_ms) VALUES (1, ?1, ?2)
                     ON CONFLICT (id) DO UPDATE SET detail = excluded.detail,
                        set_at_ms = excluded.set_at_ms",
                    params![d.as_str(), sql_int(now_ms)],
                )?,
                None => conn.execute("DELETE FROM reply_shared", [])?,
            };
            Ok(())
        })?)
    }
}

// ---- rows ------------------------------------------------------------------

/// The bodies `sql` selects as `T`; a body that is not text or does not
/// parse is skipped.
fn read_bodies<T: DeserializeOwned>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<T>, DbError> {
    let bodies: Vec<Option<String>> = conn
        .prepare_cached(sql)?
        .query_map(params, |r| {
            Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned))
        })?
        .collect::<Result<_, _>>()?;
    let total = bodies.len();
    let rows: Vec<T> = bodies
        .iter()
        .flatten()
        .filter_map(|b| serde_json::from_str(b).ok())
        .collect();
    if rows.len() < total {
        warn!(
            skipped = total - rows.len(),
            "doppel: workflow rows that did not parse were skipped"
        );
    }
    Ok(rows)
}

fn read_state(conn: &Connection, slug: &str) -> Result<Option<WorkflowState>, DbError> {
    Ok(read_bodies(
        conn,
        "SELECT body FROM workflow_state WHERE project = ?1",
        params![slug],
    )?
    .pop())
}

fn read_incident(conn: &Connection, slug: &str, id: &str) -> Result<Option<Incident>, DbError> {
    Ok(read_bodies(
        conn,
        "SELECT body FROM workflow_incidents WHERE project = ?1 AND id = ?2",
        params![slug, id],
    )?
    .pop())
}

fn read_example(
    conn: &Connection,
    slug: &str,
    incident_id: &str,
) -> Result<Option<Example>, DbError> {
    Ok(read_bodies(
        conn,
        "SELECT body FROM workflow_examples WHERE project = ?1 AND incident_id = ?2",
        params![slug, incident_id],
    )?
    .pop())
}

fn read_responsibility(
    conn: &Connection,
    slug: &str,
    id: &str,
) -> Result<Option<Responsibility>, DbError> {
    Ok(read_bodies(
        conn,
        "SELECT body FROM workflow_responsibilities WHERE project = ?1 AND id = ?2",
        params![slug, id],
    )?
    .pop())
}

fn read_run(
    conn: &Connection,
    slug: &str,
    responsibility_id: &str,
    incident_id: &str,
) -> Result<Option<WorkflowRun>, DbError> {
    Ok(read_bodies(
        conn,
        "SELECT body FROM workflow_runs
         WHERE project = ?1 AND responsibility_id = ?2 AND incident_id = ?3",
        params![slug, responsibility_id, incident_id],
    )?
    .pop())
}

/// The row of `catalog` and `scope`: `Ok(None)` when there is none,
/// `Err(())` when there is one that does not read (nothing is risked over
/// it).
fn scope_row(
    tx: &Transaction<'_>,
    slug: &str,
    catalog: &str,
    scope: &str,
) -> Result<Result<Option<Responsibility>, ()>, DbError> {
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM workflow_responsibilities
         WHERE project = ?1 AND catalog = ?2 AND scope = ?3",
        params![slug, catalog, scope],
        |r| r.get(0),
    )?;
    let rows: Vec<Responsibility> = read_bodies(
        tx,
        "SELECT body FROM workflow_responsibilities
         WHERE project = ?1 AND catalog = ?2 AND scope = ?3",
        params![slug, catalog, scope],
    )?;
    if usize::try_from(count).unwrap_or(usize::MAX) > rows.len() {
        return Ok(Err(()));
    }
    Ok(Ok(rows.into_iter().next()))
}

/// The incidents of every example of `scope`.
fn scope_examples(tx: &Transaction<'_>, slug: &str, scope: &str) -> Result<Vec<String>, DbError> {
    Ok(tx
        .prepare_cached(
            "SELECT incident_id FROM workflow_examples WHERE project = ?1 AND scope = ?2",
        )?
        .query_map(params![slug, scope], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?)
}

fn apply_incident(
    tx: &Transaction<'_>,
    slug: &str,
    change: &IncidentChange,
    now_ms: u64,
) -> Result<bool, DbError> {
    match change {
        IncidentChange::Bind(incident) => {
            let written = tx.execute(
                "INSERT INTO workflow_incidents (project, id, scope, run_id, state, opened_at_ms,
                    updated_at_ms, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (project, id) DO NOTHING",
                params![
                    slug,
                    incident.id,
                    incident.workflow.scope(),
                    sql_int(incident.run.run_id),
                    incident.state.as_str(),
                    sql_int(incident.opened_at_ms),
                    sql_int(now_ms),
                    serde_json::to_string(incident)?,
                ],
            )?;
            Ok(written == 1)
        }
        IncidentChange::Close { id, state, at_ms } => {
            let Some(mut incident) = read_incident(tx, slug, id)? else {
                return Ok(false);
            };
            if incident.state != IncidentState::Open {
                return Ok(false);
            }
            incident.state = *state;
            incident.closed_at_ms = Some(*at_ms);
            write_incident(tx, slug, &incident, now_ms)?;
            Ok(true)
        }
        IncidentChange::Quarantine { id, why } => {
            let Some(mut incident) = read_incident(tx, slug, id)? else {
                return Ok(false);
            };
            if incident.quarantine.is_some() {
                return Ok(false);
            }
            incident.quarantine = Some(why.clone());
            write_incident(tx, slug, &incident, now_ms)?;
            Ok(true)
        }
    }
}

fn write_incident(
    tx: &Transaction<'_>,
    slug: &str,
    incident: &Incident,
    now_ms: u64,
) -> Result<(), DbError> {
    tx.execute(
        "UPDATE workflow_incidents SET scope = ?3, run_id = ?4, state = ?5, updated_at_ms = ?6,
            body = ?7
         WHERE project = ?1 AND id = ?2",
        params![
            slug,
            incident.id,
            incident.workflow.scope(),
            sql_int(incident.run.run_id),
            incident.state.as_str(),
            sql_int(now_ms),
            serde_json::to_string(incident)?,
        ],
    )?;
    Ok(())
}

/// Set the disposition of the examples of `incidents`. An eligible one
/// belongs to no question; otherwise `offer_id`, when given, is the
/// question's. An example that does not read is left as it is.
fn set_dispositions(
    tx: &Transaction<'_>,
    slug: &str,
    incidents: &[String],
    disposition: Disposition,
    offer_id: Option<&str>,
) -> Result<(), DbError> {
    for id in incidents {
        let Some(mut example) = read_example(tx, slug, id)? else {
            continue;
        };
        example.disposition = disposition;
        if disposition == Disposition::Eligible {
            example.offer_id = None;
        } else if let Some(offer) = offer_id {
            example.offer_id = Some(offer.to_string());
        }
        tx.execute(
            "UPDATE workflow_examples SET disposition = ?3, offer_id = ?4, body = ?5
             WHERE project = ?1 AND incident_id = ?2",
            params![
                slug,
                id,
                example.disposition.as_str(),
                example.offer_id,
                serde_json::to_string(&example)?,
            ],
        )?;
    }
    Ok(())
}

fn write_responsibility(
    tx: &Transaction<'_>,
    slug: &str,
    row: &Responsibility,
) -> Result<(), DbError> {
    tx.execute(
        "INSERT INTO workflow_responsibilities (project, id, catalog, scope, status, revision,
            updated_at_ms, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (project, id) DO UPDATE SET catalog = excluded.catalog,
            scope = excluded.scope, status = excluded.status, revision = excluded.revision,
            updated_at_ms = excluded.updated_at_ms, body = excluded.body",
        params![
            slug,
            row.id,
            row.catalog,
            row.workflow.scope(),
            row.status.as_str(),
            row.revision,
            sql_int(row.updated_at_ms),
            serde_json::to_string(row)?,
        ],
    )?;
    Ok(())
}

fn write_run(tx: &Transaction<'_>, slug: &str, run: &WorkflowRun) -> Result<(), DbError> {
    tx.execute(
        "UPDATE workflow_runs SET state = ?4, item_id = ?5, updated_at_ms = ?6, body = ?7
         WHERE project = ?1 AND responsibility_id = ?2 AND incident_id = ?3",
        params![
            slug,
            run.responsibility_id,
            run.incident_id,
            run.state.as_str(),
            run.item_id,
            sql_int(run.updated_at_ms),
            serde_json::to_string(run)?,
        ],
    )?;
    Ok(())
}

/// Cancel every run of `responsibility_id` still waiting to start.
fn cancel_reserved(
    tx: &Transaction<'_>,
    slug: &str,
    responsibility_id: &str,
    now_ms: u64,
) -> Result<(), DbError> {
    let waiting: Vec<WorkflowRun> = read_bodies(
        tx,
        "SELECT body FROM workflow_runs
         WHERE project = ?1 AND responsibility_id = ?2 AND state = 'reserved'",
        params![slug, responsibility_id],
    )?;
    for mut run in waiting {
        run.state = RunState::Cancelled;
        run.note = Some("you stopped it before it started".to_string());
        run.updated_at_ms = now_ms;
        write_run(tx, slug, &run)?;
    }
    Ok(())
}

/// Old rows: closed incidents past [`KEEP_MS`] but the newest of each
/// workflow; expired examples no question shows; settled runs past
/// [`KEEP_MS`] whose incident is closed.
fn prune(tx: &Transaction<'_>, slug: &str, now_ms: u64) -> Result<(), DbError> {
    let cutoff = sql_int(now_ms.saturating_sub(KEEP_MS));
    tx.execute(
        "DELETE FROM workflow_incidents
         WHERE project = ?1 AND state <> 'open' AND opened_at_ms < ?2
           AND opened_at_ms < (SELECT MAX(n.opened_at_ms) FROM workflow_incidents n
                               WHERE n.project = ?1 AND n.scope = workflow_incidents.scope)",
        params![slug, cutoff],
    )?;
    tx.execute(
        "DELETE FROM workflow_examples
         WHERE project = ?1 AND expires_at_ms <= ?2
           AND disposition IN ('eligible', 'withdrawn', 'forgotten')",
        params![slug, sql_int(now_ms)],
    )?;
    tx.execute(
        "DELETE FROM workflow_runs
         WHERE project = ?1 AND updated_at_ms < ?2 AND state NOT IN ('reserved', 'started')
           AND incident_id NOT IN (SELECT id FROM workflow_incidents
                                   WHERE project = ?1 AND state = 'open')",
        params![slug, cutoff],
    )?;
    Ok(())
}
