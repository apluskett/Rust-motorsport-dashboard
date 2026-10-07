# AI_POLICY.md

This project is both a capstone deliverable and a learning project. The
rules below exist to make sure the second thing doesn't get sacrificed
for the first — if nobody on the team can explain how a piece of code
works, it doesn't matter how good it looks running.

---

## The core rule

**If you can't explain a piece of code out loud, unaided, you don't
merge it.** Everything else in this document is just the practical
machinery for making that true and checkable, not a list of rules to
work around.

---

## Where agentic AI tools are and aren't allowed

This is scoped by *what the code is*, not by which tool touched it.

### Not allowed: agentic/autocomplete AI on core logic

No Claude Code, no Copilot "accept all," no agentic autocomplete
sessions on:

- `backend/src/race_state/` — all validation and plausibility checks
- `backend/src/simulation/` — the Monte Carlo engine
- Anything implementing or touching the reliability/fallback thesis

This is the part of the project that's actually being learned and
actually being defended. If an agent writes it, the person "responsible"
for it can't defend it, and that's a real liability in a capstone
defense, not just a learning-integrity issue.

**Explanatory/Socratic AI use is explicitly fine here** — working
through a concept with Claude, having it explain a bug, having it push
back and ask questions instead of handing over code, is the intended
use of AI for this part of the project. The line is "AI helped me
understand," not "AI wrote it for me."

### Allowed, with review: agent-assisted boilerplate

Dockerfiles, CI config, README/docs scaffolding, migration file
templates — low-risk, low-learning-value code where agent assistance
is reasonable. Still needs a teammate's review before merge, and still
needs the explanation requirement below if it's more than trivial
boilerplate.

### Always fine

- Searching docs, Stack Overflow, GitHub source
- Asking AI (or a teammate, or the professor) to explain a concept,
  review your code, or help debug
- Using AI to catch mistakes in code you wrote yourself

---

## What's never fine, regardless of tool

- Pasting an entire assignment/file in and copying the full response
  back without working through it yourself
- Submitting code you can't explain, whether it came from AI, Stack
  Overflow, or a teammate
- Treating a citation as a substitute for understanding — citing
  something you copy-pasted without reading is not compliance with
  this policy

---

## See also

`CITATIONS.md` for how to actually document sources and AI assistance
in PRs and in `SOURCES.md`.
