# Visual goldens (07 §7.11)

Screenshot tests for VD-1…VD-10 live here (`*.spec.ts`, Playwright project
`visual`). Goldens are written to `__screenshots__/` next to each spec by
`pnpm e2e:update` and are generated on Linux/Chromium (the CI e2e job runs on
`ubuntu-latest`). Update goldens only in the same change as the token/recipe
change that motivates them.

`design.spec.ts` covers the design-system goldens against `/design?frozen`
(the synthetic waveform stopped, so glows and meters show fixed values):
VD-1 tokens and contrast, VD-2 elevation, VD-3 widget state matrices, VD-4
data-driven glow (and no DOM writes while the engine is frozen), VD-6 low-FX,
VD-7 viewport-copy glass against CSS `backdrop-filter`, VD-8 motion, and VD-10
(axe-core, state glyphs, CVD palette). VD-5 (bloom compositor) and VD-9
(per-mode workspace screenshots) belong to the viewport and shell work.
