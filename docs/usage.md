# Harness usage, plan limits and budgets

raum shows what each harness consumes, in the unit that matches how you pay
for it:

- **Subscription** (Claude Pro/Max/Team, ChatGPT plans): percent of the plan
  window — `7d 29%`, read exactly from the harness, with reset time and when
  it runs out at the current pace.
- **Credits** (e.g. a credit-billed Codex workspace): the exact spend limit
  (`spend 2%`) and remaining balance.
- **API key**: tokens and dollars, against budgets you set.

It also shows what each chat (pane) used: context fill, and its share of the
plan window or its dollars. Budgets are **soft**: at the warn threshold the
figure turns amber, at 100 % red plus a one-off toast. raum never stops,
pauses or blocks a running session.

- **Sidebar** (bottom of the expanded sidebar). Select a harness for its
  limits, activity and data source. Activity shows tokens and cost for the
  last 5 hours, today or the last 7 days, with top projects in the weekly view.
- **Pane header**. The circle fills as the context window fills and turns
  amber at 85 %. The usage meter shows the session's estimated share of a
  plan or spend limit when available. Hover over either icon for details.
- **Settings → Usage**. Choose which harnesses and reset times appear in the
  sidebar and set its default activity period. The bottom-left corner preview
  updates as you make changes, and these display preferences stay on this device.
  The Tracking section has the refresh button, tracking switch, Claude probe
  and Codex reader intervals, opt-in status-line tap, and warning threshold.
  Set per-harness budgets in the Budgets section.

Usage comes from the harnesses' files on this machine; exact plan limits
come from the harness binaries themselves (a headless Claude probe, `codex
app-server`). raum opens no network connection of its own and never fetches
prices (see [privacy.md](privacy.md)).

## What is measured and what is estimated

| Harness / billing | Plan window % | Tokens | Dollars | Context fill |
| --- | --- | --- | --- | --- |
| Claude Code, subscription | **measured** by the Claude probe (exact); estimated only between / without readings | measured (transcripts) | API-list-price estimate ("API cost") | estimated from the transcript; exact with the opt-in tap |
| Claude Code, API key | n/a (probe skipped) | measured | estimate at list prices | as above |
| Codex, ChatGPT plan | **measured** (app-server, and `rate_limits` in rollouts) | measured | estimate | **measured** (`model_context_window`) |
| Codex, credits workspace | **spend limit measured** (used / limit, balance) | measured | estimate | measured |
| OpenCode | n/a | measured | **recorded by OpenCode** | estimated from the local model catalog |

### Exact readings, on demand

Both readers ask the harness binary, which makes the request with its own
login — raum itself opens no connection.

- **Claude Code probe.** `claude -p --model claude-haiku-5-5 --system-prompt
  "Be brief." --tools "" --no-session-persistence --strict-mcp-config
  --settings '{"disableAllHooks":true}' --output-format stream-json
  --verbose`, prompt "Reply with: ok", run in raum's state directory with
  raum's pane variables removed. Its stream contains a `rate_limit_event`
  with `unifiedWindows` (`utilization`, `resetsAt`) — the API's own figure.
  About 600–700 tokens and 2–3 s per run here ($0.00013 at list price); the
  readout counts every run's tokens and cost (it writes no transcript).
  `system/init.apiKeySource` tells a claude.ai login (`none`) from an API key;
  for API keys the probe stops running. It runs only while raum is focused,
  at most every `claude_probe_minutes` (default 10), and only after a Claude
  turn ended or when no reading is that fresh — or when you press refresh
  (at most once a minute).
- **Codex app-server.** `codex app-server`, JSON-RPC over stdio:
  `initialize`, `initialized`, `account/rateLimits/read`. `primary` /
  `secondary` windows are classified by `windowDurationMins` (300 → 5 h,
  10 080 → 7 d); `individualLimit` (`used` / `limit`) becomes an exact
  `spend` window; `credits.balance` is shown with the billing. No model call;
  every `codex_rate_limits_minutes` (default 3) while focused, sooner after a
  Codex turn. The method is experimental upstream; failures are shown in the
  readout and the estimate takes over. `accountId` is never read.
- **Free readings.** Other code that runs headless Claude anyway can hand its
  `rate_limit_event` lines to `raum_core::usage::record_claude_rate_limit`
  (see below); the opt-in status-line tap and Codex rollouts also feed
  readings. A transcript `quotaLimits` rejection is a 100 % reading.

### Between readings: the fallback estimate

