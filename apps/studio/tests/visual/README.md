# Visual goldens (07 §7.11)

Screenshot tests for VD-1…VD-10 live here (`*.spec.ts`, Playwright project
`visual`). Goldens are written to `__screenshots__/` next to each spec by
`pnpm e2e:update` and are generated on Linux/Chromium (the CI e2e job runs on
`ubuntu-latest`). Update goldens only in the same change as the token/recipe
change that motivates them.
