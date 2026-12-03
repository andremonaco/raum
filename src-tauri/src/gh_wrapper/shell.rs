//! Putting raum's `gh` first on `PATH` in every raum terminal.
//!
//! Two things are written under `state/gh-wrapper/`, afresh at each launch:
//!
//! * `bin/gh` — a few lines of `sh` that hand the call to this binary
//!   (`raum gate gh …`), or to the next `gh` on `PATH` when the binary is
//!   gone. All the logic lives in Rust ([`super::run`]).
//! * `zsh/.zshenv`, `.zprofile`, `.zshrc`, `.zlogin`, `.zlogout` — what a
//!   pane's zsh reads through `ZDOTDIR`. Each sources the user's own file of
//!   that name, from where it always was, then puts `bin/` back in front of
//!   `PATH`. Needed because a login zsh reorders `PATH` (`path_helper`,
//!   `brew shellenv` in `.zprofile` put Homebrew's real `gh` first), and
//!   harnesses that run commands through `zsh -lc` (Codex) would otherwise
//!   never meet the wrapper.
//!
//! A pane gets them through the env pairs of [`session_env`]: every pane,
//! agent or shell, whatever the harness. Bash and fish get the `PATH`
//! prepend only; their login files can still put another `gh` first.
//!
//! Non-interactive shells (`zsh -c`, `zsh -lc` — what harnesses run) keep
//! raum's `ZDOTDIR`, so the shells they start go through these files too.
//! An interactive shell hands the user's `ZDOTDIR` back at the end of its
//! startup ([`zsh_file`]): `PATH` still starts with the wrapper there, but a
//! harness the user starts by hand from a shell pane no longer inherits
//! raum's `ZDOTDIR`, so its own login shells may put Homebrew's `gh` first
//! again. Agent panes are started by tmux with the session env and are not
//! affected; for the rest the after-PR safety net reviews the pull request.
//! Sessions that were already running keep their old env until tmux
//! respawns them.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// First line after the shebang of the wrapper script. [`super::real_gh`]
/// skips any `gh` that carries it, so the wrapper never runs itself.
pub(crate) const MARKER: &str = "# raum gh wrapper";

/// Names the wrapper's `bin` directory in a pane, for the zsh files and for
/// the real-`gh` lookup.
pub(crate) const GH_DIR_ENV: &str = "RAUM_GH_DIR";

/// The user's own `ZDOTDIR` (unset: `$HOME`) while raum's is in effect.
const USER_ZDOTDIR_ENV: &str = "RAUM_USER_ZDOTDIR";

const ZSH_FILES: [&str; 5] = [".zshenv", ".zprofile", ".zshrc", ".zlogin", ".zlogout"];

fn root() -> PathBuf {
    raum_core::paths::state_dir().join("gh-wrapper")
}

/// The wrapper script for the raum binary at `exe`.
pub(crate) fn wrapper_script(exe: &str) -> String {
    let exe = exe.replace('\'', r"'\''");
    format!(
        "#!/bin/sh\n{MARKER}: `gh pr create` goes through raum's review gate first.\n\
         r='{exe}'\n\
         [ -x \"$r\" ] && exec \"$r\" gate gh \"$@\"\n\
         d=$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\n\
         IFS=:\n\
         for p in $PATH; do\n\
         \x20 [ \"$p\" = \"$d\" ] || [ ! -x \"$p/gh\" ] || grep -q '^{MARKER}' \"$p/gh\" 2>/dev/null || exec \"$p/gh\" \"$@\"\n\
         done\n\
         echo 'gh: command not found' >&2\n\
         exit 127\n"
    )
}

