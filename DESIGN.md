---
name: Ennead
description: A calm instrument panel for a nine-agent trading crew. Colour says who is acting, fill style says what they are doing, and the human always holds the final call.
colors:
  bg: "#090B10"
  panel: "#12161D"
  panel-2: "#181D26"
  panel-3: "#1F2531"
  pop: "#1B212B"
  text: "#ECEFF4"
  text-2: "#D5DBE3"
  sub: "#A7B0BD"
  dim: "#7F8998"
  accent: "#9B87F5"
  accent-hover: "#B5A6FA"
  accent-ink: "#120D22"
  accent-live: "#F5B544"
  accent-live-hover: "#F9CB78"
  accent-live-ink: "#1F1400"
  blue: "#6EA8FE"
  blue-text: "#9CC3FF"
  green: "#3FB68B"
  green-text: "#62D2A4"
  red: "#F06B6B"
  red-text: "#F79A9A"
  amber: "#F5B544"
  amber-text: "#F7CB7A"
  violet-text: "#C9B8FF"
  teal-text: "#6FD6C4"
  bg-light: "#F5F6F8"
  panel-light: "#FFFFFF"
  panel-2-light: "#F9FAFB"
  panel-3-light: "#F2F4F7"
  text-light: "#101828"
  text-2-light: "#344054"
  sub-light: "#475467"
  dim-light: "#667085"
  accent-light: "#5B45E0"
  accent-light-hover: "#6A55EA"
  accent-live-light: "#B25E09"
  accent-live-light-hover: "#C26A0F"
  blue-text-light: "#1D5BD8"
  green-text-light: "#0B7A53"
  red-text-light: "#C62A2F"
  amber-text-light: "#8F5D06"
  violet-text-light: "#5B45E0"
  teal-text-light: "#0B7D74"
  agent-coordinator: "#D7DCE5"
  agent-news: "#7CC4FF"
  agent-technical: "#5FD4D6"
  agent-quant: "#8E9BFF"
  agent-selector: "#F28DC8"
  agent-challenger: "#F5B544"
  agent-planner: "#FF9C7A"
  agent-monitor: "#5FD6A5"
  agent-reviewer: "#B8D96A"
  agent-gateway: "#8FA3B8"
  agent-you: "#B5A6FA"
typography:
  wordmark:
    fontFamily: "Sora, Inter, system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, sans-serif"
    fontSize: "19px"
    fontWeight: 700
    lineHeight: 1
    letterSpacing: "-0.035em"
  page-title:
    fontFamily: "Sora, Inter, system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, sans-serif"
    fontSize: "clamp(24px, 2.1vw, 30px)"
    fontWeight: 600
    lineHeight: 1.2
    letterSpacing: "-0.022em"
  brief-title:
    fontFamily: "Inter, system-ui, sans-serif"
    fontSize: "clamp(24px, 2.3vw, 32px)"
    fontWeight: 600
    lineHeight: 1.2
    letterSpacing: "-0.022em"
  call-terms:
    fontFamily: "Inter, system-ui, sans-serif"
    fontSize: "22px"
    fontWeight: 600
    lineHeight: 1.25
    letterSpacing: "-0.02em"
  card-title:
    fontFamily: "Inter, system-ui, sans-serif"
    fontSize: "14.5px"
    fontWeight: 600
    letterSpacing: "-0.005em"
  body:
    fontFamily: "Inter, system-ui, sans-serif"
    fontSize: "15px"
    fontWeight: 400
    lineHeight: 1.5
    fontFeature: "tabular-nums"
  control:
    fontFamily: "Inter, system-ui, sans-serif"
    fontSize: "13px"
    fontWeight: 600
  kpi-value:
    fontFamily: "Inter, system-ui, sans-serif"
    fontSize: "clamp(20px, 1.8vw, 26px)"
    fontWeight: 500
    lineHeight: 1.4
    letterSpacing: "-0.02em"
    fontFeature: "tabular-nums"
  caption:
    fontFamily: "Inter, system-ui, sans-serif"
    fontSize: "12px"
    fontWeight: 400
  micro-label:
    fontFamily: "Inter, system-ui, sans-serif"
    fontSize: "10.5px"
    fontWeight: 600
    letterSpacing: "0.1em"
  code:
    fontFamily: "JetBrains Mono, ui-monospace, SFMono-Regular, Menlo, monospace"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.55
