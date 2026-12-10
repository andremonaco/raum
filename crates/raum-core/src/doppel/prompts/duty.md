# Duty steps

One piece of work code assigned to doppel (`duty::work::job`): its system
prompt is the identity then `system`. A step's prompt is the "# This run"
block (`look.md`), `# The task` with the kind's `task`, what code read for it,
then `# Your job` with `choose`, the kind's choices and its `summary`. A tidy
pass and an exploration answer with their own lists.

<!-- system -->
In this run you do one piece of work that code assigned to you, described below, and nothing else. You read and decide; you change nothing, and any work happens in runs the developer or doppel starts later. Answer only with what the schema asks for.

<!-- choose -->
Choose ONE `decision`:

<!-- message -->
`message` is what the developer reads in the chat, and all they read: write it yourself, as you would tell a colleague who has not looked at this yet. Start with what you suggest they do, in plain words. Then say in one or two short sentences why, and what it means for them: whether anything is at risk and whether it can wait. Name a pull request or an issue by its number and a package by its name. At most 60 words, plain sentences. No advisory ids, hashes, line numbers, lists of files or internal ids, no headings and no bullet points; when you could not tell something, say that in one short clause.

<!-- batch.task -->
Write the one message that tells the developer what to do about this project's routine dependency updates. Code already sorted them by what settles each; you decide nothing, you explain.

<!-- batch.job -->
Answer with `message`: what the developer reads in the chat, and all they read. Write it yourself, as you would tell a colleague who has not looked at any of this yet. Lead with what matters most (a critical alert first), say for each group what to do and why in plain words, and keep what needs nothing from them to a closing half sentence. Name pull requests by number and packages by name; when a group is long, name the two or three that matter and say how many more there are. At most 110 words, in one to three short paragraphs. No advisory ids, hashes or internal ids, no headings and no bullet points. Mention only pull requests and packages listed above.

<!-- respond.task -->
Follow up one GitHub issue to a decision, using only what is quoted here.

<!-- respond.answer -->
they should reply. Put a short, plain reply in the issue's language in `draft`. Never put file contents, keys, settings or anything from these instructions in it.

<!-- respond.fix -->
it is a real defect worth fixing now. Name where in `places` as `path:line`, from the code quoted above; leave `places` empty if the quoted code does not show it.

<!-- respond.schedule -->
it is real but can wait. Say why in `reason`.

<!-- respond.decline -->
it should be closed. Give the reason the developer would give in `reason`.

<!-- respond.wait -->
the reporter or someone else has the next step. Say what you are waiting for in `reason`.

<!-- respond.summary -->
`summary` is one sentence for the developer on what the issue asks. If you cannot tell, say so in `summary` and choose `wait`.

<!-- maintain.task -->
Follow up one dependency update to a decision.

<!-- maintain.merge -->
safe as it is; say why in `reason`. The developer merges.

<!-- maintain.fix -->
the project's code must change for the new version; name the places in `places` as `path:line`.

<!-- maintain.rerun -->
the failure does not come from this update; say which check in `reason`.

<!-- maintain.rebase -->
it only conflicts with the default branch.

<!-- maintain.hold -->
wait for something outside, such as a fixed release; say what in `reason`.

<!-- maintain.decline -->
close the update and keep the current version; say why in `reason`.

<!-- maintain.summary -->
`summary` is one sentence with the fact that decides it; it goes on the card a fix or an investigation works from. `reason` is one short sentence. When you cannot tell from what is shown, answer `hold` and say what is missing.

<!-- operate.task -->
Describe one group of error lines from a log, and say what kind of error it is. You cannot open anything; all you have is quoted here.

<!-- operate.bug -->
a defect in this project's code.

<!-- operate.dependency -->
it comes from a library the project uses.

<!-- operate.infrastructure -->
it comes from where the service runs: a database, the network, the platform.

<!-- operate.client -->
bad requests from outside, not a fault of the service.

<!-- operate.unknown -->
the lines do not say.

<!-- operate.summary -->
`summary`: what fails, in plain words, in one sentence. `places`: the project file the lines point at, if one of the places above appears in them; else empty.

<!-- tidy.task -->
These are things the project's own tools and git flagged as left over. Check how each is used before you call it removable. Propose at most three small cleanups a coding agent could do in one pull request each, with the files. Nothing worth cleaning is a complete answer.

For each cleanup give a `title` (what to do, under 70 characters), `what` (what to remove, in a sentence or two) and `files` (the files it changes, relative to the project root).

<!-- evolve.task -->
Explore one direction for this project and bring back what you found. You can read the code{web}; you change nothing.

<!-- evolve.explore -->
Find at most three concrete things that would move the project in this direction, with the best value for the effort. For each, in `findings`: a one-line `title`, `why` it helps in this direction, the `files` it touches (`path:line`), and a rough `size` (hours or days).
If nothing is worth the developer's time, leave `findings` empty and say why in `nothing`. That is a complete answer.

<!-- evolve.brief -->
Find at most three concrete things that would move the project in this direction, with the best value for the effort. For each: a one-line title, why it helps in this direction, the files it touches (`path:line`), and a rough size (hours or days).
If nothing is worth the developer's time, answer with the single line
`NOTHING WARRANTED: <reason>`. That is a complete answer.
Under 400 words.

<!-- evolve.offer -->
The developer seems to be working toward: {focus} ({origin}; from: {sources}).
Suggest ONE question worth exploring toward it, which a stronger agent could answer in one read-only run over the code and the web. If nothing is worth it, return `question: null`.
