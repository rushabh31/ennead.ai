# Deliberate differences from the prototype

Fix wave, CA-29: the desk draws the account's real equity history. The prototype draws an invented
curve and labels it illustrative.

| Difference | How the parity run treats it | Scope |
|---|---|---|
| Plot curve and value axis | The `svg.chart` box is masked in the screenshot | `desk-*`, `performance-*` |
| The same plot showing below a dialog | `svg.chart` is made invisible (a mask box would cover the dialog's buttons) | `dialog-mode-390` only |
| Value axis labels in `#main` text | `svg.chart text[x="1"]` is left out of the text snapshot; date labels are compared | every route; only Desk and Performance have the plot |
| `Illustrative history · USD` is now `History · USD` | One entry in the copy replacement map (`apps/desk-web/e2e/parity.ts`) | that string only |

The chart's `aria-label` also drops "Illustrative" ("Equity over ..."). The parity run does not
compare it. No other mask or replacement was added.
