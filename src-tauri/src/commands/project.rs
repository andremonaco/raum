//! Project commands (§5). Owned by Wave 3B.
//!
//! Exposes the Tauri surface the Solid UI calls:
//!
//! * `project_register(root_path, name)` — register a new project under
//!   `~/.config/raum/projects/<slug>/project.toml` with defaults from
//!   `raum_core::project::project_with_defaults` (pseudo-random palette
//!   color, built-in path pattern, branch prefix mode `none`). Detects a
//!   `.raum.toml` at `root_path` and sets `in_repo_settings` accordingly.
//! * `project_set_active(slug)` — the selected project tab changed; scopes
//!   the live `.git` watcher to that project (see `git_watcher`).
//! * `project_list()` — enumerate registered projects (reads every
//!   `projects/<slug>/project.toml`).
//! * `project_update(project)` — overwrite the user-level `project.toml`
//!   (e.g. color-picker edits). Never touches `.raum.toml`.
//! * `project_remove(slug)` — delete the user-level project directory. The
//!   caller is responsible for killing tagged tmux sessions via
//!   `terminal_kill`. Never modifies `.raum.toml` or `root_path`.
//! * `project_config_effective(slug)` — return the merged
//!   `project.toml` + `.raum.toml` view via
//!   `raum_core::store::merge_project_with_raum_toml`.
//! * `project_list_gitignored(slug)` — walk `root_path` and return a tree
//!   of files/directories that are covered by `.gitignore` rules, so the UI
//!   can offer a per-path copy/symlink/skip picker for worktree hydration.

use std::path::{Path, PathBuf};

use raum_core::config::{
    AgentDefaults, BranchPrefixMode, EffectiveProjectConfig, HydrationManifest, ProjectConfig,
    WorktreeConfig, WorktreeHooks,
};
use raum_core::project::project_with_defaults;
use raum_core::sigil::{is_valid_sigil, resolve_sigil};
use raum_core::store::{ConfigStore, merge_project_with_raum_toml};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::commands::doppel::DoppelService;
use crate::commands::git_watcher;
use crate::commands::terminal::{kill_session_inner, sessions_for_project};
use crate::commands::worktree_progress::{
    ProgressEvent, StepStatus, emit_counter, emit_done, emit_failed, emit_step, emit_step_detail,
};
use crate::state::AppHandleState;

/// UI-facing projection of a `ProjectConfig`. Mirrors the canonical fields the
/// top row + sidebar need without leaking the full TOML type surface.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListItem {
    pub slug: String,
    pub name: String,
    pub color: String,
    /// Resolved project sigil (always a concrete glyph — derived from `slug`
    /// when the underlying `ProjectConfig.sigil` is `None`).
    pub sigil: String,
    pub root_path: String,
    pub in_repo_settings: bool,
    pub has_raum_toml: bool,
    /// Manually shelved from the top-bar tab list. Auto-suspend of session-less
    /// projects is derived in the frontend and not reflected here.
    pub hidden: bool,
}

impl ProjectListItem {
    fn from_project(project: &ProjectConfig, has_raum_toml: bool) -> Self {
        Self {
            slug: project.slug.clone(),
            name: project.name.clone(),
            color: project.color.clone(),
            sigil: resolve_sigil(&project.slug, project.sigil.as_deref()),
            root_path: project.root_path.to_string_lossy().into_owned(),
            in_repo_settings: project.in_repo_settings,
            has_raum_toml,
            hidden: project.hidden,
        }
    }
}

/// Payload for `project_update`. Optional fields so the UI can push only the
/// edits it cares about (e.g. just `color` from the color picker).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUpdate {
    pub slug: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// Sigil override. `None` = no change. `Some("")` = clear back to
    /// derived. `Some(glyph)` must be a member of `SIGIL_PALETTE`.
    #[serde(default)]
    pub sigil: Option<String>,
    #[serde(default)]
    pub in_repo_settings: Option<bool>,
    /// Manual shelve toggle. `None` = no change.
    #[serde(default)]
    pub hidden: Option<bool>,
    #[serde(default)]
    pub hydration: Option<HydrationManifest>,
    #[serde(default)]
    pub worktree: Option<WorktreeConfig>,
    /// Keep the persisted post-create hook if the settings form did not edit it.
    #[serde(default)]
    pub preserve_post_create_hook: bool,
    #[serde(default)]
    pub agent_defaults: Option<AgentDefaults>,
}

