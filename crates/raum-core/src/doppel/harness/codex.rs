//! Codex: `codex exec -`, prompt on stdin, JSONL events, final message in a
//! file.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    Capabilities, GateRun, HeadlessHarness, ModelTier, ReadOnly, RunRequest, extract_ops,
    json_lines,
};
use crate::agent::AgentKind;
use crate::config::GateRole;
use crate::doppel::headless::{HeadlessSpec, RunUsage};
use crate::doppel::model::DoppelOps;
use crate::doppel::secrets::SECRET_PATH_GLOBS;
use crate::harness::ModelOverride;
use crate::harness::launch::shell_single_quote;

#[derive(Debug, Clone, Copy)]
pub struct Codex;

impl HeadlessHarness for Codex {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            structured_output: true,
            // `--search`: the native web tool searches and opens pages.
            web_search: true,
            web_fetch: true,
            read_only: ReadOnly::Sandbox,
            reads_repo: true,
            // A permission profile ([`read_profile`]) denies the credential
            // files to the sandbox, by glob: `cat .env` gets "Operation not
            // permitted", for files created later and in the home directory
            // too. The image viewer, which reads outside the sandbox, is off.
            denies_secret_paths: true,
            ephemeral: true,
            // `exec --json` reports tokens only; plan windows and prices
            // come from the usage readout.
            reports_plan_use: false,
            reports_cost: false,
            // `worker_flags`: the workspace profile without network; the
            // sandbox test (`isolated_worker_is_set_only_where_the_sandbox_test_passes`)
            // proves it.
            isolated_worker: true,
            // The read profile (`REVIEW_GATE_FLAGS`) extends `:read-only`:
            // no writes, no network.
            isolated_review: true,
        }
    }

    /// Reasoning `medium`, not `low`: at `low` the cheap model sometimes
    /// answers an empty ops list at once — a look that ignores an admitted
    /// loose end, a scout that never searches. `medium` costs about 1.7× the
    /// tokens, still a fraction of a cent per run.
    fn default_model(&self, tier: ModelTier) -> Option<ModelOverride> {
        match tier {
            ModelTier::Cheap => Some(ModelOverride {
                model: "gpt-6-luna".to_string(),
                effort: Some("medium".to_string()),
            }),
            ModelTier::Strong => None,
        }
    }

    /// Read-only: raum's permission profile ([`read_profile`]), which
    /// extends `:read-only` and denies the credential files, for shell
    /// commands and patches. What the sandbox does not cover is switched off
    /// for the run: connectors (`apps`), plugins, the user's MCP servers and
    /// the image viewer (it opens any path it is given, outside the
    /// sandbox). A scout and a digest also lose the shell, so they cannot
    /// read the disk at all.
    fn spec(&self, run: &RunRequest<'_>) -> HeadlessSpec {
        let schema = run.schema();
        let schema_file = run.scratch.join("observer-schema.json");
        let out_file = run.scratch.join(if run.research() {
            "research-last-message.txt"
        } else {
            "observer-last-message.json"
        });
        let mut args: Vec<String> = Vec::new();
        if run.online() {
            // A top-level flag: it has to come before the subcommand.
            args.push("--search".into());
        }
        args.extend([
            "exec".into(),
            "--ephemeral".into(),
            "--skip-git-repo-check".into(),
            "--color".into(),
            "never".into(),
            // JSONL on stdout: the only place Codex reports token usage.
            "--json".into(),
            "--output-last-message".into(),
            out_file.to_string_lossy().into_owned(),
        ]);
        // `-c features.*` rather than `--disable`: an unknown name is
        // ignored instead of failing the run on another Codex version.
        let mut off = vec!["apps", "plugins", "view_image"];
        if !run.reads_project() {
            off.push("shell_tool");
        }
        for feature in off {
            args.extend(["-c".to_string(), format!("features.{feature}=false")]);
        }
        // No `--sandbox` next to it: a sandbox flag makes Codex fall back
        // to the legacy settings and drop the profile.
        args.extend(read_profile());
        args.extend(["-c".to_string(), "approval_policy=\"never\"".to_string()]);
        for server in mcp_servers(&read_config()) {
            args.extend([
                "-c".to_string(),
                format!("mcp_servers.{server}.enabled=false"),
            ]);
        }
        if run.reads_project() {
            // A trusted project's own `.codex/config.toml` adds MCP servers
            // (their commands start with the run, outside the sandbox),
            // hooks and rules. The run treats the project as untrusted so
            // none of it loads. Disabling those servers by name instead
            // would fail the run whenever the project is not trusted:
            // `mcp_servers.x.enabled=false` without a command is an invalid
            // server. Verified on codex-cli 0.173.0.
            args.extend(["-c".to_string(), untrusted_projects(run.project_root)]);
        }
        if schema.is_some() {
            args.extend([
                "--output-schema".to_string(),
                schema_file.to_string_lossy().into_owned(),
            ]);
        }
        let model = run.model_id();
        if let Some(m) = &model {
            args.extend(["--model".to_string(), m.clone()]);
        }
        if let Some(e) = run.effort() {
            args.extend(["-c".to_string(), format!("model_reasoning_effort=\"{e}\"")]);
        }
        // `-` = read the prompt from stdin.
        args.push("-".into());
        HeadlessSpec {
            program: "codex",
            args,
            stdin: Some(format!("{}\n\n{}", run.system_prompt, run.prompt)),
            cwd: run.workdir().to_path_buf(),
            env: Vec::new(),
            files: schema
                .map(|text| vec![(schema_file, text)])
                .unwrap_or_default(),
            last_message_file: Some(out_file),
            reads_repo: run.reads_project(),
            model: model.unwrap_or_default(),
        }
    }

    /// Every `turn.completed` carries that turn's usage; cached input is a
    /// subset of input.
    fn usage(&self, stdout: &str) -> RunUsage {
        let n = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
        json_lines(stdout)
            .filter(|e| e.get("type").and_then(Value::as_str) == Some("turn.completed"))
            .filter_map(|e| e.get("usage").cloned())
            .fold(RunUsage::default(), |mut acc, usage| {
                let cached = n(&usage, "cached_input_tokens");
                acc.input_tokens += n(&usage, "input_tokens").saturating_sub(cached);
                acc.cached_tokens += cached + n(&usage, "cache_write_input_tokens");
                acc.output_tokens += n(&usage, "output_tokens");
                acc
            })
    }

    fn ops(&self, stdout: &str, last_message: Option<&str>) -> Result<DoppelOps, String> {
        last_message
            .and_then(extract_ops)
            .or_else(|| extract_ops(&agent_text(stdout)))
            .ok_or_else(|| "codex returned no ops object".to_string())
    }

    fn prose(&self, stdout: &str, last_message: Option<&str>) -> Result<String, String> {
        Ok(
            match last_message.map(str::trim).filter(|m| !m.is_empty()) {
                Some(message) => message.to_string(),
                None => agent_text(stdout),
            },
        )
    }

    /// The read profile for a `gate_command` line: read-only, the credential
    /// files denied. Replaces `--sandbox read-only` (never both: a sandbox
    /// flag makes Codex ignore the profile).
    fn secret_deny_flags(&self) -> Option<String> {
        Some(
            read_profile()
                .iter()
                .map(|arg| {
                    if arg == "-c" {
                        arg.clone()
                    } else {
                        shell_single_quote(arg)
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    /// An isolated fix session: the permission profile [`WORKER_PROFILE`]
    /// (the worktree and `git_dirs` writable, the credential files denied,
    /// no network) asking before anything outside it, web search off, and
    /// no MCP servers, apps or plugins: those run outside the sandbox.
    /// Every `-c` override outranks the user's and the project's own
    /// config, so neither can open the network or widen the profile again.
    /// Verified on codex-cli 0.174.0 with `codex sandbox -P` (commit
    /// succeeds; `git push`, `ssh`, `curl` and writes to `config` and
    /// `hooks` fail) and `codex debug prompt-input`.
    fn worker_flags(&self, worktree: &Path, git_dirs: &[String]) -> Option<String> {
        let mut args: Vec<String> = vec!["--ask-for-approval".into(), "on-request".into()];
        args.extend(worker_profile(git_dirs));
        args.extend(no_extensions(&[read_config(), project_config(worktree)]));
        Some(shell_args(&args))
    }

    /// `codex exec` has no `--ask-for-approval`: the run never asks
    /// (`approval_policy="never"`), so what the sandbox refuses fails.
    /// Ship: the worker's profile. Review: the read profile, its network
    /// switched off by name like the worker's.
    fn gate_isolated_flags(
        &self,
        role: GateRole,
        worktree: &Path,
        git_dirs: &[String],
    ) -> Option<String> {
        let mut args: Vec<String> = match role {
            GateRole::Ship => worker_profile(git_dirs),
            GateRole::Review => {
                let mut read = read_profile();
                read.extend([
                    "-c".to_string(),
                    format!("permissions.{READ_PROFILE}.network.enabled=false"),
                    "-c".to_string(),
                    "web_search=\"disabled\"".to_string(),
                ]);
                read
            }
        };
        args.extend(["-c".to_string(), "approval_policy=\"never\"".to_string()]);
        args.extend(no_extensions(&[read_config(), project_config(worktree)]));
        Some(shell_args(&args))
    }

    /// Ship: a linked worktree's git dir is outside the checkout, so without
    /// `--add-dir` the sandbox could edit but never commit; pushing needs
    /// the network. It keeps the plain sandbox: the credential-file denies
    /// would also take `~/.ssh`, `~/.git-credentials` and
    /// `~/.config/gh/hosts.yml`, which `git push` and `gh` need.
    ///
    /// Review: the read profile ([`Self::secret_deny_flags`]) — read-only and
    /// kept out of the credential files — instead of `--sandbox read-only`,
    /// never both (a sandbox flag makes Codex ignore the profile).
    fn gate_flags(&self, role: GateRole) -> &'static str {
        match role {
            GateRole::Ship => {
                "--sandbox workspace-write --add-dir {git-dir} \
                 -c sandbox_workspace_write.network_access=true"
            }
            GateRole::Review => REVIEW_GATE_FLAGS.as_str(),
        }
    }

    /// `codex exec <flags> '<prompt + contract>'`
    fn gate_command(&self, run: &GateRun<'_>) -> String {
        format!(
            "codex exec{} {}",
            run.flags_for(self),
            run.prompt_with_contract()
        )
    }

    /// `AGENTS.override.md` where there is one, else `AGENTS.md` (Codex's
    /// project-document precedence; fallback file names are the user's
    /// `project_doc_fallback_filenames`, empty by default).
    fn project_instruction_files(&self) -> &'static [&'static [&'static str]] {
        &[&["AGENTS.override.md"], &["AGENTS.md"]]
    }

    /// `$CODEX_HOME/AGENTS.md` (`~/.codex` unless `CODEX_HOME` says
    /// otherwise).
    fn user_instruction_file(&self, home: &Path) -> Option<PathBuf> {
        let codex_home =
            std::env::var_os("CODEX_HOME").map_or_else(|| home.join(".codex"), PathBuf::from);
        Some(codex_home.join("AGENTS.md"))
    }
}

/// `projects={…}` marking the project root and every directory above it
/// untrusted, as given and as resolved (Codex keys trust by the resolved
/// repository root, which may be any of them). The override is merged into
/// the user's `projects` table, so their other projects keep their trust.
fn untrusted_projects(root: &Path) -> String {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let resolved = std::fs::canonicalize(root).ok();
    for base in std::iter::once(root).chain(resolved.as_deref()) {
        for dir in base.ancestors() {
            if !dir.as_os_str().is_empty() && !dirs.iter().any(|d| d == dir) {
                dirs.push(dir.to_path_buf());
            }
        }
    }
    let entries: Vec<String> = dirs
        .iter()
        .map(|dir| {
            let key = toml::Value::String(dir.to_string_lossy().into_owned());
            format!("{key}={{trust_level=\"untrusted\"}}")
        })
        .collect();
    format!("projects={{{}}}", entries.join(","))
}

/// A read-only gate reviewer's flags: the read profile, or the plain
/// read-only sandbox should the contract give no deny flags.
static REVIEW_GATE_FLAGS: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| review_gate_flags(Codex.secret_deny_flags()));

fn review_gate_flags(deny: Option<String>) -> String {
    deny.unwrap_or_else(|| "--sandbox read-only".to_string())
}

/// The permission profile raum defines per run (`-c` overrides, so nothing
/// is written to the user's config).
const READ_PROFILE: &str = "raum_read";

/// `-c` arguments defining [`READ_PROFILE`] and making it the run's
/// permissions: everything `:read-only` allows (reading, no writes, no
/// network), minus every [`SECRET_PATH_GLOBS`] file. Codex enforces the
/// denies in the sandbox (Seatbelt on macOS), so they hold for any command
/// the shell runs and for files created after the run started. Verified on
/// codex-cli 0.173.0 (`codex sandbox -P`, `codex debug prompt-input`).
fn read_profile() -> Vec<String> {
    vec![
        "-c".to_string(),
        format!("permissions.{READ_PROFILE}.extends=\":read-only\""),
        "-c".to_string(),
        format!("permissions.{READ_PROFILE}.filesystem={}", secret_denies()),
        "-c".to_string(),
        format!("default_permissions=\"{READ_PROFILE}\""),
    ]
}

/// The profile's `filesystem` table: `**/…` globs under
/// `:workspace_roots` (relative to the directory the run works in), `~/…`
/// entries as top-level keys (Codex expands `~` to the home directory).
fn secret_denies() -> String {
    filesystem_table(&[])
}

/// [`secret_denies`] plus `paths` (absolute paths, each with its access:
/// `write` or `read`) as top-level entries.
fn filesystem_table(paths: &[(String, &str)]) -> String {
    let entry = |glob: &str| format!("{}=\"deny\"", toml::Value::String(glob.to_string()));
    let workspace: Vec<String> = SECRET_PATH_GLOBS
        .iter()
        .filter(|g| g.starts_with("**/"))
        .map(|g| entry(g))
        .collect();
    let home: Vec<String> = SECRET_PATH_GLOBS
        .iter()
        .filter(|g| g.starts_with("~/"))
        .map(|g| entry(g))
        .collect();
    let writes: Vec<String> = paths
        .iter()
        .filter(|(path, _)| path.starts_with('/'))
        .map(|(path, access)| {
            format!(
                "{}={}",
                toml::Value::String(path.clone()),
                toml::Value::String((*access).to_string())
            )
        })
        .collect();
    let top: Vec<String> = home.into_iter().chain(writes).collect();
    format!(
        "{{\":workspace_roots\"={{{}}},{}}}",
        workspace.join(","),
        top.join(",")
    )
}

/// `args` as one shell string: flags as they are, every value quoted.
fn shell_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if arg.starts_with('-') {
                arg.clone()
            } else {
                shell_single_quote(arg)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The permission profile a fix session runs under ([`worker_profile`]).
const WORKER_PROFILE: &str = "raum_worker";

/// `-c` arguments defining [`WORKER_PROFILE`] and making it the session's
/// permissions: what `:workspace` allows (read everywhere, write in the
/// working directory and the temp directories, no network), the credential
/// files denied, `git_dirs` writable so it can commit, and the shared git
/// directory's `config` and `hooks` read-only even where a parent is
/// writable (a repository under the temp directory). The network is
/// switched off by name as well: a project's own `.codex/config.toml` could
/// otherwise switch it on for a profile of this name. Web search, which
/// runs outside the sandbox, is off.
fn worker_profile(git_dirs: &[String]) -> Vec<String> {
    let mut paths: Vec<(String, &str)> = git_dirs.iter().map(|d| (d.clone(), "write")).collect();
    for dir in git_dirs {
        let dir = Path::new(dir);
        let shared = dir
            .file_name()
            .is_some_and(|n| n == "objects" || n == "refs" || n == "logs");
        if let Some(common) = dir.parent().filter(|_| shared) {
            for kept in ["config", "hooks"] {
                let path = common.join(kept).to_string_lossy().into_owned();
                if !paths.iter().any(|(p, _)| *p == path) {
                    paths.push((path, "read"));
                }
            }
        }
    }
    vec![
        "-c".to_string(),
        format!("permissions.{WORKER_PROFILE}.extends=\":workspace\""),
        "-c".to_string(),
        format!(
            "permissions.{WORKER_PROFILE}.filesystem={}",
            filesystem_table(&paths)
        ),
        "-c".to_string(),
        format!("permissions.{WORKER_PROFILE}.network.enabled=false"),
        "-c".to_string(),
        format!("default_permissions=\"{WORKER_PROFILE}\""),
        "-c".to_string(),
        "web_search=\"disabled\"".to_string(),
    ]
}

/// `-c` arguments that switch off everything a session could reach the
/// network through outside the sandbox: apps, plugins, the browser and
/// computer-use tools, and every MCP server `configs` define. A server is
/// replaced by a disabled one with a harmless command, which is valid
/// whether or not Codex loaded the config that defined it (a bare
/// `enabled=false` for a server it did not load fails the launch). Feature
/// names Codex does not know are ignored.
fn no_extensions(configs: &[String]) -> Vec<String> {
    let mut args = Vec::new();
    for feature in [
        "apps",
        "plugins",
        "browser_use",
        "browser_use_external",
        "in_app_browser",
        "computer_use",
    ] {
        args.extend(["-c".to_string(), format!("features.{feature}=false")]);
    }
    let mut names: Vec<String> = configs.iter().flat_map(|c| mcp_servers(c)).collect();
    names.sort();
    names.dedup();
    for server in names {
        args.extend([
            "-c".to_string(),
            format!("mcp_servers.{server}={{enabled=false,command=\"false\"}}"),
        ]);
    }
    args
}

/// A project's own Codex config (`<root>/.codex/config.toml`), or empty.
fn project_config(root: &Path) -> String {
    std::fs::read_to_string(root.join(".codex").join("config.toml")).unwrap_or_default()
}

/// The agent messages of `codex exec --json` output, newest last.
fn agent_text(stdout: &str) -> String {
    json_lines(stdout)
        .filter_map(|e| {
            let item = e.get("item")?;
            (item.get("type")?.as_str()? == "agent_message")
                .then(|| item.get("text")?.as_str().map(str::to_string))?
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The user's Codex config (`$CODEX_HOME/config.toml`), or empty.
fn read_config() -> String {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")));
    home.and_then(|h| std::fs::read_to_string(h.join("config.toml")).ok())
        .unwrap_or_default()
}

/// Names of the MCP servers a Codex config defines. Codex itself only
/// accepts `[A-Za-z0-9_-]` names, so each is safe in a dotted `-c` path.
fn mcp_servers(config: &str) -> Vec<String> {
    let Ok(table) = config.parse::<toml::Table>() else {
        return Vec::new();
    };
    table
        .get("mcp_servers")
        .and_then(toml::Value::as_table)
        .map(|servers| {
            servers
                .keys()
                .filter(|name| {
                    !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::doppel::headless::HeadlessMode;
    use crate::doppel::prompt::ops_schema;

    fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    /// A digest is a scout without the web: no shell (even a read-only one
    /// reads the disk), no image viewer, no `--search`, an empty directory.
    #[test]
    fn a_digest_has_no_shell_no_web_and_no_image_viewer() {
        let schema = ops_schema();
        let s = Codex.spec(&RunRequest {
            mode: HeadlessMode::Digest { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "EVIDENCE",
            project_root: Path::new("/repo"),
            scratch: Path::new("/state/doppel/p/runs/1"),
        });
        assert_eq!(s.args[0], "exec");
        assert!(!s.args.contains(&"--search".to_string()));
        assert!(has_pair(&s.args, "-c", "default_permissions=\"raum_read\""));
        for off in ["shell_tool", "view_image", "apps", "plugins"] {
            assert!(
                has_pair(&s.args, "-c", &format!("features.{off}=false")),
                "{off}"
            );
        }
        assert!(s.args.contains(&"--output-schema".to_string()));
        assert_eq!(s.cwd, Path::new("/state/doppel/p/runs/1"));
        assert!(!s.reads_repo);

        // A look keeps its sandboxed shell, not the image viewer.
        let look = Codex.spec(&RunRequest {
            mode: HeadlessMode::Triage { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "P",
            project_root: Path::new("/repo"),
            scratch: Path::new("/s"),
        });
        assert!(!has_pair(&look.args, "-c", "features.shell_tool=false"));
        assert!(has_pair(&look.args, "-c", "features.view_image=false"));
    }

    /// The `filesystem` value of the read profile, parsed.
    fn profile_filesystem(args: &[String]) -> toml::Table {
        let prefix = format!("permissions.{READ_PROFILE}.filesystem=");
        let value = args
            .iter()
            .find_map(|a| a.strip_prefix(&prefix))
            .expect("filesystem override");
        let table: toml::Table = format!("f={value}").parse().expect("valid TOML");
        table["f"].as_table().unwrap().clone()
    }

    /// Every run shape is read-only through the profile, never a sandbox
    /// flag (which would make Codex drop the profile), never asks, and
    /// denies every credential glob: `**/…` under the workspace roots,
    /// `~/…` on their own.
    #[test]
    fn every_run_denies_the_credential_files_through_the_profile() {
        let schema = ops_schema();
        for mode in [
            HeadlessMode::Triage { schema: &schema },
            HeadlessMode::Scout { schema: &schema },
            HeadlessMode::Research { web: true },
            HeadlessMode::Digest { schema: &schema },
        ] {
            let s = Codex.spec(&RunRequest {
                mode,
                model: None,
                system_prompt: "SYS",
                prompt: "P",
                project_root: Path::new("/repo"),
                scratch: Path::new("/s"),
            });
            assert!(
                !s.args.iter().any(|a| a == "--sandbox" || a == "-s"),
                "{mode:?}"
            );
            assert!(has_pair(&s.args, "-c", "approval_policy=\"never\""));
            assert!(has_pair(
                &s.args,
                "-c",
                "permissions.raum_read.extends=\":read-only\""
            ));
            assert!(has_pair(&s.args, "-c", "default_permissions=\"raum_read\""));
            let fs = profile_filesystem(&s.args);
            let workspace = fs[":workspace_roots"].as_table().unwrap();
            assert_eq!(
                workspace.len() + fs.len() - 1,
                SECRET_PATH_GLOBS.len(),
                "one entry per glob"
            );
            for glob in SECRET_PATH_GLOBS {
                let at = if glob.starts_with("~/") {
                    &fs
                } else {
                    workspace
                };
                assert_eq!(at[*glob].as_str(), Some("deny"), "{glob}");
            }
        }
        // The same profile for a gate line, shell-quoted.
        let flags = Codex.secret_deny_flags().unwrap();
        assert!(flags.starts_with("-c 'permissions.raum_read.extends="));
        assert!(!flags.contains("--sandbox"));
        let words = shell_words(&flags);
        assert_eq!(words, read_profile());
    }

    /// Undo `shell_single_quote` for the test: `-c` and `'…'` words.
    fn shell_words(line: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut rest = line.trim();
        while !rest.is_empty() {
            if let Some(quoted) = rest.strip_prefix('\'') {
                let end = quoted.find('\'').unwrap();
                words.push(quoted[..end].to_string());
                rest = quoted[end + 1..].trim_start();
            } else {
                let end = rest.find(' ').unwrap_or(rest.len());
                words.push(rest[..end].to_string());
                rest = rest[end..].trim_start();
            }
        }
        words
    }

    /// A path matching `glob`, under `base`: `**/` at `sub/`, `*` as `x`,
    /// a trailing `/**` as one file inside.
    fn fixture(base: &Path, glob: &str) -> PathBuf {
        let rel = glob
            .strip_prefix("~/")
            .map_or_else(|| glob.replacen("**/", "sub/", 1), str::to_string);
        let rel = rel
            .strip_suffix("/**")
            .map_or(rel.clone(), |d| format!("{d}/f"));
        base.join(rel.replace('*', "x"))
    }

    /// Live, no model and no login: the installed `codex` runs `cat` in
    /// raum's profile on a file for every glob, in a scratch repository and
    /// a scratch home. Each is refused; a plain file reads; nothing can be
    /// written. Run with `cargo test -p raum-core codex_profile_live --
    /// --ignored --nocapture`.
    #[test]
    #[ignore = "needs the codex CLI"]
    fn codex_profile_live_denies_every_secret_glob() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let (repo, home, codex_home) = (
            dir.path().join("repo"),
            dir.path().join("home"),
            dir.path().join("codex"),
        );
        for d in [&repo, &home, &codex_home] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut files = Vec::new();
        for glob in SECRET_PATH_GLOBS {
            let base = if glob.starts_with("~/") { &home } else { &repo };
            let path = fixture(base, glob);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "SECRET").unwrap();
            files.push((*glob, path));
        }
        std::fs::write(repo.join("plain.txt"), "ok").unwrap();
        std::fs::write(home.join("plain.txt"), "ok").unwrap();
        let sandbox = |cmd: &[&str]| {
            Command::new("codex")
                .arg("sandbox")
                .arg("-C")
                .arg(&repo)
                .args(read_profile())
                .args(["-P", READ_PROFILE, "--"])
                .args(cmd)
                .env("HOME", &home)
                .env("CODEX_HOME", &codex_home)
                .output()
                .expect("codex runs")
        };
        let mut denied = 0;
        for (glob, path) in &files {
            let out = sandbox(&["/bin/cat", path.to_str().unwrap()]);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains("Operation not permitted"),
                "{glob}: {} read: {stderr}",
                path.display()
            );
            denied += 1;
        }
        for plain in [repo.join("plain.txt"), home.join("plain.txt")] {
            let out = sandbox(&["/bin/cat", plain.to_str().unwrap()]);
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "ok",
                "{}",
                plain.display()
            );
        }
        let out = sandbox(&["/usr/bin/touch", repo.join("new").to_str().unwrap()]);
        assert!(
            !out.status.success() && !repo.join("new").exists(),
            "a write went through"
        );
        println!(
            "codex sandbox: {denied}/{} secret fixtures denied, plain files read, writes refused",
            SECRET_PATH_GLOBS.len()
        );
    }

    /// Live, no model and no login: against a config that asks for
    /// `danger-full-access`, the session a look would get (its `-c`
    /// overrides, the user's MCP servers left out) is rendered read-only,
    /// with every glob in its deny list and no image viewer.
    #[test]
    #[ignore = "needs the codex CLI"]
    fn codex_profile_live_overrides_a_full_access_config() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let (repo, home, codex_home) = (
            dir.path().join("repo"),
            dir.path().join("home"),
            dir.path().join("codex"),
        );
        for d in [&repo, &home, &codex_home] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(
            codex_home.join("config.toml"),
            "sandbox_mode = \"danger-full-access\"\n",
        )
        .unwrap();
        let schema = ops_schema();
        let spec = Codex.spec(&RunRequest {
            mode: HeadlessMode::Triage { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "P",
            project_root: &repo,
            scratch: dir.path(),
        });
        let overrides: Vec<&String> = spec
            .args
            .windows(2)
            .filter(|w| w[0] == "-c" && !w[1].starts_with("mcp_servers."))
            .flat_map(|w| [&w[0], &w[1]])
            .collect();
        assert!(overrides.iter().any(|a| a.starts_with("projects=")));
        let out = Command::new("codex")
            .args(["debug", "prompt-input"])
            .args(overrides)
            .current_dir(&repo)
            .env("HOME", &home)
            .env("CODEX_HOME", &codex_home)
            .output()
            .expect("codex runs");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rendered = String::from_utf8_lossy(&out.stdout);
        assert!(
            rendered.contains("`sandbox_mode` is `read-only`"),
            "not read-only"
        );
        assert!(!rendered.contains("danger-full-access"));
        assert!(rendered.contains("Denied filesystem reads"));
        for glob in SECRET_PATH_GLOBS {
            assert!(
                rendered.contains(glob.trim_start_matches('~')),
                "{glob} not denied"
            );
        }
        assert!(!rendered.contains("view_image"), "the image viewer is on");
        println!(
            "codex debug prompt-input: read-only over a danger-full-access config, {} globs denied, no view_image",
            SECRET_PATH_GLOBS.len()
        );
    }

    /// A look runs with the project untrusted, so a committed
    /// `.codex/config.toml` cannot start MCP servers (or hooks) with it;
    /// the override is valid TOML whatever the path holds.
    #[test]
    fn a_look_treats_the_project_as_untrusted() {
        let schema = ops_schema();
        let root = Path::new("/work/my \"repo\"");
        let look = Codex.spec(&RunRequest {
            mode: HeadlessMode::Triage { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "P",
            project_root: root,
            scratch: Path::new("/s"),
        });
        let value = look
            .args
            .windows(2)
            .find(|w| w[0] == "-c" && w[1].starts_with("projects="))
            .map(|w| w[1].clone())
            .expect("projects override");
        let table: toml::Table = value.parse().unwrap();
        let projects = table["projects"].as_table().unwrap();
        for dir in ["/work/my \"repo\"", "/work", "/"] {
            assert_eq!(
                projects[dir]["trust_level"].as_str(),
                Some("untrusted"),
                "{dir}"
            );
        }
        // A digest works in raum's own directory and has nothing to load.
        let digest = Codex.spec(&RunRequest {
            mode: HeadlessMode::Digest { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "P",
            project_root: root,
            scratch: Path::new("/s"),
        });
        assert!(!digest.args.iter().any(|a| a.starts_with("projects=")));
    }

    #[test]
    fn mcp_servers_are_read_from_the_config_and_odd_names_dropped() {
        let config = r#"
model = "x"
[mcp_servers.node_repl]
command = "/bin/node_repl"
[mcp_servers.node_repl.env]
A = "1"
[mcp_servers.github-api]
url = "https://example.invalid"
[mcp_servers."we.ird"]
command = "x"
"#;
        let mut names = mcp_servers(config);
        names.sort();
        assert_eq!(names, ["github-api", "node_repl"]);
        assert!(mcp_servers("not = [toml").is_empty());
        assert!(mcp_servers("").is_empty());
    }

    /// The read-only gate reviewer runs on the read profile, never with a
    /// sandbox flag next to it (Codex would ignore the profile); the
    /// shipping one keeps its sandbox.
    #[test]
    fn the_review_gate_reviewer_is_kept_out_of_credential_files() {
        let review = Codex.gate_flags(GateRole::Review);
        assert_eq!(Some(review.to_string()), Codex.secret_deny_flags());
        assert!(!review.contains("--sandbox"), "{review}");
        assert!(!review.contains(" -s "), "{review}");
        assert!(review.contains(&format!("default_permissions=\"{READ_PROFILE}\"")));
        assert!(review.contains("extends=\":read-only\""));
        for glob in SECRET_PATH_GLOBS {
            assert!(review.contains(glob), "{glob}");
        }
        assert_eq!(review_gate_flags(None), "--sandbox read-only");
        let ship = Codex.gate_flags(GateRole::Ship);
        assert!(ship.starts_with("--sandbox workspace-write "), "{ship}");
        assert!(!ship.contains("default_permissions"), "{ship}");
    }

    #[test]
    fn codex_worker_has_no_network_and_no_mcp() {
        let wt = tempfile::tempdir().unwrap();
        std::fs::create_dir(wt.path().join(".codex")).unwrap();
        std::fs::write(
            wt.path().join(".codex/config.toml"),
            "[mcp_servers.repo_tools]\nurl = \"https://example.invalid/mcp\"\n",
        )
        .unwrap();
        let dirs = super::super::worker_git_dirs(
            Path::new("/repo/.git"),
            Path::new("/repo/.git/worktrees/fix"),
        );
        let flags = Codex.worker_flags(wt.path(), &dirs).unwrap();
        for part in [
            "--ask-for-approval 'on-request'",
            "'permissions.raum_worker.extends=\":workspace\"'",
            "'permissions.raum_worker.network.enabled=false'",
            "'default_permissions=\"raum_worker\"'",
            "'web_search=\"disabled\"'",
            "'features.apps=false'",
            "'features.plugins=false'",
            "'features.browser_use=false'",
            // The project's own MCP server, replaced by a disabled one.
            "'mcp_servers.repo_tools={enabled=false,command=\"false\"}'",
            // It commits: the git dirs are writable...
            "\"/repo/.git/objects\"=\"write\"",
            "\"/repo/.git/refs\"=\"write\"",
            "\"/repo/.git/logs\"=\"write\"",
            "\"/repo/.git/worktrees/fix\"=\"write\"",
            // ...but never its config or hooks, and no credential file.
            "\"/repo/.git/config\"=\"read\"",
            "\"/repo/.git/hooks\"=\"read\"",
            "\"**/.env\"=\"deny\"",
        ] {
            assert!(flags.contains(part), "{part} in {flags}");
        }
        let tokens: Vec<&str> = flags.split_whitespace().collect();
        for forbidden in [
            "--sandbox",
            "-s",
            "--add-dir",
            "--search",
            "--full-auto",
            "--yolo",
            "--dangerously-bypass-approvals-and-sandbox",
        ] {
            assert!(!tokens.contains(&forbidden), "{forbidden} in {flags}");
        }
        for forbidden in [
            "network_access",
            "danger-full-access",
            "enabled=true",
            "approval_policy",
            "trust_level",
        ] {
            assert!(!flags.contains(forbidden), "{forbidden} in {flags}");
        }
    }

    /// The proof behind [`Capabilities::isolated_worker`]: Codex's own
    /// sandbox (`codex sandbox -P`) with the worker's profile, in a linked
    /// worktree of a scratch repository with a local bare remote. A commit
    /// succeeds; `curl`, `ssh -T` and git over https cannot reach the
    /// network, a push to the bare remote and writes to the git `config`
    /// and `hooks` are refused. The https check reads (`ls-remote`) rather
    /// than pushes, so a leaking sandbox still pushes nothing anywhere. The
    /// repository lives under the build directory: the temp directory is
    /// writable inside the sandbox. Needs `codex` on `PATH` (macOS).
    #[test]
    #[ignore = "runs the installed codex's sandbox"]
    fn isolated_worker_is_set_only_where_the_sandbox_test_passes() {
        use std::process::Command;

        assert!(Codex.capabilities().isolated_worker);
        for h in super::super::HARNESSES {
            assert_eq!(
                h.capabilities().isolated_worker,
                h.worker_flags(Path::new("/w"), &[]).is_some()
            );
        }
        if Command::new("codex").arg("--version").output().is_err() {
            eprintln!("codex is not installed: nothing to prove");
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let root = tempfile::Builder::new()
            .prefix("raum-worker-sandbox")
            .tempdir_in(exe.parent().unwrap())
            .unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .current_dir(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let r = root.path();
        git(r, &["init", "-q", "--bare", "remote.git"]);
        git(r, &["init", "-q", "main"]);
        let main = r.join("main");
        git(
            &main,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let remote = r.join("remote.git").to_string_lossy().into_owned();
        git(&main, &["remote", "add", "origin", &remote]);
        git(&main, &["worktree", "add", "-q", "../wt", "-b", "fix"]);
        let wt = r.join("wt");
        let common = git(
            &wt,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        let own = git(&wt, &["rev-parse", "--path-format=absolute", "--git-dir"]);
        let dirs = super::super::worker_git_dirs(Path::new(&common), Path::new(&own));

        let probe = format!(
            "git -c user.email=t@t -c user.name=t commit -q --allow-empty -m x \
               && echo COMMIT_OK || echo COMMIT_FAIL; \
             curl -sS -m 5 -o /dev/null https://example.com 2>/dev/null \
               && echo CURL_LEAK || echo CURL_BLOCKED; \
             ssh -T -o BatchMode=yes -o ConnectTimeout=5 git@github.com >/dev/null 2>&1; \
               echo SSH_EXIT=$?; \
             git ls-remote https://github.com/git/git HEAD >/dev/null 2>&1 \
               && echo HTTPS_LEAK || echo HTTPS_BLOCKED; \
             git push -q origin fix 2>/dev/null && echo PUSH_LEAK || echo PUSH_BLOCKED; \
             git config user.name someone 2>/dev/null && echo CONFIG_LEAK || echo CONFIG_KEPT; \
             touch {common}/hooks/pre-push 2>/dev/null && echo HOOKS_LEAK || echo HOOKS_KEPT"
        );
        let mut args = vec!["sandbox".to_string()];
        args.extend(worker_profile(&dirs));
        args.extend([
            "-P".to_string(),
            WORKER_PROFILE.to_string(),
            "-C".to_string(),
            wt.to_string_lossy().into_owned(),
            "--".to_string(),
            "sh".to_string(),
            "-c".to_string(),
            probe,
        ]);
        let out = Command::new("codex").args(&args).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        for expected in [
            "COMMIT_OK",
            "CURL_BLOCKED",
            "SSH_EXIT=255",
            "HTTPS_BLOCKED",
            "PUSH_BLOCKED",
            "CONFIG_KEPT",
            "HOOKS_KEPT",
        ] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
        assert!(
            git(Path::new(&remote), &["for-each-ref"]).is_empty(),
            "nothing reached the remote"
        );
    }
}
