# CITATIONS.md

Citing a source is not the same as understanding it. This doc covers
both — how to cite, and the explanation requirement that actually
proves the citation isn't just a copy-paste with a link attached.

---

## The rule

**If you used code, a pattern, or a non-trivial idea from Stack
Overflow, documentation, GitHub, AI, or anywhere else that isn't
something you came up with yourself — you cite it, AND you write up,
in your own words, what it does and why you used it.**

A citation with no writeup doesn't satisfy this. The writeup is the
actual point.

### What needs a writeup (and what doesn't)

| Needs a writeup | Doesn't |
|---|---|
| A function, pattern, or structural approach copied or closely adapted from somewhere else | A one-line syntax reminder ("how does a Python f-string work again") |
| Anything that shaped a design decision (e.g. "we used `try/finally` for socket cleanup because...") | Looking up a standard library function's signature |
| Code you don't fully understand yet but are using anyway | Fixing a typo or renaming a variable |

If you're not sure which side of that line something falls on, write
it up — the cost of over-explaining is a few extra minutes; the cost
of under-explaining is the whole point of this policy failing quietly.

### What a good writeup actually contains

1. **Where it came from.** A link, a doc page, "Claude explained X,"
   whatever the real source is.
2. **What it does and why, in your own words.** Not a paraphrase of
   the docs — if you can only restate what the source said, that's a
   sign you don't actually understand it yet. Go back and work through
   it before merging.
3. **Why this approach, if there was an alternative.** This is the
   real test. Someone who only copied the code usually can't name what
   else they considered and rejected. If you can't answer this, that's
   a signal to slow down, not to skip the question.

### Where the writeup goes

**In the PR description**, tied to the specific change, not buried in
a commit message. The reviewer should be able to read the writeup and
ask one real follow-up question before approving — that's the actual
review bar, not just "does it build."

---

## `SOURCES.md`

While PR writeups are the detailed, in-context record, `SOURCES.md` at
the repo root is the running summary — someone skimming the whole
project later shouldn't have to dig through PR history to see what was
used where.

Format:

```markdown
## <file or feature>
- **Source:** <link / "Claude" / "Pyro5 docs" / etc.>
- **What it's for:** <one line>
- **PR:** <link to the PR with the full writeup>
```

Update it as part of the same PR that introduces the cited code — not
in a batch at the end of the project. A citation added three sprints
late, from memory, is a citation nobody can actually verify anymore.

---

## Missing a citation

Per the course's own policy (CS 3700), a missing citation is treated
as claiming work you didn't fully do yourself — automatic zero,
regardless of code quality, no matter how good the implementation is.
This repo holds itself to the same standard internally: an uncited,
unexplained external source blocks a merge, full stop, independent of
whether the code itself works.

---

## See also

`AI_POLICY.md` for where agentic AI tools are and aren't allowed in
the first place.
