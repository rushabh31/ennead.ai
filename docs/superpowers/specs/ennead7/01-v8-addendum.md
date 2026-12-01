# Ennead_8 addendum (lead, 2026-12-01)

The user supplied Ennead_8 after the five v7 designs were written. **Ennead_8 replaces Ennead_7 as the build target.** Everything in docs 00 and A–E still applies; read every "v7" path in them as the v8 path below.

| | v7 (superseded target) | v8 (build target) |
|---|---|---|
| Reference | `docs/design/ennead-v7-reference.html` (sha256 `86f1a326…5413`) | `docs/design/ennead-v8-reference.html` (sha256 `41c90a0e0451aa49394f671183791da7819a890221c97d2d687623d4924c1863`) |
| Stylesheet | `apps/desk-web/src/styles/ennead7.css` (`0c45b37e…`) | `apps/desk-web/src/styles/ennead8.css` (sha256 `81821c66d914283c4f6a23b1bf98553d42846a97dff9726b1a721db67e9a1959`) |

The app imports `ennead8.css` only. The v3 and v7 files stay untouched as history, and all four are guarded by `.claude/hooks/guard-paths.sh`. E's new sha test pins the v8 reference and `ennead8.css`, and asserts that nothing imports `ennead.css` or `ennead7.css`.

## What v8 adds over v7 (58 diff lines; no new data, no new functions)

The additions are a phone-layout and shell polish pass. Each one is assigned to an area below.

| # | Change in v8 | Exact source | Owner |
|---|---|---|---|
| 1 | **Mobile brand** `<a class="mbrand" id="mbrand" href="#desk" aria-label="Ennead home">` placed first in `header.top`, filled by `syncChrome` with `markHTML(null)+'<b>Ennead</b>'`. CSS: hidden by default, flex at ≤760px. | `.mbrand` CSS; header markup; `syncChrome` | E (shell) |
| 2 | **"Ask the desk" floating button** `<button class="fab" data-do="search" aria-label="Ask the desk">` (chat-bubble icon path `M4 5h16v11H10l-5 4v-4H4z M8.5 10.5h.01 M12 10.5h.01 M15.5 10.5h.01`, label `<span class="lbl">Ask the desk</span>`). It sits after `nav.bottomnav`, outside `.shell`, and opens the same Ask dialog as `.cmd` and Ctrl/Cmd+K. At ≤760px it becomes a 52px icon-only circle above the bottom nav; `.cmd` is hidden there, so the FAB is the only phone entry point to Ask. `main{padding-bottom:96px}` keeps content clear of it. | `.fab` CSS; body markup | E (shell + Ask) |
| 3 | **Top bar on phones**: `.top{flex-wrap:nowrap}`, `.topright{margin-left:auto;flex-wrap:nowrap}`; the "N decisions waiting" chip gains `hide-sm` (`<a class="chip attn hide-sm" href="#room">`). | `topstats` | E |
| 4 | **Desk strip on phones**: a 2-column grid; `.grow` hidden; the button spans both columns. `.qhead h1{font-size:20px!important}`. | CSS only | B (verify the DOM order matches so the grid lands right) |
| 5 | **Run head on phones**: a 2-column grid; `.inst` and the Flatten button span both columns; `.grow` and the instrument sigil are hidden; tick and price shrink to 22px. | CSS only | C |
| 6 | **Room top bar on phones**: grid; the run select in row 1 col 1; "New research run" in row 1 col 2; the view `.seg` spans row 2 as four equal buttons (min-height 38px). | CSS only | C (owns `room()` and the view switch) |
| 7 | **Drag handles on phones**: smaller `.drag`. `.ctlrow .jump{margin-left:0}`. | CSS only | C |
| 8 | **Crew view on phones**: `.cflow` becomes a block, the connector SVG and `#cchips` are hidden, columns stack, `.csay` clamps to 4 lines. **Copy change:** the Crew card subtitle now reads "Work moves through five stages. Each card shows what that agent is thinking as of {time} ET. Select one for its reasoning and evidence." (was "Work flows left to right…"). D's link-routing effect must skip measuring when `.clinks` is `display:none`. | CSS + `teamMarkup` | D |
| 9 | **Studio on phones**: the Studio grid gets class `studiogrid` (`<div class="grid2 studiogrid" style="grid-template-columns:minmax(220px,.7fr) minmax(0,1.9fr)">`), which collapses to one column at ≤760px. | `studio` | E (take `screens/studio.tsx` for this one-class change) |
| 10 | **Opportunity rows ≤1100px**: rank, instrument and state pill are pinned to row 1 (`.opp>.rank`, `.opp>.o-inst`, `.opp>.pill`). | CSS only | B (verify the radar/opportunity DOM order has `.pill` as a direct child of `.opp`) |
| 11 | General phone tightening: `fieldset{min-width:0}`, `.pagehead` margin, `.sumbar .grow` hidden, `.evhead` alignment, `.cardhead`/`.pad` padding. | CSS only | Covered by the stylesheet swap; each owner checks its screens at 390px |

## Tests each owner adds for v8
- Parity at 390×844 (phone) for Desk, Room (Live, Story, Crew, Evidence), Studio and the shell (mbrand + FAB present; `.cmd` hidden; attn chip hidden).
- E: the FAB opens the Ask dialog and returns focus to the FAB on close; Ctrl/Cmd+K still works.
- D: on phones the Crew view draws no connectors and no measurement errors are thrown.
