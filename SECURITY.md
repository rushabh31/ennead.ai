# Security policy

This project can route real-money orders to a broker when an operator turns live trading on. Please treat anything that could send an order, read a broker key or cross a tenant boundary as a security problem.

## Report a vulnerability

Report it privately through [GitHub security advisories](https://github.com/rushabh31/ennead.ai/security/advisories/new). Do not open a public issue. Include the commit, the steps to reproduce and what an attacker gains. You should get a first answer within 7 days.

## In scope

- A way to send a live order, unlock live access or widen live limits without every gate in the live-trading docs holding.
- Reading another tenant's data (row-level security bypass).
- Leaking broker keys, service tokens or session tokens.
- The research worker or a model's output reaching a broker or cash directly.

## Supported versions

Only the latest release and `main` get fixes.
