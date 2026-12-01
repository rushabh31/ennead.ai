"""Autonomous trader team (v2 plan, Track A).

Agents decide what to do; code decides what is allowed. Every effect is a tool call, every tool
is allow-listed per role, and every Trade Plan is checked against an envelope built only from
numbers the deterministic Rust tools returned. Opt-in: with DESK_AUTONOMOUS_TEAM=enabled the job dispatcher
hands paper full-team fixture runs to the team (`dispatch.py`); otherwise nothing here runs.
"""
