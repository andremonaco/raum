# raum release process

This document covers how to cut and ship a signed, notarized raum
release. The automation lives in two workflows that run on every push to
`main` (and support manual `workflow_dispatch`):
`.github/workflows/propose-release.yml` opens the release PR from the
conventional commits since the last tag, and `.github/workflows/release.yml`
tags the merged release with [release-plz](https://release-plz.ieni.dev/),
builds and signs the macOS bundles, publishes the release and bumps the
Homebrew cask. (release-plz's own `release-pr` cannot propose bumps for this
`publish = false` workspace; see the comment at the top of `release.yml`.)

Why release-plz (vs. semantic-release or hand-tagging):

- **Release-PR model**. Every proposed release lands as a reviewable PR
  before any tag or artifact exists. Nothing ships behind your back.
- **Rust-native**. It understands Cargo workspaces, updates
  `Cargo.toml` + `Cargo.lock` atomically, and plays well with
  `tauri-action` downstream.
- **Narrow bumps by construction**. The PR is a proposal. If
  release-plz suggests a minor you weren't ready for, edit the version
  in `src-tauri/Cargo.toml` on the release branch and merge the PR at
  your number. No commit-message gymnastics required.

## Versioning policy (pre-1.0)

raum is pre-1.0. To avoid racing to `0.7.0` on routine work, the
default release-plz proposal is overridden by the maintainer at PR
review time. The convention:

| Change shape                                                      | Target version |
| ----------------------------------------------------------------- | -------------- |
| Ordinary feature, fix, perf, revert                               | patch (`0.1.x`) |
| Milestone cut (a block of features you want to mark as a version) | minor (`0.x.0`) |
| Breaking change                                                   | patch — until we cut 1.0 |

Release-plz's commit analyzer will often propose a minor on `feat:`
commits. Take it as a draft: bump down to a patch in the release PR
unless the feature set truly warrants `0.x.0`. Major bumps (`1.0.0`)
are a deliberate manual cutover, not part of the automated flow.

### Which commits trigger a release PR

`release-plz.toml` sets `release_commits = "^(feat|fix|perf|revert)..."`,
so the PR only opens once at least one user-visible commit has landed
since the last release. Pure `chore:` / `docs:` / `ci:` / `style:` /
`test:` runs stay quiet.

## Artifacts

raum ships for macOS only (26 or later). Each release builds two bundles,
each with its signed Tauri updater archive (`raum_<arch>.app.tar.gz` +
`.sig`):

| Platform       | Target triple          | Artifact                |
| -------------- | ---------------------- | ----------------------- |
| macOS (arm64)  | `aarch64-apple-darwin` | `raum_<version>_aarch64.dmg` |
| macOS (x86_64) | `x86_64-apple-darwin`  | `raum_<version>_x64.dmg`     |

The Tauri updater manifest (`latest.json`) is written once, after every
build job has finished, by the `publish-release` job: it collects the `.sig`
assets from the draft release, maps them to `darwin-aarch64` and
`darwin-x86_64`, and refuses to publish when either is missing. The build
jobs upload no manifest of their own (per-job manifests used to race each
other).

Linux was retired on 2026-12-01 with no final release. Existing `.deb` and
AppImage installs stay on the last release that shipped them: the manifest
has no `linux-*` entry any more, so their in-app update check fails ("None of
the fallback platforms … were found") instead of offering an update.

### Native terminal library

Both `.app`s carry raum's native terminal library, built from the
Swift package in `native/RaumTerm` (see [`native/README.md`](../native/README.md)):

| Path in `raum.app` | What |
| --- | --- |
| `Contents/Frameworks/libRaumTerm.dylib` | the library, built for the bundle's architecture |
| `Contents/Resources/RaumTerm_RaumTerm.bundle` | its resources (the chrome font) |
| `Contents/Resources/GhosttyKit_GhosttyTerminal.bundle` | `libghostty-spm`'s shell integration (MIT) and Ghostty's terminfo |
| `Contents/Resources/THIRD-PARTY-NOTICES` | notices for Ghostty and Swift packages, Rust runtime crates, and bundled frontend packages and assets |

The Ghostty inside the library is built from source in each build job:
`task native:zig` installs the pinned Zig (0.15.2, sha256-checked) and `task
native:ghostty` fetches Ghostty and `libghostty-spm` at the commits pinned in
`native/ghostty/pins.env`, checks a sha256 over their files, applies
`libghostty-spm`'s patch stack and builds `GhosttyKit.xcframework` for arm64
and x86_64 (see [`native/README.md`](../native/README.md), "Ghostty, built
from source"). The release jobs never restore it from a cache, so every
release is built from source by its own run; that costs each job a few
minutes before `native:stage` (3 minutes on an M3 Pro; not yet measured on
the 3-core runner, expect 5–10). It also needs Xcode's Metal Toolchain
component, which the image normally has; the step downloads it only if
`xcrun metal` is missing. Its log prints `.raum-build-info` (commits, Zig,
Xcode, Metal compiler, the sha256 of `libghostty.a`).

The build jobs run on the `macos-26` runner image, because the package
needs Xcode 26 or newer, and select one Xcode explicitly (`XCODE_VERSION` in
`release.yml`, the same as `ci.yml`); when GitHub drops that Xcode from the
image, the job fails rather than building with another one. Before
`tauri-action`, each builds Ghostty (above) and runs `task native:stage
NATIVE_ARCH=arm64|x86_64` (Task is pinned by version and checksum), which
refuses a `Package.resolved` that pins a remote `libghostty-spm` (the
prebuilt binary), builds the library, copies the native files to
`native/RaumTerm/.build/bundle/` and writes a Tauri config
overlay there, and `task native:load`, which loads the staged library in a
separate process (the x86_64 one under Rosetta). After the build, the
`intel-load` job mounts the verified x86_64 DMG on GitHub's `macos-26-intel`
runner, checks its signature and loads the bundled library there
(`scripts/native-load.sh`), so the Intel build runs on an Intel processor
before anything is uploaded; that image retires in Fall 2027, and the job goes
with it. The overlay's Tauri build
hook verifies the pinned JetBrains Mono webfonts, builds the frontend and
extends the native notices with the locked Rust dependency graph for that
architecture and Vite's list of bundled modules. It adds notices for CSS,
generated runtime helpers, the copied icon set and theme data, and the
webfonts. A component with missing licence material fails the build.
See [`scripts/licenses/README.md`](../scripts/licenses/README.md) for the
sources of the texts omitted from published packages. `tauri-action` gets
`--config <that overlay>` and `-- --locked`. Tauri copies the library into
`Contents/Frameworks` and signs it with the same Developer ID as the app,
before the app; the resource bundles hold no code and are sealed by the
app's signature. Notarization covers all of it. No new secrets are needed.

`tauri-action` only builds, signs and notarizes; it uploads nothing. The
step **verify native library in raum.app** then fails the job, before
anything reaches the draft release (which therefore stays a draft), unless
the library is present, matches the target architecture and is free of
GNU libintl, both bundles and `THIRD-PARTY-NOTICES` are present, the
bundled library loads, `codesign --verify --deep --strict` passes, the
library is signed by `APPLE_TEAM_ID` with a secure timestamp,
and Gatekeeper accepts the app. A missing Ghostty bundle is not cosmetic:
the app would crash on its first native terminal. The notices must be the
file prepared by the build hook, include sections for the target Rust
crates and the frontend, name every component the Ghostty build marked
as shipped and carry every text in `native/ghostty/licenses/`. Only
after that and the DMG's notarization does the build job hand the DMG and
the updater archive with its signature, under the names `tauri-action`
used to give them, to the `upload` job as workflow artifacts.

**Tokens.** The workflow's token is read-only by default. The `build` jobs
run a lot of fetched build code (Zig, Ghostty's and its dependencies'
`build.zig`, bun lifecycle scripts, cargo build scripts), so they keep a
read-only token and check out with `persist-credentials: false`; they write
nothing. Only `release` (release-plz), `upload` (checks the artifacts
against the checksums the build jobs recorded, then `gh release upload`)
and `publish-release` get `contents: write`, and none of them builds
anything. The Apple and Tauri secrets are passed only to the key-decoding
step, `tauri-action` and the DMG notarization; the API key file is removed
at the end of the job. `tauri-action` itself still runs the cargo and
frontend builds in the step that holds the signing secrets; separating
those needs a build-unsigned, sign-elsewhere pipeline (not done).

**Pinned actions.** Every action in `.github/workflows/` is pinned to a full
commit SHA with its version as a trailing comment
(`uses: actions/checkout@<sha> # v4.4.0`), and the tools the workflows
download (Task, prek) are pinned by version and sha256. Never go back to a tag
or branch ref; `.github/dependabot.yml` moves the action pins once a month in
one `chore(ci)` pull request.

`task build` builds the same bundle locally (without a Developer ID
signature unless `APPLE_SIGNING_IDENTITY` is set).

## Required signing secrets

These are stored as GitHub Actions secrets on the `andremonaco/raum`
repository. Without them the release workflow can produce artifacts but
cannot sign / notarize them.

### macOS code signing + notarization

Notarization runs via the App Store Connect API key path (durable for
CI, rotation-friendly). The Apple ID + app-specific password path is
the documented alternative; switching back means swapping the three
`APPLE_API_*` secrets for `APPLE_ID` + `APPLE_PASSWORD` and dropping
the decode step in `release.yml`.

| Secret                        | Purpose                                                     |
| ----------------------------- | ----------------------------------------------------------- |
| `APPLE_CERTIFICATE`           | Base64-encoded `.p12` containing the Developer ID Application cert. |
| `APPLE_CERTIFICATE_PASSWORD`  | Password for the `.p12` bundle.                             |
| `APPLE_SIGNING_IDENTITY`      | Identity string, e.g. `"Developer ID Application: Your Name (TEAMID)"`. |
| `APPLE_TEAM_ID`               | Developer Team ID (10-character string).                    |
| `APPLE_API_ISSUER`            | App Store Connect Issuer ID (UUID, top of the Team Keys page). |
| `APPLE_API_KEY`               | App Store Connect Key ID (10-character alphanumeric).       |
| `APPLE_API_KEY_BASE64`        | Base64-encoded `.p8` private key. The release workflow decodes this to a file at runtime and sets `APPLE_API_KEY_PATH` for `tauri-action`. |

Generate the `.p8` once at App Store Connect → Users and Access →
Integrations → App Store Connect API → Team Keys (Developer role is
sufficient for notarization). Apple lets you download the `.p8`
exactly once — store the original alongside the secrets in your
password manager, since revocation + regeneration is the only recovery
path.

### Tauri updater signing

| Secret                             | Purpose                                           |
| ---------------------------------- | ------------------------------------------------- |
| `TAURI_SIGNING_PRIVATE_KEY`        | The ed25519 private key generated via `bun tauri signer generate`. |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Password protecting that key (empty string allowed). |

Regenerate via `bun tauri signer generate -w key.pem`. Paste the private
key body (between the BEGIN/END markers, newlines preserved) into the
secret; paste the public key body into
`src-tauri/tauri.conf.json → plugins.updater.pubkey`.

### Known break: the first macOS 26-only release

The in-app updater compares versions only; it does not check the minimum
macOS. v0.1.23 and earlier run on macOS 11 and newer, so on macOS 15 or older
they offer and install the first release that needs macOS 26, and the app then
fails to launch. This was accepted (owner decision, 2026-12-02): no bridge
release is cut. The release notes of that release must say so at the top and
link the v0.1.23 DMG for anyone who needs to go back. Homebrew installs are
not affected, because the cask's `:tahoe` requirement refuses the upgrade.

## Cutting a release

1. **Commit style.** Commits on `main` must follow
   [Conventional Commits](https://www.conventionalcommits.org/) so
   release-plz can classify them. Only `feat` / `fix` / `perf` /
   `revert` trigger a release PR; everything else is quiet.
2. **Review the release PR.** As soon as a user-visible commit lands,
   `.github/workflows/propose-release.yml` opens (or updates) a PR titled
   `chore(release): vX.Y.Z` containing:
   - bumped `version` in `src-tauri/Cargo.toml`
   - updated `Cargo.lock`
   - updated `src-tauri/CHANGELOG.md`

   **This is the bump control point.** If release-plz proposed `0.2.0`
   but you want `0.1.4`, edit `src-tauri/Cargo.toml` on the PR branch
   (and adjust the changelog heading if you like), push, then merge.
3. **Merge the PR.** The merge commit triggers the `release` job,
   which:
   - pushes tag `vX.Y.Z`
   - creates a **draft** GitHub Release named `raum vX.Y.Z` with the
     changelog entry as its body
4. **Artifacts build automatically.** The `build` matrix fires when the
   `release` job outputs `releases_created == true`. It checks out the
   new tag, builds each target (`macos-arm64`, `macos-x86_64`), signs +
   notarizes the `.app`s and `.dmg`s, signs the updater archives with the
   Tauri updater key, verifies each bundle, and only then attaches it to
   the draft release.
5. **Publishing is automatic.** Once every build job has succeeded, the
   `publish-release` job writes `latest.json` and flips the draft to
   published (and latest); `bump-homebrew` then updates the cask. The
   updater feed at
   `https://github.com/andremonaco/raum/releases/latest/download/latest.json`
   resolves from then on. Nothing waits for a person between the merge and
   the public release, so smoke-test a dry run of the release PR's branch
   before merging (below), and run the post-release smoke test right after.

### Dry run

Run the `release` workflow by hand with **dry_run** checked, on the branch
to test (the release PR's, or any other):

```sh
gh workflow run release.yml --ref <branch> -f dry_run=true
```

It skips release-plz and builds both targets from that branch exactly as a
release does — Xcode, native stage and load check, `tauri-action` with
signing and notarization, the verify step, DMG notarization — but tags,
uploads and publishes nothing. The two notarized DMGs are kept as workflow
artifacts (`raum-dry-run-macos-arm64`, `raum-dry-run-macos-x86_64`) for
seven days: run the smoke test below on them. The version in their names is
the branch's `src-tauri/Cargo.toml` version.

A run started by hand without **dry_run** releases only from `main`; on any
other branch it does nothing.

### Files updated per release

release-plz only rewrites Cargo manifests. The other version sources
resolve transitively:

- `src-tauri/Cargo.toml` — release-plz bumps this on every release.
- `src-tauri/tauri.conf.json` — the `version` field has been removed
  intentionally; Tauri's bundler + updater fall back to `Cargo.toml`,
  so there's nothing to sync.
- `crates/*/Cargo.toml` — internal path-only deps. They have
  `release = false` in `release-plz.toml` and stay at their current
  versions forever. Not shipped, not published.
- `frontend/package.json` — not user-facing; its `version` field is
  informational only and not kept in lockstep.

### Bootstrapping (one-time)

release-plz resolves the last release from existing `v*` tags. Before
the very first automated run, seed the current version so the first
proposal starts from `0.1.0` rather than `0.0.0`:

```sh
git tag v0.1.0
git push origin v0.1.0
```

### Manual reruns

Use the **Run workflow** button on the `release` action. Both
release-plz jobs are idempotent — they no-op when there's no pending
work.

### A build that fails after the tag

The build jobs check out the tag release-plz pushed, and a rerun does
nothing while that tag exists, so a fix on `main` never reaches it.
Nothing is published until every build has passed, so the version can be
cut again:

1. Fix the cause and run a dry run of the fixed branch (above).
2. Delete the empty draft release and its tag:
   `gh release delete vX.Y.Z --cleanup-tag --yes`.
3. Merge the fix into `main`. release-plz finds `vX.Y.Z` untagged again,
   tags the merge commit and the build starts. `propose-release` finds
   the version and its changelog entry already in place and opens
   nothing.

## Post-release smoke test (§14.7)

Run the following checklist on a fresh macOS 26 VM (no prior raum
install). This is the minimum acceptance for a release — it covers
install-path wiring, recovery, presets, and search.

- [ ] macOS VM: install via `brew install --cask andremonaco/raum/raum` on
      the bumped tap, launch from Finder. Gatekeeper should not complain.
      (If it does, the notarization step in `release.yml` failed — re-check
      the `APPLE_*` secrets and the build job logs.) Repeat with a direct
      `.dmg` download from the GitHub Release; both paths must launch
      cleanly.
- [ ] On launch, complete (or skip) the onboarding wizard: tmux/git probe
      passes, a real directory registers, default harness persists, first
      pane spawns.
- [ ] Register at least one project pointing at a real git repo.
- [ ] Spawn all three agent harnesses in succession (`⌘⇧C`, `⌘⇧X`, `⌘⇧O`).
      Confirm each pane streams output and the agent-state dots update.
- [ ] The panes are drawn by the native terminal library. raum's log
      (`raum.log.<date>`) has `native_term: library loaded` with a path
      inside `raum.app/Contents/Frameworks`, and neither `library not
      available` nor `library or its Ghostty resource bundle missing`.
      Typing, scrolling and maximize work in an agent pane.
- [ ] `⌘Q` to quit raum (leaving tmux running), reopen. All sessions
      should still be listed + attached; output replays correctly.
- [ ] Minimize a running harness, confirm it surfaces as a chip in the
      bottom dock, try each of the Working / Recent / Attention sort pills
      and restore the pane by clicking its chip.
- [ ] Click the sidebar, then `⌘F` for the global search. Confirm it
      queries every open pane and that clicking a hit lands the pane's
      terminal on the match. In a focused terminal, `⌘F` opens that pane's
      find box instead.
- [ ] Trigger the updater check (relaunch app after the version is cut).
      The manifest at
      `https://github.com/andremonaco/raum/releases/latest/download/latest.json`
      should be fetched and (if a newer version exists) the update prompt
      should appear.

<!-- TODO(§14.7): Running this smoke test requires a maintainer-provided
macOS VM; it cannot be executed from this repository alone.
The checklist above *is* the deliverable — a maintainer cutting the real
release works through it on the dry-run DMGs before merging the release PR
(publishing is automatic, so there is no draft window to test in), then
again on the published release, and records results in the GitHub release
notes. -->
