# Visual goldens (07 §7.11)

Screenshot tests for VD-1…VD-10 live here (`*.spec.ts`, Playwright project
`visual`). Goldens are written to `__screenshots__/` next to each spec. They are
pixel-compared (≤ 0.1 % differing pixels), and font rasterisation, fallback
fonts, Skia and SwiftShader output differ between machines, so goldens are
generated and checked **only inside the pinned Playwright image**
(`mcr.microsoft.com/playwright:v<@playwright/test version>-noble`), the same
image the CI `studio-e2e` job runs in:

```sh
pnpm e2e:docker                                         # check (e2e + visual)
pnpm e2e:docker:update                                  # regenerate goldens
```

Both need Docker. Plain `pnpm e2e` on a host is fine for the functional e2e
project, but visual results on a host are not authoritative. Update goldens
only in the same change as the token/recipe change that motivates them.

`design.spec.ts` covers the design-system goldens against `/design?frozen`
(the synthetic waveform stopped, so glows and meters show fixed values):
VD-1 tokens and contrast, VD-2 elevation, VD-3 widget state matrices, VD-4
data-driven glow (and no DOM writes while the engine is frozen), VD-6 low-FX,
VD-7 viewport-copy glass against CSS `backdrop-filter`, VD-8 motion, and VD-10
(axe-core, state glyphs, CVD palette). VD-5 (bloom compositor) and VD-9
(per-mode workspace screenshots) belong to the viewport and shell work.
