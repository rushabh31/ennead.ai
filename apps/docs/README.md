# Ennead docs

Documentation site for the Agent Trading Desk, built with [Fumadocs](https://fumadocs.dev) (Next.js) and styled with the Ennead theme.

```bash
cd apps/docs
pnpm install --frozen-lockfile
pnpm dev            # http://localhost:3000/docs
pnpm build          # static build, fails on any MDX error
pnpm types:check
```

## Layout

- `content/docs/<section>/*.mdx`: pages. Each section's `meta.json` sets page order, title and icon. Icon names must be canonical lucide names (`require('lucide-react').icons`).
- `app/global.css`: Ennead theme. It maps the DESIGN.md tokens onto Fumadocs' `--color-fd-*` variables (light is the default, dark is under `.dark`). It does not import `apps/desk-web/src/styles/ennead10.css`, which stays frozen.
- `components/brand.tsx`: the nine-agent mark and the `<Agent name="quant">` colour chip for MDX.
- `components/mdx.tsx`: components available in MDX without imports (Callout, Cards, Tabs, Steps, Files, Accordions, TypeTable, Agent).

## Writing rules

- Quote frontmatter values: `title: "..."`. A colon in an unquoted value breaks the build.
- Put `<`, `{` and `}` in backticks in prose. `<=` outside code breaks the build.
- Inside a component, leave blank lines around markdown blocks (lists, fences, tables).
- Internal links use absolute `/docs/...` paths.
- Code and `contracts/` are the source of truth; label anything only in the spec as design intent.