rounded:
  xs: "5px"
  sm: "8px"
  md: "10px"
  lg: "12px"
  card: "16px"
  brief: "22px"
  dialog: "20px"
  pill: "999px"
spacing:
  gap-xs: "6px"
  gap-sm: "8px"
  gap-md: "12px"
  gap-lg: "16px"
  card-pad: "16px 18px"
  page-x: "clamp(16px, 2.6vw, 36px)"
  rail: "244px"
  rail-compact: "72px"
  chart-gutter: "108px"
components:
  btn:
    backgroundColor: "{colors.panel-2}"
    textColor: "{colors.text}"
    typography: "{typography.control}"
    rounded: "{rounded.md}"
    height: "38px"
    padding: "0 14px"
  btn-primary:
    backgroundColor: "{colors.accent}"
    textColor: "{colors.accent-ink}"
    rounded: "{rounded.md}"
    height: "38px"
  btn-primary-hover:
    backgroundColor: "{colors.accent-hover}"
  card:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.text}"
    rounded: "{rounded.card}"
    padding: "16px 18px"
  kpi:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.text}"
    rounded: "{rounded.card}"
    padding: "15px 16px 14px"
  pill:
    backgroundColor: "{colors.panel-3}"
    textColor: "{colors.text-2}"
    rounded: "{rounded.pill}"
    padding: "3px 9px"
  field:
    backgroundColor: "{colors.bg}"
    textColor: "{colors.text}"
    rounded: "{rounded.md}"
    height: "40px"
    padding: "8px 11px"
  dialog:
    backgroundColor: "{colors.pop}"
    textColor: "{colors.text}"
    rounded: "{rounded.dialog}"
  agent-glyph:
    rounded: "9px"
    size: "28px"
---

# Design System: Ennead

## Overview

**Creative North Star: "The Crew Console"**

Ennead is the interface for a research desk of nine named agents that propose a trade while one human decides. It reads as a quiet, dense instrument rather than a dashboard of decorations: near-black ink panels (or white paper in the light theme), hairline borders, one accent, and nine agent hues that appear only where an agent is the subject. Numbers are the content. They set in Inter with tabular figures, so columns and tickers never jitter.

The system carries two ideas that every new surface must preserve. First, **colour says who is acting; fill style says what they are doing.** A hue always identifies an actor (one of nine agents, the gateway, or You); a solid fill, tinted fill, hatch or hairline says whether that actor is using a tool, thinking, waiting, idle or done. Second, the **accent says which book you are in.** Violet is the paper book; amber replaces it everywhere when `body.is-live` is set, together with a hazard-striped strip under the top bar. Semantic colours (green, red, amber, blue, teal, violet) carry status and never decorate.

The shipped stylesheet is a verbatim copy of a fixed reference and is the single source of truth for every value below. This document records what it ships; it does not extend it.

**Key Characteristics:**
- Tonal ink on ink: surface layers are separated by 7.5% and 13% white (dark) or navy (light) hairlines, not by heavy shadow.
- One accent at a time (violet paper, amber live), plus a fixed set of semantic tints.
- Inter for everything including numerals, except the wordmark and `.pagehead h1` (Sora 700 and 600); JetBrains Mono only for code blocks and model ids.
- Pill-and-round geometry: 10px controls, 16px cards, 999px pills and tabs, circular glyphs and status dots.
- Pulse, ring and rise are the only animations, all gated by reduced-motion.

### Source of truth and retired systems

