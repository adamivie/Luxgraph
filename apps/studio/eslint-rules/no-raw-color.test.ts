import rule from './no-raw-color.js';
import { createRuleTester } from './rule-tester';

const err = { messageId: 'rawColor' } as const;

createRuleTester().run('luxgraph/no-raw-color', rule, {
  valid: [
    // Token references.
    `const a = { color: vars.color.text.primary };`,
    `const a = style({ border: \`1px solid \${vars.color.border.normal}\` });`,
    // Colour functions built from tokens are not raw.
    `const g = 'rgb(var(--glow-rgb) / calc(0.9 * var(--glow-g)))';`,
    `const g = 'oklch(from var(--c) l c h / 0.5)';`,
    // Hue-less keywords.
    `const a = { color: 'transparent', background: 'currentColor', fill: 'none' };`,
    // Named colours only count inside colour properties.
    `const label = 'red';`,
    `const t = { title: 'white noise' };`,
    // Not hex: too short/long, glued to words, entities, numbers in text.
    `const a = 'issue #12';`,
    `const a = 'abc#fff';`,
    `const a = '#fffff';`,
    `const a = '&#123;';`,
    // Module specifiers are never colours.
    `import x from '#abc';`,
    `const m = import('#fed');`,
    // rgb() with fewer than three literal channels after removing var().
    `const a = 'rgba(var(--c), 0.5)';`,
  ],
  invalid: [
    { code: `const a = '#fff';`, errors: [err] },
    { code: `const a = '#07080B';`, errors: [err] },
    { code: `const a = '#5CB8FF80';`, errors: [err] },
    { code: `const a = { boxShadow: '0 0 4px rgba(0,0,0,0.5)' };`, errors: [err] },
    { code: `const a = 'hsl(120deg 50% 50%)';`, errors: [err] },
    { code: `const a = 'oklch(0.7 0.1 200)';`, errors: [err] },
    { code: `const a = 'color(display-p3 1 0 0)';`, errors: [err] },
    { code: `const a = 'rgba(255, 0, 0, var(--alpha))';`, errors: [err] },
    { code: 'const a = `linear-gradient(#000, ${x})`;', errors: [err] },
    { code: `const a = { color: 'red' };`, errors: [err] },
    { code: `const a = { borderColor: cond ? 'black' : vars.x };`, errors: [err] },
    { code: `const a = { border: '1px solid white' };`, errors: [err] },
    { code: `const a = { 'background-color': 'navy' };`, errors: [err] },
    { code: `el.style.color = 'tomato';`, errors: [err] },
    { code: `el.style.setProperty('outline-color', 'gold');`, errors: [err] },
    { code: `const x = <rect fill="crimson" />;`, errors: [err] },
    { code: `const x = <rect fill={'#123456'} />;`, errors: [err] },
    { code: `const x = <div style={{ color: '#abc' }} />;`, errors: [err] },
    { code: `type C = '#ff00ff';`, errors: [err] },
    {
      code: `const a = { color: 'red', background: '#000' };`,
      errors: [
        { messageId: 'rawColor', data: { found: "'red'" } },
        { messageId: 'rawColor', data: { found: "'#000'" } },
      ],
    },
  ],
});