/// raum's zsh startup file `name`: the user's own, then the wrapper first.
///
/// While the user's file runs, `ZDOTDIR` is theirs (`$RAUM_USER_ZDOTDIR`,
/// else `$HOME`), so history, plugin managers and `compinit` see their own
/// directory. In between it is raum's, so zsh reads the next raum file. An
/// interactive shell gets the user's `ZDOTDIR` back for good at the end of
/// the last file it reads (`.zshrc`, or `.zlogin` when it is a login
/// shell): what the user then runs — an installer appending to
/// `${ZDOTDIR:-$HOME}/.zshrc`, `p10k configure` — must reach their files,
/// not raum's, which raum rewrites at every launch.
pub(crate) fn zsh_file(name: &str) -> String {
    let user = format!("${{{USER_ZDOTDIR_ENV}:-$HOME}}");
    let before = if name == ".zshrc" {
        // macOS's /etc/zshrc ran just now, with raum's ZDOTDIR: it pointed
        // HISTFILE into raum's directory and looked for raum's
        // `.zkbd/$TERM-$VENDOR` key table. Give the user theirs.
        "[[ $HISTFILE == \"$__raum_zdotdir/.zsh_history\" ]] && HISTFILE=$ZDOTDIR/.zsh_history\n\
         if [[ -r $ZDOTDIR/.zkbd/$TERM-$VENDOR ]]; then\n\
         \x20 builtin source $ZDOTDIR/.zkbd/$TERM-$VENDOR\n\
         \x20 [[ -n ${key[Delete]} ]] && bindkey \"${key[Delete]}\" delete-char\n\
         \x20 [[ -n ${key[Home]} ]] && bindkey \"${key[Home]}\" beginning-of-line\n\
         \x20 [[ -n ${key[End]} ]] && bindkey \"${key[End]}\" end-of-line\n\
         \x20 [[ -n ${key[Up]} ]] && bindkey \"${key[Up]}\" up-line-or-search\n\
         \x20 [[ -n ${key[Down]} ]] && bindkey \"${key[Down]}\" down-line-or-search\n\
         fi\n"
            .to_string()
    } else {
        String::new()
    };
    let own = if name == ".zshenv" {
        // The user's `.zshenv` may move ZDOTDIR; the later files follow it.
        format!(
            "[[ -r $ZDOTDIR/{name} ]] && builtin source $ZDOTDIR/{name}\n\
             export {USER_ZDOTDIR_ENV}=$ZDOTDIR\n"
        )
    } else {
        format!("[[ -r $ZDOTDIR/{name} ]] && builtin source $ZDOTDIR/{name}\n")
    };
    let leave = match name {
        ".zshrc" => "[[ -o interactive && ! -o login ]]",
        ".zlogin" => "[[ -o interactive ]]",
        _ => "",
    };
    let leave = if leave.is_empty() {
        String::new()
    } else {
        format!(
            "if {leave}; then\n\
             \x20 if [[ {user} == \"$HOME\" ]]; then unset ZDOTDIR; else export ZDOTDIR={user}; fi\n\
             fi\n"
        )
    };
    format!(
        "# Written by raum for its terminals: runs your own {name}, then keeps\n\
         # raum's `gh` (its review gate) first on PATH. Edit yours, not this one.\n\
         typeset -g __raum_zdotdir=$ZDOTDIR\n\
         ZDOTDIR={user}\n\
         {before}\
         {own}\
         ZDOTDIR=$__raum_zdotdir\n\
         unset __raum_zdotdir\n\
         [[ -n ${GH_DIR_ENV} ]] && path=(${GH_DIR_ENV} ${{path:#${{(b){GH_DIR_ENV}}}}})\n\
         {leave}"
    )
}

/// Write the script and the zsh files under `root`, leaving files that are
/// already current alone. Returns `(bin dir, zsh dir)`.
fn install_at(root: &Path, exe: &str) -> std::io::Result<(PathBuf, PathBuf)> {
    use std::os::unix::fs::PermissionsExt;

    let bin = root.join("bin");
    let zsh = root.join("zsh");
    std::fs::create_dir_all(&bin)?;
    std::fs::create_dir_all(&zsh)?;
    let write = |path: &Path, content: &str| -> std::io::Result<()> {
        if std::fs::read_to_string(path).ok().as_deref() != Some(content) {
            raum_core::atomic_write(path, content.as_bytes()).map_err(std::io::Error::other)?;
        }
        Ok(())
    };
    let gh = bin.join("gh");
    write(&gh, &wrapper_script(exe))?;
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755))?;
    for name in ZSH_FILES {
        write(&zsh.join(name), &zsh_file(name))?;
    }
    Ok((bin, zsh))
}

/// The env pairs that put the wrapper in front in a new pane, given the
/// directories it was installed to, the `PATH` raum runs with and the
/// user's own `ZDOTDIR`, if raum was started with one.
pub(crate) fn env_pairs(
    bin: &Path,
    zsh: &Path,
    path: &str,
    user_zdotdir: Option<&str>,
) -> Vec<(String, String)> {
    let bin = bin.to_string_lossy().into_owned();
    let rest = path
        .split(':')
        .filter(|p| !p.is_empty() && *p != bin)
        .collect::<Vec<_>>()
        .join(":");
    let mut pairs = vec![
        ("PATH".to_string(), format!("{bin}:{rest}")),
        (GH_DIR_ENV.to_string(), bin),
        ("ZDOTDIR".to_string(), zsh.to_string_lossy().into_owned()),
    ];
    if let Some(user) = user_zdotdir.filter(|d| !d.is_empty() && Path::new(d) != zsh) {
        pairs.push((USER_ZDOTDIR_ENV.to_string(), user.to_string()));
    }
    pairs
}