`apps/desk-web/src/styles/ennead10.css` is a **sha256-guarded verbatim copy** of the `<style>` block of `docs/design/ennead-v10-reference.html` (Ennead_10). A test (`src/__tests__/ennead10-css.test.ts`) fails if it drifts from the reference. **Never edit it.** The older references (`ennead-reference.html`, `ennead-v7-reference.html`, `ennead-v8-reference.html`) and stylesheets (`ennead.css`, `ennead7.css`, `ennead8.css`) are kept as history and are not imported. New states reuse existing classes; anything the stylesheet cannot express is a change to the reference first, not an override. `apps/desk-web/v2` and `src/styles/vector.css` belong to earlier directions ("Vector", then "Departures") and are **retired**. Do not take tokens, classes or copy from them.

## Colors

Two themes share one set of variable names. The root declares dark; `html[data-theme=light]` overrides. The reference mock boots in light (`S.theme || 'light'`) and sets `data-theme` on `html`; dark is the stylesheet default.

### Surface and ink model

Each surface is a variable, and every line and fill is derived from a single ink triplet so both themes use the same rules.

- **Ink triplet** `--ink`: `255,255,255` in dark, `16,24,40` in light. All hairlines, hover washes and tracks are `rgba(var(--ink), alpha)`.
- **Lines**: `--line` = ink at 7.5% (dark) / 9% (light) for card borders and row dividers; `--line2` = ink at 13% / 17% for controls, dialogs, tooltips.
- **Washes**: hover `.05`, pressed or selected `.09-.1`, tracks `.07`, table head `.02`, row hover `.025`.
- **Surfaces**: `--bg` page; `--panel`/`--surface` card base; `--panel2`, `--panel3` raised steps; `--card` is the card fill (a 180deg `#171C25`-to-`#12161D` gradient in dark, flat white in light); `--pop` for dialogs, tooltips, toasts, chart labels; `--well` (30% black in dark, `#F3F4F7` in light) for inset fields, captions, seg tracks and code; `--chrome` (80% bg / 90% white) with 14px backdrop blur for rail, top bar and bottom nav.
- **Text**: `--strong` (white / `#101828`) for headings and active nav, `--text`, `--text2` for secondary body, `--sub` for supporting copy, `--dim` for labels and timestamps. Light `--dim` is `#667085`.
- **Page glow**: dark body carries three fixed radial washes (violet top-left, green top-right, blue bottom). In live they become amber and red. The light theme removes them entirely.

### Accent

- **Paper accent** (`#9B87F5`, hover `#B5A6FA`, ink `#120D22`; light `#5B45E0`, hover `#6A55EA`, ink white): primary buttons, current nav, focus ring, active tab, scrub fill, pending-count badge. Soft fill `rgba(155,135,245,.14)`, line `.4`.
- **Live accent** (`#F5B544`, hover `#F9CB78`, ink `#1F1400`; light `#B25E09`, hover `#C26A0F`): the same variables re-pointed by `body.is-live`. Every accent usage becomes amber with no markup change. The live strip, the Live nav group dot and the environment switch's Live segment use amber directly.

### Semantic tints

Each has a base, a text tone and a 11-13% background: green `#3FB68B` / `#62D2A4`, red `#F06B6B` / `#F79A9A`, amber `#F5B544` / `#F7CB7A`, blue `#6EA8FE` / `#9CC3FF`, violet text `#C9B8FF`, teal text `#6FD6C4`. The light theme darkens the text tones (green `#0B7A53`, red `#C62A2F`, amber `#8F5D06`, blue `#1D5BD8`, teal `#0B7D74`) to hold contrast on white. Meanings: green positive/filled/target, red negative/stop/danger, amber caution/live/pending, blue information and entry, teal paper environment, violet the crew's own state.

### Agent colours

Nine agents plus two non-agent actors, each with a dark-theme hue and a darker light-theme hue (`c` and `l` in the reference). The hue is applied through a single `--c` variable on the element; glyph chip, feed rule, lane bars, model-card wash and mark dot all derive from it with `color-mix`.

