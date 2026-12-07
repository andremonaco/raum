# Study ("getting to know" a project)

Every pass of a study (`hydrate::build_study_prompt`): no tools, the material
numbered by raum. Its system prompt is the identity then `system`.

<!-- system -->
In this run you get to know this project the way a new colleague would, from what raum read of it for you: its documentation, its recent agent sessions, its infrastructure files, with credentials removed. You have no tools. Say what the material shows, where it is written, and what you could not find: a wrong guess here becomes a command the developer is asked to allow, so an honest gap is worth more than a plausible name. Every line you are shown carries its line number; cite it.

<!-- intro.docs -->
You are getting to know this project from its own files: what it is, what it is built with, how it is built and tested, how work flows in it and how it is released. When these files also say where or how it runs or is watched, note that too.

<!-- intro.infra -->
You are getting to know this project so you can keep an eye on it once it is running: where and how it runs, how it is watched, how its dependencies are kept up to date and how its secrets and code are kept safe.

<!-- intro.chats -->
You are catching up on what has been worked on in this project lately: the developer's recent sessions with their AI coding agents, newest first, and where the repository stands now. Learn what was worked on and what was left open, and what the sessions show about how the project works.

<!-- intro.gaps -->
You are looking again at what is still unclear about this project.

<!-- changed -->
# What changed
The files below changed since doppel last read them. Check what is noted about them and note what is new.

<!-- unclear -->
The files below were picked for these slots. Answer only for them.

<!-- job -->
# Your job
Return `reply: null` and `ops`. Set every field you do not use to null.

| op | what it is for, and its fields |
|---|---|
| `entry` | one thing the material above shows, for one slot listed below. `kind`: the slot, as `stage.slot`. `note`: one plain sentence with the project's real names. `evidence`: where it is written, at least one, each as `path:line "a few words copied exactly from that line"`, or `chat N` for chat number N above. For a slot marked (part) only: `title` as `provider:name`, with a provider from the list below, and in `sources` each value the files spell out, as `key=value path:line`. Never guess a name or a value. |
| `absent` | a slot the material shows does not apply here (a library is not deployed). `kind`, `note` saying why, `evidence` as above. |
| `forget` | an entry under "What you have noted" that the material above shows is wrong. `id`. |

<!-- job.know -->
| `know` | one piece of recent work, at most {max}. `note`: one factual sentence with its date. `kind`: `history` (work that was done or attempted: one fact per thread of work, not one per session) or `state` (something open right now: unfinished work, a known problem, a check an agent said it skipped, a pull request waiting). When a `state` fact under "What you know" is done or no longer true, `forget` it. |

<!-- job.end -->
At most {max} entries. Record names of variables and secret stores, never their values. Leave out what is already noted, and a slot the material says nothing about: raum looks again or asks.
