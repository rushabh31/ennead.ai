# Live runbook

Short notes for running the Alpaca live worker. The gate itself is described in `CLAUDE.md` ("Live orders are gated, not banned") and in the docs under Live trading. **Alpaca live has never been exercised against the real service**: everything below is verified against local mocks only.

## Exits-only: what the operator flag does

- `DESK_LIVE_TRADING=enabled` on the API and the worker allows live entries (with the other gate conditions).
- **Flag off = stops, exits, cancels and flatten only.** A live worker started without the flag still serves existing live exposure: it routes protective stops, target and time-stop exits, cancels and flatten, and books fills. It never sends an entry, it cancels working live entries, and unlock stays refused. With nothing exposed it idles.
- The flag is therefore **not a full kill switch**. The hard stop is **stopping the live worker**. A stopped worker sends nothing at all; an open position is then left on the stop already resting at the venue, and nothing moves, replaces or supervises that stop until a worker runs again.

## The partly filled entry window

On a real venue a protective sell stop cannot rest while the entry buy for the same symbol is still working: Alpaca refuses it as a potential wash trade. So while an entry is partly filled and its remainder still works, **the shares already bought have no resting stop at the venue**. This is by design of the venue, not a fault to page on by itself.

What the desk does about it:

- After **30 seconds** of filled shares without a venue stop, the supervisor cancels the remainder of the entry. Once the cancel lands, the stop for the filled shares is placed.
- **On worker shutdown**, before the lease is released, the worker queues and sends the cancel of every unsent or working entry of the accounts it holds (reason "worker stopping"), on Alpaca paper and Alpaca live alike. Shares the venue filled in the meantime are booked and protected by the next worker to take the lease.
- A worker that is killed (no clean shutdown) sends no cancel: the entry keeps working at the venue and the filled shares stay without a stop until a worker runs again. Restart the worker, or cancel the order at the venue by hand.

If the window does not close (an `uncovered_quantity` break stays open), check that the entry cancel reached the venue and that the stop was accepted afterwards.