/// Env pairs for a new pane's tmux session (see the module docs). Installs
/// the files on first use; empty when that fails — panes then run the real
/// `gh` directly and only the after-PR safety net reviews.
pub(crate) fn session_env() -> Vec<(String, String)> {
    static INSTALLED: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    let installed = INSTALLED.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        match install_at(&root(), &exe.to_string_lossy()) {
            Ok(dirs) => Some(dirs),
            Err(e) => {
                tracing::warn!(error = %e, "gh wrapper: install failed; panes run gh unwrapped");
                None
            }
        }
    });
    let Some((bin, zsh)) = installed else {
        return Vec::new();
    };
    let path = std::env::var("PATH").unwrap_or_default();
    let user_zdotdir = std::env::var("ZDOTDIR").ok();
    env_pairs(bin, zsh, &path, user_zdotdir.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn the_pane_path_starts_with_the_wrapper_once() {
        let pairs = env_pairs(
            Path::new("/w/bin"),
            Path::new("/w/zsh"),
            "/w/bin:/opt/homebrew/bin:/usr/bin",
            None,
        );
        assert_eq!(
            pairs[0],
            ("PATH".into(), "/w/bin:/opt/homebrew/bin:/usr/bin".into())
        );
        assert!(pairs.contains(&("ZDOTDIR".into(), "/w/zsh".into())));
        assert!(!pairs.iter().any(|(k, _)| k == USER_ZDOTDIR_ENV));
        let pairs = env_pairs(
            Path::new("/w/bin"),
            Path::new("/w/zsh"),
            "",
            Some("/u/.zsh"),
        );
        assert!(pairs.contains(&(USER_ZDOTDIR_ENV.into(), "/u/.zsh".into())));
    }

    /// A fake home whose `.zprofile` puts another `gh` first, the way
    /// `brew shellenv` does; and a `.zshenv` that writes a marker.
    fn fake_home(dir: &Path) -> (PathBuf, PathBuf) {
        let home = dir.join("home");
        let other = dir.join("other-bin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            home.join(".zprofile"),
            format!("export PATH=\"{}:$PATH\"\n", other.display()),
        )
        .unwrap();
        std::fs::write(home.join(".zshrc"), "export RAUM_TEST_ZSHRC=1\n").unwrap();
        std::fs::write(home.join(".zshenv"), "export RAUM_TEST_ZSHENV=1\n").unwrap();
        (home, other)
    }

    fn zsh(home: &Path, pairs: &[(String, String)], flags: &str, script: &str) -> String {
        let mut cmd = Command::new("/bin/zsh");
        cmd.env_clear()
            .env("HOME", home)
            .env("TERM", "dumb")
            .args([flags, script]);
        for (k, v) in pairs {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// The point of the zsh files: whatever kind of zsh a harness or the user
    /// starts in a pane, the user's startup files still run and the wrapper
    /// still comes first — including a login shell whose `.zprofile` puts
    /// another directory in front, the way Codex's `zsh -lc` does.
    #[test]
    fn every_kind_of_zsh_keeps_the_wrapper_first_and_runs_the_users_files() {
        if !Path::new("/bin/zsh").exists() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (home, _other) = fake_home(dir.path());
        // Where raum's state lives on macOS has a space in it.
        let root = dir.path().join("Application Support/wrapper");
        let (bin, zdot) = install_at(&root, "/nonexistent/raum").unwrap();
        // A wrapper dir already on PATH (a nested pane) is not added twice.
        let path = format!("/usr/bin:{}:/bin", bin.display());
        let pairs = env_pairs(&bin, &zdot, &path, None);
        let probe = "print -r -- ${path[1]} $RAUM_TEST_ZSHENV $RAUM_TEST_ZSHRC ${ZDOTDIR-unset}";
        let bin = bin.display().to_string();
        let zdot = zdot.display().to_string();
        // Non-interactive shells keep raum's ZDOTDIR (for the shells they
        // start); interactive ones hand the user theirs back — they had none.
        for (flags, want) in [
            ("-c", format!("{bin} 1 {zdot}")),
            ("-lc", format!("{bin} 1 {zdot}")),
            ("-ic", format!("{bin} 1 1 unset")),
            ("-lic", format!("{bin} 1 1 unset")),
        ] {
            assert_eq!(zsh(&home, &pairs, flags, probe), want, "zsh {flags}");
        }
        // A nested login zsh (a harness started from a pane) keeps it too,
        // once, and the user's own ZDOTDIR is what their files see.
        let nested = zsh(&home, &pairs, "-c", &format!("/bin/zsh -lc '{probe}'"));
        assert!(nested.starts_with(&bin), "{nested}");
        let count = zsh(
            &home,
            &pairs,
            "-lic",
            "print -r -- ${#${(M)path:#*wrapper/bin}}",
        );
        assert_eq!(count, "1");
    }

    /// A user whose `.zshenv` moves ZDOTDIR keeps their files there.
    #[test]
    fn a_zdotdir_set_by_the_user_is_followed() {
        if !Path::new("/bin/zsh").exists() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let own = home.join(".config/zsh");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(
            home.join(".zshenv"),
            format!("export ZDOTDIR={}\n", own.display()),
        )
        .unwrap();
        std::fs::write(own.join(".zshrc"), "export RAUM_TEST_ZSHRC=mine\n").unwrap();
        let (bin, zdot) = install_at(&dir.path().join("wrapper"), "/nonexistent/raum").unwrap();
        let pairs = env_pairs(&bin, &zdot, "/usr/bin:/bin", None);
        for flags in ["-ic", "-lic"] {
            let probe = "print -r -- $RAUM_TEST_ZSHRC ${path[1]} $ZDOTDIR";
            let got = zsh(&home, &pairs, flags, probe);
            let want = format!("mine {} {}", bin.display(), own.display());
            assert_eq!(got, want, "{flags}");
            let hist = zsh(&home, &pairs, flags, "print -r -- $HISTFILE");
            if !hist.is_empty() {
                assert_eq!(
                    hist,
                    own.join(".zsh_history").display().to_string(),
                    "{flags}"
                );
            }
        }
        let got = zsh(&home, &pairs, "-lc", "print -r -- $ZDOTDIR");
        assert_eq!(got, zdot.display().to_string());
    }

    /// macOS's /etc/zshrc sets `HISTFILE=${ZDOTDIR:-$HOME}/.zsh_history` while
    /// ZDOTDIR is raum's: history must still go to the user's file.
    #[test]
    fn history_stays_in_the_users_file() {
        if !Path::new("/bin/zsh").exists() || !Path::new("/etc/zshrc").exists() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (home, _) = fake_home(dir.path());
        let (bin, zdot) = install_at(&dir.path().join("wrapper"), "/nonexistent/raum").unwrap();
        let pairs = env_pairs(&bin, &zdot, "/usr/bin:/bin", None);
        for flags in ["-ic", "-lic"] {
            let hist = zsh(&home, &pairs, flags, "print -r -- $HISTFILE");
            if hist.is_empty() {
                continue; // a system zshrc that sets no HISTFILE
            }
            assert_eq!(
                hist,
                home.join(".zsh_history").display().to_string(),
                "{flags}"
            );
        }
        // A HISTFILE the user chose is theirs.
        std::fs::write(home.join(".zshrc"), "HISTFILE=$HOME/elsewhere\n").unwrap();
        let hist = zsh(&home, &pairs, "-ic", "print -r -- $HISTFILE");
        assert_eq!(hist, home.join("elsewhere").display().to_string());
    }

    /// An installer run at the prompt (conda init, nvm, p10k configure) that
    /// appends to `${ZDOTDIR:-$HOME}/.zshrc` must change the user's file, not
    /// raum's — raum rewrites its own at every launch.
    #[test]
    fn an_installer_at_the_prompt_edits_the_users_zshrc() {
        if !Path::new("/bin/zsh").exists() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (home, _) = fake_home(dir.path());
        let (bin, zdot) = install_at(&dir.path().join("wrapper"), "/nonexistent/raum").unwrap();
        let pairs = env_pairs(&bin, &zdot, "/usr/bin:/bin", None);
        let ours = std::fs::read_to_string(zdot.join(".zshrc")).unwrap();
        for flags in ["-ic", "-lic"] {
            zsh(
                &home,
                &pairs,
                flags,
                "print '# installer' >> ${ZDOTDIR:-$HOME}/.zshrc",
            );
        }
        let theirs = std::fs::read_to_string(home.join(".zshrc")).unwrap();
        assert_eq!(theirs.matches("# installer").count(), 2, "{theirs}");
        assert_eq!(std::fs::read_to_string(zdot.join(".zshrc")).unwrap(), ours);
    }

    /// The script falls back to the next real `gh` when the raum binary is
    /// gone, and never to itself.
    #[test]
    fn the_script_without_raum_runs_the_next_gh_on_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (bin, _) = install_at(&dir.path().join("wrapper"), "/nonexistent/raum").unwrap();
        // A second copy of the wrapper earlier on PATH than the real one.
        let copy = dir.path().join("copy");
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::copy(bin.join("gh"), copy.join("gh")).unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("gh"), "#!/bin/sh\necho real \"$@\"\n").unwrap();
        std::fs::set_permissions(real.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}:{}:/usr/bin:/bin",
            bin.display(),
            copy.display(),
            real.display()
        );
        let out = Command::new(bin.join("gh"))
            .args(["pr", "create", "a b"])
            .env("PATH", path)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "real pr create a b"
        );
    }
}
