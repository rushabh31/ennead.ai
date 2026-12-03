import type { Metadata } from 'next';
import Link from 'next/link';
import type { CSSProperties } from 'react';
import { agentColors } from '@/components/brand';
import { EnneadIcon } from '@/components/logo';

export const metadata: Metadata = {
  title: { absolute: 'Ennead · Your autonomous AI trading team' },
  description: 'Nine AI agents find candidates, research and challenge every trade; deterministic Rust executes inside your limits. Open source, MIT.',
};

const repo = 'https://github.com/rushabh31/ennead.ai';
const base = process.env.NEXT_PUBLIC_BASE_PATH ?? '';

const crew: [keyof typeof agentColors, string, string][] = [
  ['coordinator', 'Coordinator', 'Schedules bounded research from your mandate and a frozen market snapshot.'],
  ['news', 'News analyst', 'Checks release timing and whether the news is actually new.'],
  ['technical', 'Technical analyst', 'Measures trend and liquidity from the versioned feature service.'],
  ['quant', 'Quant researcher', 'Estimates payoff and downside with deterministic scenario tools.'],
  ['selector', 'Strategy selector', 'Explains the ranking that Rust has already computed.'],
  ['challenger', 'Challenger', 'Looks for whatever would break the trade.'],
  ['planner', 'Portfolio planner', "Writes the sized proposal; the size must equal Rust's preview."],
  ['monitor', 'Position monitor', 'Explains the open position after the entry fills.'],
  ['reviewer', 'Outcome reviewer', 'Reconciles the outcome against the ledger once the position closes.'],
];

const steps = ['You set the limits', 'Research', 'Challenge', 'Trade'];

const pillars = [
  ['The crew finds the candidates', 'Every session it scans liquid names, filters on price, liquidity and spread, calibrates each strategy on the stock’s own history and watches only what shows an edge. You never type a symbol.'],
  ['Code decides, not the model', 'Agents only propose. Deterministic Rust scores, sizes against your mandate, runs every risk gate and either refuses or sends the order.'],
  ['Every step on the record', 'Stops, targets and exits are supervised; each fill is booked once into a balanced double-entry ledger, and every decision can be replayed.'],
  ['Paper first, live behind gates', 'The built-in simulator and Alpaca paper need no real money. Live trading is off unless an operator flag, five access steps and your typed GO LIVE all hold.'],
];

const GitHubIcon = () => (
  <svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor" aria-hidden="true">
    <path d="M12 .5a11.5 11.5 0 0 0-3.64 22.41c.58.1.79-.25.79-.56v-2c-3.2.7-3.88-1.37-3.88-1.37-.53-1.33-1.28-1.69-1.28-1.69-1.05-.72.08-.7.08-.7 1.16.08 1.77 1.19 1.77 1.19 1.03 1.77 2.7 1.26 3.36.96.1-.75.4-1.26.73-1.55-2.55-.29-5.24-1.28-5.24-5.69 0-1.26.45-2.28 1.19-3.09-.12-.29-.52-1.46.11-3.05 0 0 .97-.31 3.17 1.18a11 11 0 0 1 5.77 0c2.2-1.49 3.17-1.18 3.17-1.18.63 1.59.23 2.76.11 3.05.74.81 1.19 1.83 1.19 3.09 0 4.42-2.69 5.39-5.26 5.68.41.36.78 1.06.78 2.14v3.17c0 .31.21.67.8.56A11.5 11.5 0 0 0 12 .5Z" />
  </svg>
);