| Role | Dark | Light |
|---|---|---|
| Coordinator | `#D7DCE5` | `#475467` |
| News analyst | `#7CC4FF` | `#1570C9` |
| Technical analyst | `#5FD4D6` | `#0E8A8C` |
| Quant researcher | `#8E9BFF` | `#4F5BD5` |
| Strategy selector | `#F28DC8` | `#C2318A` |
| Challenger | `#F5B544` | `#B26A00` |
| Portfolio planner | `#FF9C7A` | `#D4532A` |
| Position monitor | `#5FD6A5` | `#0F8A5F` |
| Outcome reviewer | `#B8D96A` | `#5E7F12` |
| Gateway (paper or broker) | `#8FA3B8` | `#5B6B7F` |
| You | `#B5A6FA` | `#5B45E0` |

The agent hues are an actor code, not a status code. Order is fixed (it drives the crew mark's dot order and the model-card wash).

### Named Rules

**The Actor-Fill Rule.** Colour says who is acting; fill style says what they are doing. Never encode an action with a hue, and never reuse an agent hue for status.

**The One Accent Rule.** There is exactly one accent in view: violet in paper, amber in live. Anything else coloured is a semantic tint or an agent hue.

**The Paired Tone Rule.** Text on a tint uses the `-t` tone of that colour, never the base. The base colour is for lines, dots and fills.

## Typography

**Wordmark and page title:** Sora (600 for each screen's `.pagehead h1`, 700 for the wordmark), falling back to the UI font. Nothing else uses Sora.
**UI and numerals:** Inter (with `system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", sans-serif`)
**Code:** JetBrains Mono (with `ui-monospace, SFMono-Regular, Menlo, monospace`), used only for `pre` blocks and model-id selects.

**Character:** Inter for everything except the wordmark and page titles (Sora), with a weight-driven hierarchy. `--mono` is defined as an alias of the UI font on purpose: money, prices, times and counts keep Inter with `font-variant-numeric: tabular-nums` (set on `body`), so figures align without a monospace face.

### Hierarchy
- **Page title** (Sora 600, `clamp(24px, 2.1vw, 30px)`, 1.2, -0.022em): the `h1` of each screen's page head; the Desk brief uses `clamp(24px, 2.3vw, 32px)`.
- **Call terms** (600, 22px, 1.25): the proposed trade statement inside the call card.
- **Card title** (600, 14.5px): `.cardhead h2`; slab and step titles 15.5-16px; model card 15px.
- **Body** (400, 15px, 1.5): page default. Row text 14px, feed 13.5px, forms 13px, supporting copy 12-13px in `--sub`/`--dim`.
- **KPI value and quantities** (500, `clamp(20px, 1.8vw, 26px)`, -0.02em): `.kpi .v`; run header ticker and price 26px; table numerals `td.num` 13px; stat values 15px.
- **Control** (600, 13px; 12px small, 14.5px large): buttons, tabs, seg.
- **Micro label** (600, 10.5px, +0.1em to +0.14em, uppercase): table heads, nav group headings, legends, chart zone names, `.sect h3`, `legend`, tags (`.tg`, `.sev`, 10px 700).
- **Code** (400, 12px, 1.55): `pre`, wrap-anywhere in a `--well` box.

Body line length is capped with `max-width: 70ch` on page-head copy and `56ch` in the brief.

### Named Rules

**The Tabular Rule.** All numerals are Inter with tabular figures. Do not introduce a monospace face for data; `--code` is for code only.

**The Weight Ladder Rule.** Hierarchy comes from weight (400, 500, 600, 700) and size, with tight negative tracking only on large text. Uppercase tracking is reserved for the micro-label role.

## Layout

An app shell of a **244px rail** and a fluid work area (`grid-template-columns: 244px minmax(0, 1fr)`). The rail is sticky, full height, `--chrome` with blur, and holds the brand and crew mark, three nav groups (Trading; Agents and research; Administration), and the account block. The work area stacks an optional live strip, a sticky 62px top bar (breadcrumb, command box `Ctrl K`, status chips, crew link, Paper/Live switch), and `main`, which is centred at `max-width: 1680px` with `26px clamp(16px, 2.6vw, 36px) 64px` padding and a 6px `rise` entrance.

Spacing is a gap scale of 6, 8, 12, 16, 22-28 px: 6-8 inside controls and groups, 12 for KPI grids, 16 for card and panel grids and stacks, 22 under page heads, 24-28 inside the brief. Card interiors are `16px 18px` (`.pad`), card heads `14px 18px`, rows `10px 0`, table cells `12px 18px` (6px in `body.compact`).

Grids: `.grid2` is `1.7fr` and `minmax(300px, 1fr)`; `.kpis` is four columns; `.tiles` auto-fills 290px; `.panels` auto-fits 320px; `.roomgrid` is fluid plus a 372px side column; `.opp` rows are a nine-track grid (rank, strategy, two numbers, score, valid, action).

Charts reserve a right **gutter** (`--gut`, 108px; 78px at 760 and below) for axis tags, with the plot inset 14px on the left. Time axis, lanes, scrubber and bands share the same inset so they stay vertically aligned.

### Breakpoints

| Max width | What changes |
|---|---|
| 1320px | Agent Room collapses to one column; the side stack becomes an auto-fit row of 320px panels. |
| 1180px (and above 760px) | Rail shrinks to 72px icon-only: brand text, nav labels, account text and count badges hide; nav groups become hairline dividers; links are 48px wide, 44px tall. |
| 1100px | `.grid2` and the brief go single column; KPIs become two columns; opportunity rows reflow to a three-track card (rank, text, action) with strategy, score and validity spanning. |
| 760px | Rail hidden, floating five-slot **bottom nav** appears (fixed, 20px radius, safe-area aware); breadcrumb, `kbd` and `.hide-sm` hide; chart gutter 78px and chart height 330px; minor chart markers and zone labels hide; phase labels show only for the current phase; lane names lose glyphs; feed hides timestamps; **tables become stacked cards**; form fields go 16px (no iOS zoom) and buttons 44px tall; two-column grids, receipt totals, quad and stepper go single column; toast lifts above the bottom nav. |
| 420px | KPIs become a single column. |

### Table, mobile stacked form

Desktop tables are `.tbl` (horizontal scroll) with 10.5px uppercase heads and right-aligned `num` cells. At 760px and below, every `.tbl` table, `tbody`, `tr` and `td` becomes block; the head is visually hidden (still in the accessibility tree); each row is a card with a divider; each cell is a two-column grid showing its **`data-label`** attribute as the label. Every `td` therefore must carry `data-label`.

## Elevation & Depth

Hybrid, tonal first. At rest, depth is a hairline border plus the card fill; shadows are a soft ambient under the card and glows are reserved for emphasis and state.

### Shadow Vocabulary
- **Card** (`--shadow`: dark `inset 0 1px 0 rgba(255,255,255,.045), 0 18px 40px -28px rgba(0,0,0,.8)`; light `0 1px 2px rgba(16,24,40,.05), 0 1px 3px rgba(16,24,40,.05)`): `.card`, `.kpi`.
- **Primary lift** (`0 8px 24px -10px var(--accent), inset 0 1px 0 rgba(255,255,255,.35)`): primary button; call "yes" is `0 10px 30px -12px`. Light theme drops to `0 1px 2px rgba(16,24,40,.18)`.
- **Call card** (`0 0 0 1px var(--accent-soft), 0 24px 60px -30px var(--accent)`; light uses a 3px soft ring): the single decision surface, plus an accent border and a corner radial wash.
- **Popover** (`0 12px 30px rgba(0,0,0,.5)` tooltip, `0 12px 40px` toast, `0 20px 50px rgba(0,0,0,.6)` bottom nav, `0 40px 120px var(--well)` dialog): floating layers on `--pop`. Light toast is `0 8px 28px rgba(16,24,40,.18)`.
- **Active glow** (`0 0 14px -2px var(--c)` on `.ag.act`; `0 0 8-10px var(--c)` on mark dots; `0 0 14px` on the last candle): marks who is working right now. Removed in light.
- **Glass** (`backdrop-filter: blur(14px)` on rail, top bar, bottom nav; `blur(4px)` on dialog backdrop and chart markers).

### Named Rules

**The Glow-Means-Live Rule.** A coloured glow means something is happening now (an agent working, the latest candle, the live strip). Never use glow as decoration on idle surfaces.

## Shapes

Rounded, with one radius per role: 5px chart tags; 6-7px focus ring, inner seg buttons, chart pills; 8px small buttons; **10px** buttons, inputs, selects, chips, nav; 12px notices, fieldsets, command box, caption inner; 13-14px call buttons and attention items; **16px** cards and KPIs; 18px steps, slabs, model cards; 20px dialog and bottom nav; 22px brief; **999px** pills, tabs, count badges, toast, play and rate buttons, switch. Agent glyphs are 9px squircles (6px extra-small, 13px large); the sigil is an 11px tile; mark dots, avatars, step numbers and status dots are circles.

Borders are always 1px hairlines (`--line`, `--line2`, or an accent/semantic line when meaningful). The only 2px lines are the chart stop line, ghost stop and focus outline. Dashed lines mean "plan, not fact" (target, limit, rung, ghost stop, wait bar); dotted means "last price".

## Components

### Buttons
- **Default `.btn`:** 38px tall, 10px radius, 13px 600, `1px --line2` border on an ink wash (`.05`, `.09` hover), 1px press nudge.
- **Primary:** 180deg gradient `--accent-h` to `--accent`, accent-ink text, lift shadow, `brightness(1.07)` hover. Light theme is flat accent.
- **Danger:** transparent, red border `rgba(240,107,107,.45)`, red-text; fills `--red-bg` on hover.
- **Ghost:** no border, blue-text, 8px side padding.
- **Sizes:** `sm` 32px/8px radius, `lg` 46px/12px radius; 44px minimum at 760px and below. **`.iconbtn`:** 38px square. **Disabled:** 45% opacity.
- **Signature buttons:** `.playbtn` (44px pill, inverted strong-on-bg), `.rbtn` (44px round rate button), `.callbtn` (54px, two-line yes/no for the decision), `.kill` (48px, red gradient; `.off` flips to green).

### Pill, seg, tabs, chip
- **Pill:** 11.5px 600, 999px radius, ink wash by default; variants `mint` (green), `warn` (amber), `bad` (red), `info` (blue), `vio` (violet), `teal`. Used for status and environment.
- **Seg:** inset `--well` track, 10px radius, buttons `aria-pressed`; pressed gets an ink wash and full text.
- **Tabs:** 36px pills with `--line2` border; `aria-pressed="true"` takes accent soft fill, accent line, violet text.
- **Chip:** 36px status or link tile in the top bar; `.attn` uses accent fill. **Env switch:** a seg with teal (Paper) and amber (Live) pressed states.

### Notice
12px radius, blue by default, `warn` amber, `bad` red; tint background, 25-30% border, normal text colour, optional leading icon.

### Field
Grid label (13px 600 `--text2`) over a 40px control on `--well`, 10px radius, `--line2` border, accent border on focus; hint `small` in `--dim`; `.cols` two-column form grid (one column at 760px); `fieldset` with 10.5px uppercase `legend`; checkboxes use the accent via `accent-color`.

### KPI
`.kpi` card: 12px label in `--sub`, 26px value, 12px foot in `--dim`, optional 84x30 sparkline top-right and a 6px segmented `hbar`. Four across, two at 1100px, one at 420px.

### Table
See Layout for the stacked mobile form. Rows hover with a `.025` wash; `td.num` right-aligned 13px; the last row has no border.

### Sigil, agent glyph, crew mark
- **Sigil:** 36px tile with 12px initials in violet by default; `t1` green, `t2` amber, `t3` blue (strategy tier).
- **Agent glyph `.ag`:** 28px squircle (xs 18, lg 40) holding a 15px 1.8-stroke outline icon in `--c`, a 13% tint and a 32% inset ring. `.act` swaps the ring for a full-opacity ring and glow. `.votes` adds a small status dot per voter.
- **Crew mark `.mark`:** a 3x3 grid of 6px dots (5px in the crew chip), one per agent in agent order. States: default faint ink; `on` coloured with glow; `act` coloured, glowing and pulsing (thinking or tool); `idle` coloured at 55% mixed with bg (done).

### Brief, opportunity rows
- **Brief:** the Desk hero card, 22px radius, accent border and corner radial wash, 28px padding, copy left and crew grid right (3x3 `.crewcell` tiles, 2x at 760px). Its `h1 em` renders the second sentence in `--sub`, not italic.
- **Opportunity row `.opp`:** nine-track grid with rank, strategy, `.scorebar` (8px track with a 20% threshold tick), validity, numbers (`.numv`) and actions; compact variant `.opp.c` drops two numeric columns.

### Trade chart and overlays
`.tv` wraps a 400px (330px mobile) `.tvchart` made of absolutely positioned layers over a `.plot`: candles `.bd` (green up, red down, 1.8% wide, glowing last), wicks, price gridlines `.gl`, axis labels `.axl` and time axis `.taxis`, right-gutter price `.tag`s, **zones** (`z-rew`, `z-rew2` green gradients; `z-entry` blue; `z-risk` red; `z-lock` green hatch) with a 9.5px caption, **lines** (`ln-target` dashed green, `ln-stop` solid 2px red, `ln-ghost` dashed faint red, `ln-last` dotted), vertical `vl-limit` and `vl-cursor`, **markers** `.mk` as bordered pills (`mk-entry` blue, `mk-t1` green, `mk-exit` red, `mk-q` accent, `mk-gate` neutral, `mk-ghost`/`mk-v1` dim), leaders `.ldr`, points `.pt`, P and L bubble `.pnl`, bands `.band` and focus band `.band-f`, a `.future` veil, and a 3.125% `.hit` per time slot. Hover or focus on a feed item sets `data-hl` on `.tv`, which dims every overlay to 18% except the matching `k-*` ones. The equity chart uses `.eq`, `.eqline`, `.eqdot`, `.eqanchor` and `.eqtip`.

### Lanes
One 22px row per actor with a name cell (`.lname`, `.on` bold and pulsing glyph) and bars in the actor's `--c`. Fill style is the action: **think** is a 30% tint with a 70% inset outline; **tool** and **answer** are solid; **wait** is 135deg hatching with an outline; **idle** is a 1px faint line; **done** is a 2px neutral line. The legend names each fill.

### Caption
`.caption`: a `--well` strip under the chart, three columns (glyph, text, step buttons), 64px minimum, 13.5px copy and a mono-tone timestamp. It narrates the event under the cursor.

### Call card
The decision surface: `.card.callcard` with accent border, glow and a 22px `.terms` line; a two-column `.quad` of key numbers (15px values with 11px notes); `.votes` agent dots; an `.rr` two-segment risk-reward bar; and two `.callbtn`s (yes primary, no ghost-outlined). Yes is disabled when validation fails.

### Ladder
`.ladder` is a 232px vertical price scale with a 6px spine, dashed `.rung`s (label left, price right, both on `--surface` to interrupt the line), 12px `.knob` markers, a glowing `.nowp` marker; `rung.ghost` is struck through in `--dim`.

### Stepper
`.stepper` (max 860px) of `.step` cards: 44px number column, 40px circle number (`done` green, `cur` accent), title 15.5px, text 13px `--sub`. Single column at 760px.

### Slab
`.slab`: 18px radius card holding a 16px title, a `dl` of 70px terms and descriptions and an action; used for the live-access safety controls.

### Switch
`role="switch"` 44x26 pill, ink wash off, green on, 20px white knob moving 18px; 150ms.

### Dialog, palette, toast
- **Dialog:** native `<dialog>`, `min(620px, 94vw)`, 20px radius, `--pop` surface, sticky `.cardhead`, `rgba(4,5,8,.72)` backdrop with 4px blur, labelled by `#dialogTitle`.
- **Palette:** `.palitem` rows 42px, 10px radius, hover wash, right-aligned hint; opened by the top bar command box.
- **Toast:** fixed bottom-centre 999px pill on `--pop`, `role="status"`, above the bottom nav at 760px.

### Navigation
- **Rail link:** 38px, 10px radius, 14px 500 `--text2`; current (`aria-current`) is a left-to-right accent-soft gradient, an accent inset line and an accent-hover icon. Count badge is an accent pill with the `ring` animation. Group headings are 10.5px uppercase; the Live group is amber with a glowing dot.
- **Bottom nav:** five equal slots, 52px, 10.5px labels, current gets accent-soft fill, optional badge.
- **Icons:** 18px outline SVG (1.6 stroke, round caps), `currentColor`, `aria-hidden`.

## Motion

- `pulse` (1.2-1.6s ease-in-out infinite, opacity 1 to .45 and scale 1 to .8): live dot, working agent dots and glyphs, active lane name.
- `ring` (1.6s ease-out infinite, 0 to 10px accent halo): the pending-decision count badge.
- `rise` (.25s on `main` and .3s on booking events, 6px translate and fade): content entrance.
- Micro transitions: 150ms colour and background on nav, buttons and switch; `.2s` opacity on chart overlays; 100ms 1px press nudge on buttons.
- **Reduced motion:** `@media (prefers-reduced-motion: reduce)` zeroes all transitions and animations and sets `scroll-behavior: auto`. Nothing may depend on motion to be understood.

## Accessibility conventions

- **Focus:** every `:focus-visible` gets a 2px `--accent-h` outline with 2px offset and 6px radius (blue and inset on chart hit-slots). Never remove it.
- **`.sr`:** visually hidden but available text (1px clipped), used for hidden labels, the live announcer `#announce` (`aria-live="polite"`), and for the table head in the stacked form.
- **Skip link:** `.skip` is the first element, jumps to `#main` (a `tabindex="-1"` landmark), appears at the left on focus.
- **Roles and state:** `aria-label` on landmarks (`Main navigation`, `Quick navigation`, `Briefing`); `aria-current` (`page` on nav) for current route and selected role; `aria-pressed` for seg, tabs and env switch; `aria-expanded` on feed rows; `role="switch"` with `aria-checked`; `role="slider"` with `aria-valuemin/max/now/valuetext` for the scrubber; `role="img"` with a label on data graphics; `role="group"` for related controls; `role="status"` for the toast; `aria-hidden` on all decorative icons and glyphs; dialog uses `aria-labelledby`.
- **Never colour-only:** status always has a word (pill text, caption, tag); agent identity always has a glyph shape and a name beside it.
- **Touch:** 44px minimum targets at 760px and below; 16px form text to prevent zoom.

## Do's and Don'ts

### Do:
- **Do** reuse existing classes and variables; compose new states from `--c`, `--accent-soft`, `--well`, `--line`, `--line2`.
- **Do** set the actor hue through `--c` and the action through fill style (tint plus outline thinking, solid tool or answer, hatch wait, hairline idle).
- **Do** let `body.is-live` re-point the accent; write markup that uses `var(--accent)` and `--accent-*` so live works for free.
- **Do** use `-t` text tones for text on tints, and verify in light theme.
- **Do** give every `.tbl` cell a `data-label` and every icon-only control an `aria-label`.
- **Do** keep money, prices and quantities as server-provided strings rendered in tabular Inter.
- **Do** honour reduced motion by relying on the stylesheet's global rule.

### Don't:
- **Don't** edit `ennead10.css` (sha256-guarded), or the reference at `docs/design/ennead-v10-reference.html`.
- **Don't** import from or imitate `apps/desk-web/v2` or `vector.css` (retired).
- **Don't** use an agent hue for status, or a status hue for an agent.
- **Don't** add a second accent, a gradient border, or a new shadow style; use the vocabulary above.
- **Don't** use JetBrains Mono for numbers or data; it is for code only.
- **Don't** put raw hex colours in components; read variables. The only literal hexes in markup are the agent colour table, applied through `--c`.
- **Don't** hide the live strip, the amber accent or the "Live" label to make a live screen look calmer; the environment must always be legible.

### Not canonized (carried by the reference, not endorsed for new surfaces)
- The `.eyebrow` and `.navgroup` small-caps label style is shipped in the reference for page-brief headers and nav groups. Treat it as a defect the reference carries, not a pattern to spread to new sections; table heads, legends and `.sect h3` label roles are the sanctioned uses of the micro-label.
