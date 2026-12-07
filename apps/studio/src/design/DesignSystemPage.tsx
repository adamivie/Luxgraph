import { Link } from '@/router';

import * as css from './DesignSystemPage.css';
import { tokens } from './tokens';

interface Swatch {
  readonly name: string;
  readonly value: string;
}

/** Flattens `tokens.color` into `group.key` swatches, in declaration order. */
export function colorSwatches(): Swatch[] {
  const out: Swatch[] = [];
  const walk = (prefix: string, node: unknown): void => {
    if (typeof node === 'string') {
      out.push({ name: prefix, value: node });
      return;
    }
    if (typeof node === 'object' && node !== null) {
      for (const [key, child] of Object.entries(node)) walk(prefix ? `${prefix}.${key}` : key, child);
    }
  };
  walk('', tokens.color);
  return out;
}

/**
 * Living design-system page (07 §7.7, route `/design`). Every swatch's label is
 * its `tokens.ts` value (VD-1 DOM check). Owner: design-system agent, who adds
 * the elevation ladder, widget state matrix, glow/motion/bloom demos and the
 * low-FX / CVD toggles.
 */
export default function DesignSystemPage() {
  return (
    <div className={css.page}>
      <header className={css.header}>
        <h1 className={css.title}>Design system</h1>
        <Link to="/">Back to Studio</Link>
      </header>
      <section aria-labelledby="ds-colors" className={css.section}>
        <h2 id="ds-colors" className={css.sectionTitle}>
          Colour tokens
        </h2>
        <ul className={css.swatchGrid}>
          {colorSwatches().map((s) => (
            <li key={s.name} className={css.swatch} data-token={`color.${s.name}`}>
              <span className={css.chip} style={{ background: s.value }} aria-hidden="true" />
              <span className={css.swatchName}>{s.name}</span>
              <code className={css.swatchValue} data-token-value>
                {s.value}
              </code>
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}