export default function HomePage() {
  return (
    <main className="relative flex-1 overflow-hidden">
      {/* Banner backdrop: indigo and mint glows over a dot grid */}
      <div aria-hidden="true" className="pointer-events-none absolute inset-0 -z-10">
        <div className="absolute -left-40 -top-24 size-[560px] rounded-full bg-[radial-gradient(closest-side,rgba(129,140,234,0.28),transparent)] dark:bg-[radial-gradient(closest-side,rgba(129,140,234,0.22),transparent)]" />
        <div className="absolute -right-40 top-10 size-[560px] rounded-full bg-[radial-gradient(closest-side,rgba(87,191,155,0.2),transparent)] dark:bg-[radial-gradient(closest-side,rgba(87,191,155,0.14),transparent)]" />
        <div className="absolute inset-0 bg-[radial-gradient(rgba(16,24,40,0.12)_1px,transparent_1px)] bg-[size:22px_22px] [mask-image:linear-gradient(to_bottom,black,transparent_70%)] dark:bg-[radial-gradient(rgba(255,255,255,0.08)_1px,transparent_1px)]" />
      </div>

      <section className="mx-auto flex max-w-5xl flex-col items-center px-6 pb-10 pt-20 text-center">
        <div className="flex items-center gap-5">
          <EnneadIcon size={84} className="drop-shadow-[0_10px_30px_rgba(91,69,224,0.45)]" />
          <h1 className="text-6xl font-bold tracking-[-0.04em] sm:text-7xl">Ennead</h1>
          <span className="hidden overflow-hidden rounded-lg border border-fd-primary/50 text-sm font-semibold tracking-[0.14em] sm:flex">
            <span className="bg-fd-primary px-2 py-1 text-fd-primary-foreground">AI</span>
            <span className="px-2 py-1 text-fd-primary">AGENTS</span>
          </span>
        </div>
        <p className="mt-6 text-2xl text-fd-muted-foreground sm:text-3xl">
          Your <span className="font-semibold text-fd-primary">autonomous</span> trading team
        </p>
        <ol className="mt-6 flex flex-wrap items-center justify-center gap-2 text-sm">
          {steps.map((s, i) => (
            <li key={s} className="flex items-center gap-2">
              {i > 0 && <span className="text-fd-muted-foreground">→</span>}
              <span
                className={
                  'rounded-full border px-3 py-1 ' +
                  (i === 0 ? 'border-fd-primary/60 bg-fd-primary/10 text-fd-primary' : 'border-fd-border bg-fd-card text-fd-muted-foreground')
                }
              >
                {s}
              </span>
            </li>
          ))}
        </ol>
        <p className="mt-8 max-w-2xl text-lg text-fd-muted-foreground">
          Nine AI agents find candidates, research and challenge every trade. Deterministic Rust checks, sizes,
          executes and books it, inside limits you set. Open source and local-first.
        </p>
        <div className="mt-8 flex flex-wrap justify-center gap-3">
          <a
            href={repo}
            className="inline-flex items-center gap-2 rounded-xl bg-fd-primary px-5 py-3 font-semibold text-fd-primary-foreground shadow-lg shadow-fd-primary/25 transition hover:opacity-90"
          >
            <GitHubIcon /> Star on GitHub
          </a>
          <Link
            href="/docs/getting-started/run-locally"
            className="inline-flex items-center rounded-xl border border-fd-border bg-fd-card px-5 py-3 font-semibold transition hover:bg-fd-accent"
          >
            Run it locally
          </Link>
          <Link href="/docs" className="inline-flex items-center rounded-xl px-5 py-3 font-semibold text-fd-primary hover:underline">
            Read the docs →
          </Link>
        </div>
      </section>

      <section className="mx-auto max-w-6xl px-6 pb-20">
        <div className="overflow-hidden rounded-2xl border border-fd-border bg-fd-card shadow-2xl shadow-black/10">
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src={`${base}/ennead-desk-hd-light.gif`} alt="The Ennead desk: the crew researching inside your limits, each agent's status live" className="block w-full dark:hidden" />
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src={`${base}/ennead-desk-hd-dark.gif`} alt="" className="hidden w-full dark:block" />
        </div>
        <p className="mt-3 text-center text-sm text-fd-muted-foreground">
          The desk on a paper account replaying fixture data.
        </p>
      </section>

      <section className="mx-auto grid max-w-5xl gap-4 px-6 pb-20 sm:grid-cols-2">
        {pillars.map(([title, body]) => (
          <div key={title} className="rounded-2xl border border-fd-border bg-fd-card p-6">
            <h3 className="text-lg font-semibold">{title}</h3>
            <p className="mt-2 text-fd-muted-foreground">{body}</p>
          </div>
        ))}
      </section>

      <section className="mx-auto max-w-5xl px-6 pb-20">
        <h2 className="text-center text-3xl font-bold tracking-tight">The crew</h2>
        <p className="mt-2 text-center text-fd-muted-foreground">Nine roles on Python and LangGraph. They propose; they never move money.</p>
        <div className="mt-8 grid gap-3 sm:grid-cols-3">
          {crew.map(([key, name, job]) => (
            <div key={key} className="rounded-xl border border-fd-border bg-fd-card p-4">
              <div className="flex items-center gap-2 font-semibold">
                <span className="size-2.5 rounded-full" style={{ background: agentColors[key], boxShadow: `0 0 10px ${agentColors[key]}` } as CSSProperties} />
                {name}
              </div>
              <p className="mt-1.5 text-sm text-fd-muted-foreground">{job}</p>
            </div>
          ))}
        </div>
      </section>

      <section className="mx-auto max-w-3xl px-6 pb-20">
        <h2 className="text-center text-3xl font-bold tracking-tight">Run it in three commands</h2>
        <p className="mt-2 text-center text-fd-muted-foreground">Docker and Rust, on the built-in simulator. No broker account or model key needed.</p>
        <pre className="mt-6 overflow-x-auto rounded-xl border border-fd-border bg-fd-card p-5 text-left font-mono text-sm leading-relaxed">
          <code>{`git clone ${repo}.git && cd ennead.ai
cargo run -p deskctl --locked -- init
docker compose -f deploy/compose.yaml -f deploy/compose.build.yaml \\
  up -d --wait --build`}</code>
        </pre>
        <p className="mt-3 text-center text-sm text-fd-muted-foreground">
          Then open the one-use setup link that <code>init</code> prints. Guides for{' '}
          <Link className="text-fd-primary hover:underline" href="/docs/getting-started/paper-trading">Alpaca paper</Link> and{' '}
          <Link className="text-fd-primary hover:underline" href="/docs/getting-started/live-trading">Alpaca live</Link>.
        </p>
      </section>

      <section className="mx-auto max-w-5xl px-6 pb-16">
        <div className="flex flex-col items-center gap-4 rounded-2xl border border-fd-primary/30 bg-fd-primary/5 p-10 text-center">
          <EnneadIcon size={48} />
          <h2 className="text-2xl font-bold tracking-tight">Open source, MIT licensed</h2>
          <p className="max-w-xl text-fd-muted-foreground">
            Rust engine, Python crew, React UI and PostgreSQL with row-level security. Issues and pull requests welcome.
          </p>
          <div className="flex flex-wrap justify-center gap-3">
            <a href={repo} className="inline-flex items-center gap-2 rounded-xl bg-fd-primary px-5 py-2.5 font-semibold text-fd-primary-foreground hover:opacity-90">
              <GitHubIcon /> rushabh31/ennead.ai
            </a>
            <a href={`${repo}/blob/main/CONTRIBUTING.md`} className="inline-flex items-center rounded-xl border border-fd-border bg-fd-card px-5 py-2.5 font-semibold hover:bg-fd-accent">
              Contribute
            </a>
          </div>
        </div>
      </section>

      <footer className="border-t border-fd-border px-6 py-8 text-center text-sm text-fd-muted-foreground">
        <p>
          Research software. No outcome is guaranteed and nothing here is investment advice. Paper trading is the default; Alpaca
          live is gated and has never been exercised against the real service.
        </p>
        <p className="mt-2">
          MIT License · <a className="hover:text-fd-foreground" href={repo}>GitHub</a> ·{' '}
          <Link className="hover:text-fd-foreground" href="/docs">Docs</Link>
        </p>
      </footer>
    </main>
  );
}