/// §5.4 — mirrored `EffectiveProjectConfig` for the webview. Serializes with
/// camelCase so it's ergonomic for Solid consumers.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveProjectDto {
    pub slug: String,
    pub name: String,
    pub color: String,
    pub sigil: String,
    pub root_path: String,
    pub in_repo_settings: bool,
    pub has_raum_toml: bool,
    pub hydration_from_repository: bool,
    pub worktree_from_repository: bool,
    pub hydration: HydrationManifest,
    pub worktree: WorktreeConfigDto,
    pub agent_defaults: AgentDefaults,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeConfigDto {
    pub path_strategy: raum_core::config::PathStrategy,
    pub path_pattern: String,
    pub branch_prefix_mode: BranchPrefixMode,
    pub branch_prefix_custom: Option<String>,
    pub hooks: WorktreeHooksDto,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeHooksDto {
    pub pre_create: Option<String>,
    pub post_create: Option<String>,
    pub timeout_secs: u32,
}

impl From<WorktreeHooks> for WorktreeHooksDto {
    fn from(h: WorktreeHooks) -> Self {
        Self {
            pre_create: h.pre_create,
            post_create: h.post_create,
            timeout_secs: h.timeout_secs,
        }
    }
}

impl EffectiveProjectDto {
    fn new(eff: EffectiveProjectConfig, repository: Option<&raum_core::config::RaumToml>) -> Self {
        Self {
            slug: eff.slug,
            name: eff.name,
            color: eff.color,
            sigil: eff.sigil,
            root_path: eff.root_path.to_string_lossy().into_owned(),
            in_repo_settings: eff.in_repo_settings,
            has_raum_toml: eff.has_raum_toml,
            hydration_from_repository: repository.is_some_and(|config| config.hydration.is_some()),
            worktree_from_repository: repository.is_some_and(|config| config.worktree.is_some()),
            hydration: eff.hydration,
            worktree: WorktreeConfigDto {
                path_strategy: eff.worktree.path_strategy,
                path_pattern: eff.worktree.path_pattern,
                branch_prefix_mode: eff.worktree.branch_prefix_mode,
                branch_prefix_custom: eff.worktree.branch_prefix_custom,
                hooks: eff.worktree.hooks.into(),
            },
            agent_defaults: eff.agent_defaults,
        }
    }
}

// ---- commands --------------------------------------------------------------

fn new_project(name: &str, root: PathBuf) -> ProjectConfig {
    let mut project = project_with_defaults(name, root);
    // The slug keys persisted state and in-flight work. Each registration
    // needs a fresh identity, including when a checkout reuses an old name.
    let prefix: String = project.slug.chars().take(60).collect();
    let prefix = prefix.trim_end_matches('-');
    let prefix = if prefix.is_empty() { "project" } else { prefix };
    project.slug = format!("{prefix}-{}", uuid::Uuid::new_v4().simple());
    project
}

fn registered_project(store: &ConfigStore, root: &Path) -> Option<ProjectConfig> {
    let canonical = root.canonicalize().ok();
    store
        .list_project_slugs()
        .ok()?
        .into_iter()
        .filter_map(|slug| store.read_project(&slug).ok().flatten())
        .find(|project| {
            project.root_path == root
                || canonical
                    .as_ref()
                    .is_some_and(|path| project.root_path.canonicalize().is_ok_and(|p| p == *path))
        })
}

/// §5.1 — register a new project. Writes
/// `projects/<slug>/project.toml` with defaults from
/// `new_project` and flips `in_repo_settings` on when the project
/// root already carries a `.raum.toml`.
///
/// No `.git` watcher is started here — watchers are scoped to the active
/// project (see `project_set_active`), which the frontend calls right after
/// registration if the new project becomes the selected tab.
///
/// Doppel starts getting to know the new project in the background (a
/// hydration, queued behind any other); it says why if it cannot yet.
#[tauri::command]
pub fn project_register<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppHandleState>,
    root_path: String,
    name: String,
) -> Result<ProjectListItem, String> {
    let root = PathBuf::from(&root_path);
    if !root.exists() {
        return Err(format!("root_path does not exist: {root_path}"));
    }
    let store = state
        .config_store
        .lock()
        .map_err(|e| format!("config_store lock: {e}"))?;

    let display_name = if name.trim().is_empty() {
        root.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("project")
            .to_string()
    } else {
        name
    };

    // §5.1 — detect committed `.raum.toml` and default the toggle accordingly.
    let has_raum_toml = store
        .read_raum_toml(&root)
        .map_err(|e| format!("read_raum_toml: {e}"))?
        .is_some();
    if let Some(project) = registered_project(&store, &root) {
        return Ok(ProjectListItem::from_project(&project, has_raum_toml));
    }

    let mut project = new_project(&display_name, root);
    project.in_repo_settings = has_raum_toml;

    store
        .write_project(&project)
        .map_err(|e| format!("write_project: {e}"))?;

    drop(store);

    // If hydration cannot make this project's worktrees runnable by itself,
    // have an agent propose a setup script now, before the first worktree.
    crate::commands::worktree_setup::maybe_start(&app, &project.slug, None);
    if let Some(doppel) = app.try_state::<DoppelService>() {
        doppel.hydrate_soon(&app, &project.slug);
    }

    Ok(ProjectListItem::from_project(&project, has_raum_toml))
}