A reading is shown as **measured** (with its origin: `claude probe`,
`codex app-server`, …) for fifteen minutes. Only when there is no fresh
reading does raum estimate — marked with `~` and its basis ("reading 13:05
+ usage since", "estimate · 9 readings"):

- Each reading pairs a percentage with the dollars of API-priced local usage
  in that window up to that moment; the median `dollars ÷ percent` (readings
  ≥ 3 %) is your rate, kept across restarts. **Extrapolated** = last reading +
  usage since ÷ rate; **estimated** = usage in the window ÷ rate. Weekly
  windows reset on a fixed schedule; a 5-hour window starts with the first
  request after the previous one reset.
- **Run-out** uses the pace between readings in the last two hours, else the
  last hour of local usage ÷ rate; shown only when it beats the reset.
- Accuracy check on this machine: the estimate said ~27 % when the probe then
  measured 29 % (one-reading calibration, other devices invisible).

### Opt-in: Claude Code status-line tap

`usage.claude_statusline = true` launches Claude Code panes with
`--settings <overlay>` whose only key is a `statusLine` running a tap script:
it saves the status-line JSON (exact context fill, plan `rate_limits`) and
then runs your user-level status-line command with the same input. Project
level and non-`command` status lines are not chained, and the launch change
was not exercised in a real raum pane — hence off by default. Without it,
per-chat context fill is the last call's prompt tokens over the model's
context window (marked `~`).

### How tokens are weighed

Plan limits are not token counts: model and cache use weigh differently, and
Anthropic and OpenAI publish no conversion. With the probes, the shown plan
percentage is the provider's own number, so no weighting is needed. Only the
fallback estimate needs one; it uses **API list price** (which already weighs
models and cache reads the way the provider prices them) scaled by your own
readings. What could not be established: the limiter's actual weighting —
that would take many readings across model mixes.

**Token budgets** count **input + output + cache writes**; cache reads are
excluded. Providers bill a cache read at 2.5–10 % of an input token, and in
agent sessions cache reads are 90 %+ of the raw count (≈ 1.07 B of 1.11 B
Claude tokens in a week on this machine), so a raw-total budget would mostly
measure cache hits. Dollar budgets include cache reads at their price. The raw
total is still shown in tooltips.

### How billing is detected

| Harness | Signal (strongest first) |
| --- | --- |
| Claude Code | plan readings (probe, recorded events, tap) → the probe's `apiKeySource` (anything but `none` = API key) → API key / `apiKeyHelper` / Bedrock / Vertex in Claude Code's `settings.json` or `ANTHROPIC_API_KEY` in raum's environment → the account cached in `~/.claude.json` (`billingType`, `organizationType`, rate-limit tier; e-mail and names never read) |
| Codex | `codex app-server`: plan windows → plan; `credits.hasCredits` without windows → credits with balance (this machine: `ent26`); else `rate_limits` in rollouts the same way; no `rate_limits` at all → API key (inferred, not observable here) |
| OpenCode | mixes providers per message; shows the cost OpenCode recorded |

## Per-chat usage

The active tab in Claude Code, Codex or OpenCode gets two indicators once
usage data is available. The context ring shows the latest call's context
fill. Codex reports the window size, and Claude Code reports it through the
opt-in status-line tap or uses an estimate from the model. For OpenCode,
raum estimates the percentage using the last call's token count and the
context window from OpenCode's local model catalog. The ring shows a dash
when the catalog has no limit for that provider and model.
The meter shows a bar chart icon when only token and cost totals are available.
Hover to see whole-session totals. Claude Code totals include its subagent
transcripts.
raum matches the tab to its harness session using the ID from hooks, Codex's
turn-complete notification, or the opt-in Claude Code status-line tap.
The numbers refresh after every turn:
the backend listens for a harness going idle and re-reads only the appended
bytes (≈ 15 ms here). The plan share is the session's API-priced usage in the
current window ÷ the calibration, so it is always an estimate.

## Definitions

- **Last 5 hours / last 7 days**: rolling windows ending now (raum's own
  windows for budgets). **Today**: the local calendar day. Plan windows use
  the provider's reset times instead.
- **Cost** marked `≈` is an estimate at public API list prices. On a
  subscription that is "what this would have cost via the API" (labelled
  "API cost"). A trailing `+` means some tokens came from a model with no known
  price.
- **Projects**: by the harness session id raum recorded, else by the git
  repository of the session's directory (worktrees resolve to their main
  repository), else by path prefix; everything else is "other".

## Sources on disk

| Harness | Files read |
| --- | --- |
| Claude Code | `~/.claude/projects/<cwd>/<session>.jsonl` and `<session>/subagents/*.jsonl`; tap files; `~/.claude.json` (plan fields); `~/.claude/settings.json` (status line, API key settings) |
| Codex | `~/.codex/sessions/<Y>/<M>/<D>/rollout-*.jsonl`, `~/.codex/archived_sessions` |
| OpenCode | `~/.local/share/opencode/opencode.db` (read-only), legacy `storage/message`, `~/.cache/opencode/models.json` |

`CLAUDE_CONFIG_DIR`, `~/.config/claude/projects`, `CODEX_HOME` and
`XDG_DATA_HOME` are honoured. Transcript formats verified against real files
(Claude Code 2.1.333, Codex 0.163–0.171, OpenCode 1.14).

## Prices

