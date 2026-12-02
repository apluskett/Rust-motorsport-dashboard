# VIDEO_PLAN.md

Shot list and edit plan for the 5-minute recorded demo. Cut in DaVinci
Resolve. Runtime target 5:00, with credits after it.

Requirements being met: 4 to 7 minutes, 1080p, intro / overview /
features / demo / conclusion, a credits section, CC BY-NC 4.0.

---

## Timeline

| In | Out | Len | Section | On screen | Source |
|---|---|---|---|---|---|
| 0:00 | 0:10 | 10s | Title | Cover slide | Deck still |
| 0:10 | 0:45 | 35s | Introduction | The two constraints | Deck still |
| 0:45 | 1:30 | 45s | Project overview | Four containers | Deck still + `docker compose ps` |
| 1:30 | 2:15 | 45s | Implementation | Three validation layers | Deck still |
| 2:15 | 2:30 | 15s | Demo: stack | Terminal, all four healthy | Screen capture |
| 2:30 | 3:30 | 60s | Demo: the race | Dashboard, replay running | Screen capture |
| 3:30 | 4:15 | 45s | Demo: fault injection | **Split screen** | Screen capture |
| 4:15 | 4:30 | 15s | Demo: kill a container | Terminal + dashboard | Screen capture |
| 4:30 | 5:00 | 30s | Conclusion | Limits and next steps | Deck stills |
| 5:00 | 5:25 | 25s | Credits + licence | Credits card | Made in Resolve |

Runtime to the end of the conclusion: **5:00**. Credits sit outside it,
which the brief allows.

---

## The shot that carries the whole video

**3:30 to 4:15, fault injection, must be a split screen.**

The claim is that five bad messages were rejected while the dashboard
kept running. If the terminal and the dashboard are shown one after the
other, nobody can tell the dashboard did not freeze in between. Both have
to be visible at the same time or the claim is not demonstrated.

Layout: dashboard full frame, terminal scaled to about 35% in the lower
right with a thin border. In Resolve that is a Transform on the terminal
clip (Zoom ~0.35, Position down and right) and a Stroke in the Inspector.

Record the two sources separately, start both recordings before running
the sender, and line them up in the edit on the first `nack` appearing.

---

## What to record

Record everything at 1920×1080, 30fps. Several takes of each; the good
one is usually the third.

1. **`docker compose ps`** with all four containers healthy. 15 seconds.
2. **The dashboard** with the replay running, 2 to 3 minutes of it. You
   only need 60 seconds in the cut, so record plenty and choose a stretch
   where predictions visibly change.
3. **The dashboard, again**, while the fault sender runs. Start this
   recording first.
4. **The terminal**, same run, `py src/Ingestion/send_faults.py --pause 3`.
   This is shot 3's partner in the split screen.
5. **`docker kill msd-backend`**, then `docker compose ps` showing the
   database still healthy, then the backend back up.

Before recording: close everything else, silence notifications, pause
OneDrive, raise the terminal font so it reads at half size on screen.

**Record the voiceover separately, after the picture is cut.** Narrating
live means one stumble costs the whole take. A scratch pass to time the
edit, then a clean pass over the finished cut.

---

## Deck stills

Export the deck as PNGs at 1920×1080 and drop them straight on the
timeline. Do not screen-record the slides: stills are sharper and you can
hold them for exactly the length you want.

Slides used: cover, problem, architecture, safety, limits, close.

---

## Narration beats

Keep it to roughly 110 words a minute. Full script is in
`DEMO_SCRIPT.md`; these are the lines each section has to land.

- **0:10** A race team makes pit decisions under time pressure. The
  information has to be on screen while the pit window is still open.
  Two seconds, and it cannot crash mid-race.
- **0:45** Four containers. Python reads the F1 feed, Rust processes and
  serves, Postgres stores. Split for fault isolation, not for scale.
- **1:30** Three layers of checking. No unsafe code at compile time, a
  contract check per message, and a plausibility check that needs
  history.
- **2:30** A recorded São Paulo race at ten times speed. Nothing here is
  a page refresh.
- **3:30** Five bad messages on one connection. Watch the dashboard on
  the left while the terminal rejects each one.
- **4:15** Backend killed. Database still healthy, data still there.
- **4:30** What we would build next.

---

## Resolve setup

- **Project settings**: 1920×1080, 30fps, to match the captures.
- **Fairlight**: Voice Isolation on the narration track, then Normalize
  to about −16 LUFS. Speech should sit well above the room.
- **Deliver**: H.264, MP4, 1080p, quality Automatic Best. A 5-minute
  export lands around 150 to 300 MB.
- Keep a 0.5s dip to black between the deck sections and the demo so the
  change of pace reads.

---

## Credits card

Appears after 5:00, held about 25 seconds.

```
Memory-Safe Motorsport Strategy Dashboard
MSU Denver · Computer Science Capstone · Fall 2026

Zack Ellis
Alex Pluskett
Jose Ocampo

Faculty advisor: [name]

Race data via FastF1
Built with Rust, Python, PostgreSQL and Docker

This work is licensed under
Creative Commons Attribution-NonCommercial 4.0 International
CC BY-NC 4.0 · creativecommons.org/licenses/by-nc/4.0/
```

Put the CC logo on the card if you can find the official badge. The
licence line has to be legible, so 28px or larger at 1080p.