/// Tell the backend which project tab is selected. Scopes the live `.git`
/// watcher to it: the previous project's watcher is stopped and the new one's
/// started (`None` — no project selected — stops all). Called by the frontend
/// on every project switch, including the one right after launch.
///
/// Runs on the blocking pool, never inline on the main thread: the swap is a
/// `project.toml` read plus an FSEvents teardown — `notify`'s `stop()` spin-
/// waits on the CFRunLoop and then joins its thread — plus a fresh `.git`
/// scan (`read_dir` of `.git/worktrees`, one stat per linked worktree). On a
/// busy or network-mounted repo that is hundreds of ms of UI-thread freeze
/// per project tab click.
#[tauri::command]
pub async fn project_set_active<R: Runtime>(
    app: AppHandle<R>,
    slug: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppHandleState>();
        git_watcher::set_active_project(&app, &state, slug.as_deref());
        // A project registered before setup scripts existed never went through
        // the check at registration. Opening it is the next-earliest moment —
        // well before its next worktree — and the check settles itself after
        // one run, so later switches cost a few file lookups.
        if let Some(slug) = slug.as_deref() {
            crate::commands::worktree_setup::maybe_start(&app, slug, None);
        }
        // Doppel gets to know the project in front of the user first.
        if let Some(doppel) = app.try_state::<DoppelService>() {
            doppel.set_active_project(slug.as_deref());
        }
    })
    .await
    .map_err(|e| format!("project_set_active join: {e}"))
}

/// §5.4 — list every registered project.
#[tauri::command]
pub fn project_list(
    state: tauri::State<'_, AppHandleState>,
) -> Result<Vec<ProjectListItem>, String> {
    let store = state
        .config_store
        .lock()
        .map_err(|e| format!("config_store lock: {e}"))?;
    let slugs = store
        .list_project_slugs()
        .map_err(|e| format!("list_project_slugs: {e}"))?;
    let mut out = Vec::with_capacity(slugs.len());
    for slug in slugs {
        match store.read_project(&slug) {
            Ok(Some(project)) => {
                let has_raum_toml = store
                    .read_raum_toml(&project.root_path)
                    .is_ok_and(|o| o.is_some());
                out.push(ProjectListItem::from_project(&project, has_raum_toml));
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(slug = %slug, error = %e, "project_list: skipping malformed project");
            }
        }
    }
    Ok(out)
}

