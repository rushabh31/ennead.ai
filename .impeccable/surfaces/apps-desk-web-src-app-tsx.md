---
version: 1
slug: "apps-desk-web-src-app-tsx"
primary_target: "apps/desk-web/src/App.tsx"
related_targets: ["apps/desk-web/src/screens/room.tsx","apps/desk-web/src/room/TapePanel.tsx"]
---

## Scope

The whole desk web app (`apps/desk-web`): all 15 screens restyled, plus the live trade view that replaces the Agent Room tape. Visitor mode: Operate. Audience: everyday investors on desktop and phone equally (PRODUCT.md). Content, routes and behaviour of every screen stay; the look is replaced.

## Direction contract

THESIS: A trade is a journey. The agents file a flight plan (route to the target, a diversion at the stop, an arrival time), and the user watches the actual track against it live. The category default it refuses: a grey dashboard of disconnected cards with a chart that shows only what already happened.

OWN-WORLD: Night navy shell (#0B1B33 ground, #11264A panels, #24406E hairlines), white ink (#F4F6FA) and cool secondary ink (#9FB0CC). Amber (#F2B33D) means planned and needs attention: route, next waypoint, scheduled, questions. Cyan (#49B6E5) means actual and live: the price track, in-flight agents. Green (#3CCB8C) gain, red (#E5484D) loss and stop. Barlow for all reading text with tabular numerals; Barlow Condensed in tracked capitals only for board labels and statuses. Rounded 10–12 px panels, no shadows, one-pixel rules.

STORY: The user sees where the trade is, where it is planned to go, and what would divert it, then which agent did what and why, then answers any question the agents ask, and can pause or flatten at any moment.

FIRST VIEWPORT: Top bar with product wordmark, primary tabs (Desk, Opportunities, Agent Room, Orders, Receipts, Mandates, More), PAPER pill, Flatten and Pause agents on the right. Under it a status strip: instrument and price, open gain, position, next waypoint, arrival-by time. Left two-thirds: the route chart (candles as the actual track, dotted amber planned route to the target, red diversion line at the stop, time limit), live commentary underneath. Right third: the agent board (time, agent, status) and the if-on-schedule / if-diverted plan card, then any question. The signature move is the route chart plus the agent board.

FORM: Departures, flight trackers and airport departure boards; position 1 on my ordered list (the IMPECCABLE'S PICK card, chosen by the user over the assigned direction). seed: 4b64733af3d30cbe

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance

## Carried disciplines

- State is never colour alone: solid line active, dashed awaiting approval, faint ghost superseded, struck cancelled. Board statuses are words (DEPARTED, IN FLIGHT, SCHEDULED, DELAYED, DIVERTED).
- Chart markers take size from a fixed importance ramp: decision, then order, then observation.
- Every chart rule is one device pixel.
- On a phone the live trade owns the whole screen; the next open trade is one swipe away.

## Open decisions

- Product name: placeholder "Agent Desk" until the owner names it.
- A light "day board" theme is required by the plan; derive it from this world after the dark build lands.
- Plan revisions, agent questions and per-agent status events need the new stream events from the v2 backend plan; until then the view draws from today's trace events and marks the question panel as a preview.