The built-in table (`crates/raum-core/src/usage/pricing.rs`) covers current
Anthropic models at first-party list prices — Fable 5.2 and Sonnet 5.5 match
Claude Code's own per-model `costUSD` records exactly — plus a few OpenAI
models from third-party listings, **unverified**. Unknown models get no price
rather than a guess. Override or add any model (USD per million tokens):

```toml
[usage.prices."gpt-6.2-sol"]
input      = 2.0
output     = 10.0
cache_read = 0.1      # optional; default 0.1 × input
# cache_write    = …  # optional; default 1.25 × input
# cache_write_1h = …  # optional; default 2 × input (Anthropic 1-hour TTL)
```

## Budgets

```toml
[usage]
enabled                   = true
warn_percent              = 80     # also the warn threshold for plan windows
claude_probe              = true   # exact Claude plan %, ~700 tokens per run
claude_probe_minutes      = 10
codex_rate_limits         = true   # codex app-server, no model call
codex_rate_limits_minutes = 3
claude_statusline         = false  # opt-in launch overlay

[usage.claude-code]
five_hour_usd = 20.0
weekly_tokens = 50000000   # input + output + cache writes

[usage.codex]
daily_usd = 5.0
```

Each window can carry a token budget, a USD budget, both (the one further
along decides), or neither. On a subscription row the plan window and your
budgets compete for the row's single coloured mark.

## Refresh and cost of the scan

Nothing is read until the UI first asks; the first report comes from local
files and the live readers follow a moment later. The first pass reads every
transcript modified in the last seven days, one file per thread on up to
eight threads (≈ 0.3 s for ~2 GB when cached, longer from a cold disk);
afterwards only appended bytes are read (tens of milliseconds). Each changed
report is saved to `state/usage/report.json`, and at the next launch a saved
report less than an hour old, from the same local day, answers the UI's first
ask at once while that first pass runs. Refreshes run every 60 s while raum is
focused, on focus gain, and after every harness turn — only for harnesses on
`PATH`; the live readers run inside those passes when due. `usage-changed` is emitted only when the numbers change.

## For other features

- `raum_core::usage::record_claude_rate_limit(event: &serde_json::Value) ->
  bool` — hand over a `rate_limit_event` line (or its `rate_limit_info`) from
  any headless Claude run; `true` when it held a plan reading. The next
  refresh picks it up, and fresh readings keep the probe from running.
- `raum_core::usage::session_usage(kind, cwd, home_dir, harness_session_id) ->
  Option<UsageTotals>` — one harness session's totals (sub-agents included);
  `session_usage_priced` applies price overrides. Live panes are also in
  `UsageReport.chats`.

## Prior art

raum's readers and estimators are an independent Rust implementation; no
code was copied. Approaches and file formats follow these permissively
licensed projects and public documentation:

- [ccusage](https://github.com/ryoppippi/ccusage) (MIT) — Claude Code JSONL
  usage, de-duplication by message id + request id, Codex deltas; its
  `blocks --token-limit max` projects against your own historical maximum.
  raum calibrates against measured readings instead of past peaks.
- [Claude-Code-Usage-Monitor](https://github.com/Maciek-roboblog/Claude-Code-Usage-Monitor)
  (MIT) — plan percentages from fixed per-plan token limits or a P90 of your
  history; newer versions prefer the official status-line `rate_limits`.
  raum avoids fixed token limits (Anthropic publishes none).
- [CodexBar](https://github.com/steipete/CodexBar) (MIT) — menu-bar meter;
  Codex via `codex app-server` (the reader raum uses too), Claude via the
  OAuth usage endpoint or a `claude` PTY scrape. raum uses a headless
  `rate_limit_event` instead of calling the OAuth endpoint itself.
- [ccstatusline](https://github.com/sirmalloc/ccstatusline) and other
  status-line tools (MIT) — reading Claude Code's status-line JSON, the
  approach raum's tap takes.
- [openai/codex](https://github.com/openai/codex) (Apache-2.0) — the
  `token_count` / `rate_limits` protocol field names.
- [sst/opencode](https://github.com/sst/opencode) (MIT) — the message format
  and storage layout.

## Not covered / known gaps

- Codex plan windows (`primary`/`secondary`) were `null` on this machine
  (credits workspace); their parsing follows Codex's protocol types and is
  tested with fixtures. The spend limit and balance are real.
- Claude Code's 5-hour window never appeared here (this plan reports only
  the weekly one); what `unifiedWindows` holds with a 5-hour window, and what
  an API-key login prints, are handled defensively but unobserved.
- The live readers were run from Rust against the real binaries, but not yet
  inside the running app.
- Plan-share and between-reading figures are estimates; the limiter's real
  weighting of models and cache is not public.
- Claude Code project-level `statusLine` overrides are not chained (only the
  user-level one is).
- Haiku 5.5 is priced at its ≤100K-prompt tier; long-context surcharges are
  not modelled.
- OpenCode records no plan limits. The context estimate uses the catalog's
  default size, so a custom provider or model override can differ.