/// Look up a registered project by filesystem path.
///
/// Backs the terminal-launch flow (`raum <dir>`): the frontend hands the
/// resolved absolute path here and we report whether it already maps to a
/// project so the UI can focus that tab instead of re-running the add-project
/// flow. Both the query path and each project's `root_path` are canonicalized
/// before comparison so symlinks / `..` / trailing slashes can't cause a false
/// miss. Returns `Ok(None)` when the path resolves to no registered project
/// (including when it cannot be canonicalized).
#[tauri::command]
pub fn project_find_by_path(
    state: tauri::State<'_, AppHandleState>,
    path: String,
) -> Result<Option<ProjectListItem>, String> {
    let Ok(target) = std::fs::canonicalize(&path) else {
        return Ok(None);
    };
    let store = state
        .config_store
        .lock()
        .map_err(|e| format!("config_store lock: {e}"))?;
    let slugs = store
        .list_project_slugs()
        .map_err(|e| format!("list_project_slugs: {e}"))?;
    for slug in slugs {
        let Ok(Some(project)) = store.read_project(&slug) else {
            continue;
        };
        if std::fs::canonicalize(&project.root_path).is_ok_and(|p| p == target) {
            let has_raum_toml = store
                .read_raum_toml(&project.root_path)
                .is_ok_and(|o| o.is_some());
            return Ok(Some(ProjectListItem::from_project(&project, has_raum_toml)));
        }
    }
    Ok(None)
}

/// §5.4 / §5.2 — partial update of the user-level `project.toml`. Only the
/// fields the UI supplies are overwritten. `.raum.toml` is never touched here.
///
/// When the color changes, a `project-color-changed` event is emitted on the
/// Tauri event bus so terminal panes can re-render their borders without
/// re-reading the full project list (§5.2).
#[tauri::command]
pub fn project_update<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppHandleState>,
    update: ProjectUpdate,
) -> Result<ProjectListItem, String> {
    let store = state
        .config_store
        .lock()
        .map_err(|e| format!("config_store lock: {e}"))?;
    let mut project = store
        .read_project(&update.slug)
        .map_err(|e| format!("read_project: {e}"))?
        .ok_or_else(|| format!("project not found: {}", update.slug))?;

    let previous_color = project.color.clone();
    let previous_sigil = resolve_sigil(&project.slug, project.sigil.as_deref());
    let previous_hidden = project.hidden;
    if let Some(name) = update.name {
        project.name = name;
    }
    if let Some(color) = update.color {
        project.color = color;
    }
    if let Some(raw) = update.sigil {
        // Empty string clears back to the derived value.
        if raw.is_empty() {
            project.sigil = None;
        } else if is_valid_sigil(&raw) {
            project.sigil = Some(raw);
        } else {
            return Err(format!("invalid sigil: {raw}"));
        }
    }
    if let Some(flag) = update.in_repo_settings {
        project.in_repo_settings = flag;
    }
    if let Some(flag) = update.hidden {
        project.hidden = flag;
    }
    if let Some(hydration) = update.hydration {
        project.hydration = hydration;
    }
    if let Some(mut worktree) = update.worktree {
        if update.preserve_post_create_hook {
            worktree.hooks.post_create = project.worktree.hooks.post_create.take();
        }
        // Snap pattern to canonical preset (or re-classify a stale strategy)
        // before persisting, so on-disk TOML stays self-consistent.
        worktree.normalize();
        project.worktree = worktree;
    }
    if let Some(agent_defaults) = update.agent_defaults {
        project.agent_defaults = agent_defaults;
    }

    store
        .write_project(&project)
        .map_err(|e| format!("write_project: {e}"))?;

    if project.color != previous_color {
        if let Err(e) = app.emit(
            "project-color-changed",
            serde_json::json!({
                "slug": project.slug,
                "color": project.color,
            }),
        ) {
            tracing::warn!(slug = %project.slug, error = %e, "project-color-changed emit failed");
        }
    }

    let new_sigil = resolve_sigil(&project.slug, project.sigil.as_deref());
    if new_sigil != previous_sigil {
        if let Err(e) = app.emit(
            "project-sigil-changed",
            serde_json::json!({
                "slug": project.slug,
                "sigil": new_sigil,
            }),
        ) {
            tracing::warn!(slug = %project.slug, error = %e, "project-sigil-changed emit failed");
        }
    }

    if project.hidden != previous_hidden {
        if let Err(e) = app.emit(
            "project-visibility-changed",
            serde_json::json!({
                "slug": project.slug,
                "hidden": project.hidden,
            }),
        ) {
            tracing::warn!(slug = %project.slug, error = %e, "project-visibility-changed emit failed");
        }
    }

    let has_raum_toml = store
        .read_raum_toml(&project.root_path)
        .is_ok_and(|o| o.is_some());
    Ok(ProjectListItem::from_project(&project, has_raum_toml))
}

