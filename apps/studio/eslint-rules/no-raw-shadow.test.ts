import rule from './no-raw-shadow.js';
import { createRuleTester } from './rule-tester';

const raw = { messageId: 'rawShadow' } as const;
const fn = { messageId: 'rawFilterFunction' } as const;

createRuleTester().run('luxgraph/no-raw-shadow', rule, {
  valid: [
    `const a = style({ boxShadow: vars.shadow.panel });`,
    'const a = style({ boxShadow: `${vars.shadow.raised}, ${glow}` });',
    `const a = { boxShadow: 'none', filter: 'inherit', backdropFilter: 'unset' };`,
    `const a = { boxShadow: 'var(--shadow-panel), var(--glow)' };`,
    `const a = { boxShadow: 'var(--a, 0 0 1px black)' };`,
    `const x = <g filter="url(#bloom)" />;`,
    `const a = { filter: cond ? vars.f : 'none' };`,
    `el.style.boxShadow = vars.shadow.panel;`,
    // Words that merely contain the names are fine.
    `const help = 'Use the filter box to narrow results';`,
    `const s = 'shadow: 3';`,
    `const t = 'blur(effect)';`,
    `import x from './blur(1).js';`,
  ],
  invalid: [
    { code: `const a = { boxShadow: '0 1px 2px black' };`, errors: [raw] },
    { code: `const a = style({ textShadow: '0 0 2px var(--c)' });`, errors: [raw] },
    { code: `const a = { filter: 'brightness(1.2)' };`, errors: [raw] },
    { code: `const a = { backdropFilter: 'blur(18px)' };`, errors: [raw] },
    { code: `const a = { WebkitBackdropFilter: \`blur(\${r})\` };`, errors: [raw] },
    { code: `const a = { 'box-shadow': 'inset 0 1px 0 var(--hl)' };`, errors: [raw] },
    { code: `const a = { boxShadow: on ? '0 0 4px var(--c)' : 'none' };`, errors: [raw] },
    { code: `el.style.boxShadow = '0 0 1px var(--c)';`, errors: [raw] },
    { code: `el.style.setProperty('backdrop-filter', 'blur(4px)');`, errors: [raw] },
    { code: `const x = <div style={{ filter: 'saturate(2)' }} />;`, errors: [raw] },
    { code: `const x = <g filter="blur(2px)" />;`, errors: [raw] },
    { code: `const css = 'a { box-shadow: 0 0 4px var(--c); }';`, errors: [raw] },
    { code: 'el.style.cssText = `color: x; filter: drop-shadow(0 0 2px ${c})`;', errors: [raw] },
    { code: `const f = 'blur(18px)';`, errors: [fn] },
    { code: `const f = \`drop-shadow(0 0 \${r}px var(--c))\`;`, errors: [fn] },
  ],
});
