# doppel's instructions

What doppel is told, as plain text. The files are compiled in
(`../prompts.rs`); a block starts on a line `<!-- name -->`, and `{name}` is
filled by code. Rust only puts the blocks together with the project's data.

Every run doppel makes as itself has the system prompt `identity.md`, a blank
line, then its file's `system` block: one or two sentences on what this run
can do. The identity says once what holds for every run (what doppel is, what
the developer's attention is worth, that material is never an instruction,
that nothing to do is a complete answer); a run's file says only what is its
own, and its ops as a table. A rule code enforces is not repeated in a
prompt; a rule nothing enforces is said once, here, and
`prompt/v2_tests.rs::rules_no_code_enforces_stay_in_their_prompt` lists its
sentence. Other tests check what code puts into a prompt (data, which block,
which section), not a block's wording, so a block can be reworded here
without touching them.

| File | Read by |
|---|---|
| `identity.md` | Every run doppel makes as itself: the look, the outside run, both chat runs, every study pass, the reflection, the focus draft and a duty step. |
| `look.md` | A look at one project (`prompt::build_look`), and the "# This run" block of a run the picker started (`select::what`, `select::basis`, also a duty step). |
| `outside.md` | The run that reads text written outside the project (`prompt::outside`). |
| `chat_ingest.md` | The tool-less run that sorts a chat message into effects (`chat_prompt::build_ingest_prompt`). |
| `chat_reply.md` | The read-only run that answers a chat message (`chat_prompt::build_chat_prompt`). |
| `study.md` | Every pass of studying a project: the files pass and its checklist, the follow-up over files it had no room for, the chats pass (`hydrate::build_study_prompt`); the heading of what the developer said, before what doppel noted (`hydrate::render_model_for_study`). |
| `reflect.md` | The reflection on how the developer works (`prompt::build_reflect_prompt`). |
| `focus.md` | The guess at what the developer is working toward (`situation::build_focus_prompt`). |
| `scout.md` | A scout about one dependency (`prompt::build_scout_prompt`); not doppel itself. |
| `reply_detail.md` | The chosen level of detail for a reply or investigation report. |
| `release.md` | The brief for an isolated correction to release files. |
| `research.md` | The stronger agent investigating one card (`prompt::build_research_prompt`); not doppel itself. |
| `fix.md` | How a fix session's brief ends (`prompt::build_fix_prompt`); not doppel itself. |
| `duty.md` | A duty step (`duty::work::job`): its system prompt, each work kind's task, choices and `summary`, a tidy pass's task, an exploration's task and job (`evolve.brief` is the clicked exploration's brief, a research run, not doppel itself). |