/// Per-step labels emitted by [`project_remove`]. Same id contract as the
/// worktree commands — the FE step list keys off these.
const PROJECT_STEP_KILL: (&str, &str) = ("kill-terminals", "Stopping terminals");
const PROJECT_STEP_DELETE: (&str, &str) = ("delete-config", "Removing project from config");
const PROJECT_STEP_WATCHER: (&str, &str) = ("unregister-watcher", "Releasing git watcher");

/// §5.3 / §5.4 — remove a project. Folds the previously FE-driven
/// `terminal_kill` loop into a single async backend call so we can stream
/// per-session progress over a `Channel<ProgressEvent>` instead of round-
/// tripping through the FE per session.
#[tauri::command]
pub async fn project_remove<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppHandleState>,
    slug: String,
    on_progress: Channel<ProgressEvent>,
) -> Result<(), String> {
    // ---- Step 1: kill any terminals tagged with this project --------------
    let session_ids = sessions_for_project(&state, &slug);
    if session_ids.is_empty() {
        emit_step(
            &on_progress,
            PROJECT_STEP_KILL.0,
            PROJECT_STEP_KILL.1,
            StepStatus::Skipped,
        );
    } else {
        let label = format!(
            "Stopping {} terminal{}",
            session_ids.len(),
            if session_ids.len() == 1 { "" } else { "s" }
        );
        emit_step(
            &on_progress,
            PROJECT_STEP_KILL.0,
            &label,
            StepStatus::Running,
        );
        let total = session_ids.len() as u64;
        for (i, sid) in session_ids.iter().enumerate() {
            // Best-effort — orphaned tmux sessions are reaped on next launch.
            if let Err(e) = kill_session_inner(&app, &state, sid).await {
                tracing::warn!(session_id = %sid, error = %e, "project_remove: terminal kill failed");
            }
            emit_counter(&on_progress, PROJECT_STEP_KILL.0, (i + 1) as u64, total);
        }
        emit_step(
            &on_progress,
            PROJECT_STEP_KILL.0,
            &label,
            StepStatus::Completed,
        );
    }

    // ---- Step 2: drop project from on-disk config -------------------------
    emit_step(
        &on_progress,
        PROJECT_STEP_DELETE.0,
        PROJECT_STEP_DELETE.1,
        StepStatus::Running,
    );
    {
        let store = match state.config_store.lock() {
            Ok(s) => s,
            Err(e) => {
                let msg = format!("config_store lock: {e}");
                emit_step_detail(
                    &on_progress,
                    PROJECT_STEP_DELETE.0,
                    PROJECT_STEP_DELETE.1,
                    StepStatus::Failed,
                    msg.clone(),
                );
                emit_failed(&on_progress, msg.clone());
                return Err(msg);
            }
        };
        if let Err(e) = store.delete_project(&slug) {
            let msg = format!("delete_project: {e}");
            emit_step_detail(
                &on_progress,
                PROJECT_STEP_DELETE.0,
                PROJECT_STEP_DELETE.1,
                StepStatus::Failed,
                msg.clone(),
            );
            emit_failed(&on_progress, msg.clone());
            return Err(msg);
        }
    }
    emit_step(
        &on_progress,
        PROJECT_STEP_DELETE.0,
        PROJECT_STEP_DELETE.1,
        StepStatus::Completed,
    );

    // ---- Step 3: unregister the per-project git watcher -------------------
    emit_step(
        &on_progress,
        PROJECT_STEP_WATCHER.0,
        PROJECT_STEP_WATCHER.1,
        StepStatus::Running,
    );
    if let Ok(mut watchers) = state.git_watchers.lock() {
        watchers.remove(&slug);
    }
    emit_step(
        &on_progress,
        PROJECT_STEP_WATCHER.0,
        PROJECT_STEP_WATCHER.1,
        StepStatus::Completed,
    );

    emit_done(&on_progress);
    Ok(())
}

/// §5.4 — merged `project.toml` + `.raum.toml` view.
#[tauri::command]
pub fn project_config_effective(
    state: tauri::State<'_, AppHandleState>,
    slug: String,
) -> Result<Option<EffectiveProjectDto>, String> {
    let store = state
        .config_store
        .lock()
        .map_err(|e| format!("config_store lock: {e}"))?;
    let config = store
        .read_config()
        .map_err(|e| format!("read_config: {e}"))?;
    let Some(project) = store
        .read_project(&slug)
        .map_err(|e| format!("read_project: {e}"))?
    else {
        return Ok(None);
    };
    let repository = store
        .read_raum_toml(&project.root_path)
        .map_err(|e| format!("read_raum_toml: {e}"))?;
    let mut effective = merge_project_with_raum_toml(&project, repository.as_ref());
    // The worktree path is configured globally (Settings → Worktrees), so
    // surface the global path rather than the stale per-project value.
    effective
        .worktree
        .apply_global_path(&config.worktree_config);
    Ok(Some(EffectiveProjectDto::new(
        effective,
        repository.as_ref(),
    )))
}

// ---- gitignore tree ---------------------------------------------------------

/// One node in the gitignored-file tree returned to the hydration picker UI.
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct GitignoreNode {
    pub name: String,
    /// Project-root-relative path, always forward-slashed.
    pub path: String,
    pub is_dir: bool,
    /// Non-empty only for non-ignored directories that contain ignored
    /// descendants. Gitignored directories are leaf nodes — the whole subtree
    /// is treated as one hydration unit.
    pub children: Vec<GitignoreNode>,
}

pub(crate) use raum_hydration::is_noise_filename;

/// Insert a node at the correct position in the tree, creating intermediate
/// directory nodes as needed. `raw` is the full forward-slashed path; `is_dir`
/// refers to the leaf.
fn insert_node(
    children: &mut Vec<GitignoreNode>,
    components: &[&str],
    is_dir: bool,
    full_path: &str,
) {
    if components.is_empty() {
        return;
    }
    if components.len() == 1 {
        children.push(GitignoreNode {
            name: components[0].to_string(),
            path: full_path.to_string(),
            is_dir,
            children: vec![],
        });
        return;
    }
    // Intermediate directory — find or create it.
    let dir_name = components[0];
    let slash = full_path.find('/').unwrap_or(full_path.len());
    let dir_path = &full_path[..slash];
    let rest_path = &full_path[slash.saturating_add(1)..];

    if let Some(node) = children.iter_mut().find(|n| n.name == dir_name) {
        insert_node(&mut node.children, &components[1..], is_dir, rest_path);
    } else {
        let mut new_dir = GitignoreNode {
            name: dir_name.to_string(),
            path: dir_path.to_string(),
            is_dir: true,
            children: vec![],
        };
        insert_node(&mut new_dir.children, &components[1..], is_dir, rest_path);
        children.push(new_dir);
    }
}

/// Sort nodes in-place: directories first, then alphabetical within each group.
fn sort_nodes_recursive(nodes: &mut [GitignoreNode]) {
    nodes.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    for node in nodes.iter_mut() {
        sort_nodes_recursive(&mut node.children);
    }
}

/// Build a `GitignoreNode` tree from the flat, forward-slashed paths returned
/// by `git ls-files --others --ignored --exclude-standard --directory`.
///
/// Lines ending in `/` are gitignored directories (leaf nodes). Other lines
/// are individual gitignored files which may sit inside non-ignored
/// subdirectories (git shows their full relative path in that case).
fn build_tree_from_git_lines(lines: impl Iterator<Item = String>) -> Vec<GitignoreNode> {
    let mut roots: Vec<GitignoreNode> = Vec::new();

    for raw in lines {
        let raw = raw.trim().to_string();
        if raw.is_empty() {
            continue;
        }

        let is_dir = raw.ends_with('/');
        let path = raw.trim_end_matches('/').to_string();

        // Filter OS noise by checking every component.
        if path.split('/').any(is_noise_filename) {
            continue;
        }

        let components: Vec<&str> = path.split('/').collect();
        insert_node(&mut roots, &components, is_dir, &path);
    }

    sort_nodes_recursive(&mut roots);
    roots
}

/// Walk a project's root directory and return a tree of files/directories
/// that are covered by `.gitignore` rules. Uses `git ls-files` so the result
/// matches git's own resolution (global gitignore, `.git/info/exclude`, nested
/// `.gitignore` files). Used by the hydration picker.
#[tauri::command]
pub async fn project_list_gitignored(
    state: tauri::State<'_, AppHandleState>,
    slug: String,
) -> Result<Vec<GitignoreNode>, String> {
    // Scope the guard: `git ls-files` on a big monorepo takes hundreds of ms
    // and every other command that touches the config store would block on it.
    let root = {
        let store = state
            .config_store
            .lock()
            .map_err(|e| format!("config_store lock: {e}"))?;
        let project = store
            .read_project(&slug)
            .map_err(|e| format!("read_project: {e}"))?
            .ok_or_else(|| format!("project not found: {slug}"))?;
        project.root_path
    };
    if !root.is_dir() {
        return Err(format!(
            "project root is not a directory: {}",
            root.display()
        ));
    }

    tauri::async_runtime::spawn_blocking(move || {
        // The same listing the automatic hydration plan is built from: an
        // entirely-ignored subtree (e.g. `node_modules/`) is a single entry, so
        // the thousands of files inside it are never enumerated.
        let entries =
            raum_hydration::list_ignored(&root).map_err(|e| format!("list gitignored: {e}"))?;
        Ok(build_tree_from_git_lines(entries.into_iter().map(
            |(path, is_dir)| if is_dir { format!("{path}/") } else { path },
        )))
    })
    .await
    .map_err(|e| format!("project_list_gitignored join: {e}"))?
}

/// List the immediate children of a directory inside a project root. Used by
/// the hydration file-tree to lazily expand gitignored directories without
/// pre-loading their entire (potentially huge) subtree.
///
/// Returns `GitignoreNode` entries with empty `children` — further expansion
/// triggers another call. OS noise files are filtered.
#[tauri::command(async)]
pub fn project_list_dir(
    state: tauri::State<'_, AppHandleState>,
    slug: String,
    rel_path: String,
) -> Result<Vec<GitignoreNode>, String> {
    // Scope the guard: the read_dir + per-entry `is_dir` stat below is disk
    // work, and holding the store lock across it blocks every other command
    // that touches config.
    let root = {
        let store = state
            .config_store
            .lock()
            .map_err(|e| format!("config_store lock: {e}"))?;
        store
            .read_project(&slug)
            .map_err(|e| format!("read_project: {e}"))?
            .ok_or_else(|| format!("project not found: {slug}"))?
            .root_path
    };

    // Prevent path traversal. Note: a naive `join(..).starts_with(root)`
    // check passes `../x` (component-wise comparison, no normalization) —
    // use the strict resolver instead.
    let target = crate::commands::worktree::resolve_inside_root(&root, &rel_path)?;
    if !target.is_dir() {
        return Ok(vec![]);
    }

    let mut nodes: Vec<GitignoreNode> = std::fs::read_dir(&target)
        .map_err(|e| format!("read_dir: {e}"))?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if is_noise_filename(&name) {
                return None;
            }
            let is_dir = entry.path().is_dir();
            // Build a forward-slashed relative path from the project root.
            let rel = format!("{}/{}", rel_path.trim_end_matches('/'), name);
            Some(GitignoreNode {
                name,
                path: rel,
                is_dir,
                children: vec![],
            })
        })
        .collect();

    // Directories first, then files; both groups alphabetical.
    nodes.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn build_store(root: &std::path::Path) -> ConfigStore {
        let store = ConfigStore::new(root);
        store.ensure_layout().unwrap();
        store
    }

    #[test]
    fn project_list_item_from_project_reflects_flag() {
        let dir = tempdir().unwrap();
        let mut project = project_with_defaults("Acme", dir.path().to_path_buf());
        project.in_repo_settings = true;
        let item = ProjectListItem::from_project(&project, true);
        assert_eq!(item.name, "Acme");
        assert!(item.in_repo_settings);
        assert!(item.has_raum_toml);
        assert!(!item.hidden);

        project.hidden = true;
        let item = ProjectListItem::from_project(&project, true);
        assert!(item.hidden);
    }

    #[test]
    fn project_register_persists_defaults() {
        // Exercise the store plumbing directly (Tauri command bodies require a
        // live `AppHandle`, so we mirror the logic instead).
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = build_store(&dir.path().join("cfg"));

        let mut project = new_project("Acme", repo.clone());
        assert!(store.read_raum_toml(&repo).unwrap().is_none());
        project.in_repo_settings = false;

        store.write_project(&project).unwrap();
        let back = store.read_project(&project.slug).unwrap().unwrap();
        assert_eq!(back.name, "Acme");
        assert!(back.color.starts_with('#'));
        assert_eq!(back.root_path, repo);
    }

    #[test]
    fn registrations_never_reuse_the_slug_of_a_checkout_with_the_same_name() {
        let dir = tempdir().unwrap();
        let store = build_store(&dir.path().join("cfg"));
        let doppel = raum_core::doppel::DoppelStore::new(dir.path().join("doppel"));
        let old = new_project("Acme", dir.path().join("old/acme"));
        store.write_project(&old).unwrap();
        assert_eq!(
            registered_project(&store, &old.root_path).unwrap().slug,
            old.slug
        );
        assert!(registered_project(&store, &dir.path().join("new/acme")).is_none());
        store.delete_project(&old.slug).unwrap();

        let new = new_project("Acme", dir.path().join("new/acme"));
        store.write_project(&new).unwrap();
        // A job that finishes after removal still writes under the old identity.
        let old_ledger = raum_core::doppel::Ledger {
            paused: true,
            ..Default::default()
        };
        doppel.save_ledger(&old.slug, &old_ledger).unwrap();
        assert!(doppel.load_ledger(&old.slug).paused);
        assert!(!doppel.load_ledger(&new.slug).paused);
        assert!(new.slug.starts_with("acme-"));
        assert_ne!(new.slug, old.slug);
        assert_ne!(new_project("Acme", old.root_path).slug, old.slug);
    }

    #[test]
    fn register_flips_in_repo_when_raum_toml_present() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join(".raum.toml"),
            "[hydration]\ncopy = [\".env\"]\nsymlink = []\n",
        )
        .unwrap();
        let store = build_store(&dir.path().join("cfg"));

        let mut project = project_with_defaults("Acme", repo.clone());
        let has = store.read_raum_toml(&repo).unwrap().is_some();
        project.in_repo_settings = has;

        assert!(project.in_repo_settings);
        store.write_project(&project).unwrap();
        let back = store.read_project(&project.slug).unwrap().unwrap();
        assert!(back.in_repo_settings);
    }

    #[test]
    fn remove_deletes_project_dir() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = build_store(&dir.path().join("cfg"));

        let project = project_with_defaults("Acme", repo);
        store.write_project(&project).unwrap();
        assert!(store.read_project(&project.slug).unwrap().is_some());

        store.delete_project(&project.slug).unwrap();
        assert!(store.read_project(&project.slug).unwrap().is_none());
    }

    #[test]
    fn partial_update_only_touches_supplied_fields() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = build_store(&dir.path().join("cfg"));

        let project = project_with_defaults("Acme", repo);
        store.write_project(&project).unwrap();

        // Mimic `project_update` with only `color` set.
        let mut reloaded = store.read_project(&project.slug).unwrap().unwrap();
        reloaded.color = "#ff00ff".to_string();
        store.write_project(&reloaded).unwrap();

        let back = store.read_project(&project.slug).unwrap().unwrap();
        assert_eq!(back.color, "#ff00ff");
        assert_eq!(back.name, project.name);
    }

    #[test]
    fn partial_update_sets_hidden_without_touching_other_fields() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = build_store(&dir.path().join("cfg"));

        let project = project_with_defaults("Acme", repo);
        store.write_project(&project).unwrap();
        assert!(!store.read_project(&project.slug).unwrap().unwrap().hidden);

        // Mimic `project_update` with only `hidden` set.
        let mut reloaded = store.read_project(&project.slug).unwrap().unwrap();
        reloaded.hidden = true;
        store.write_project(&reloaded).unwrap();

        let back = store.read_project(&project.slug).unwrap().unwrap();
        assert!(back.hidden);
        assert_eq!(back.name, project.name);
        assert_eq!(back.color, project.color);
    }
}
