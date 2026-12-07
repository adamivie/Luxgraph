import { contrastRatio, parseColor } from '../color';
import { surfaces } from '../contrast';
import { GlassPanel, RaisedCard } from '../glass/GlassPanel';
import { glassFloating, glassPanel } from '../recipes.css';
import { tokens } from '../tokens';
import { cx } from '../widgets/types';
import * as css from './page.css';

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

const base0 = parseColor(tokens.color.base[0]).rgb;

/** Contrast of an opaque swatch against base.0 ("—" for translucent tokens, which are surfaces, not ink). */
function contrastOnBase(value: string): string {
  const c = parseColor(value);
  return c.alpha < 1 ? '—' : `${contrastRatio(c.rgb, base0).toFixed(1)}:1`;
}

/** VD-1: every colour token with its name, `tokens.ts` value and contrast on base.0. */
export function ColorTokens() {
  return (
    <GlassPanel
      id="ds-tokens"
      title="Colour tokens"
      actions={<span className={css.note}>value · contrast on base.0</span>}
    >
      <ul className={css.swatchGrid}>
        {colorSwatches().map((s) => (
          <li key={s.name} className={css.swatch} data-token={`color.${s.name}`}>
            <span className={css.swatchChip} style={{ background: s.value }} aria-hidden="true" />
            <span className={css.swatchName}>{s.name}</span>
            <code className={css.swatchValue} data-token-value>
              {s.value}
            </code>
            <span className={css.swatchContrast}>{contrastOnBase(s.value)}</span>
          </li>
        ))}
      </ul>
    </GlassPanel>
  );
}

const TEXT = ['primary', 'secondary', 'muted'] as const;

/** Text tokens against every surface (07 §7.7 contrast ratios; enforced by contrast.test.ts). */
export function ContrastTable() {
  const rows = surfaces();
  return (
    <GlassPanel id="ds-contrast" title="Text contrast" actions={<span className={css.note}>WCAG AA ≥ 4.5:1</span>}>
      <table className={css.contrastTable}>
        <thead>
          <tr>
            <th scope="col">Surface</th>
            {TEXT.map((t) => (
              <th key={t} scope="col">
                text.{t}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((s) => (
            <tr key={s.name}>
              <td>{s.name}</td>
              {TEXT.map((t) => (
                <td key={t}>{contrastRatio(parseColor(tokens.color.text[t]).rgb, s.rgb).toFixed(2)}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </GlassPanel>
  );
}

/** Type specimen (prototype "Type"): UI, mono with tabular figures, Show size. */
export function Typography() {
  return (
    <GlassPanel id="ds-type" title="Type">
      <div className={css.stack}>
        <p className={css.typeSample.display}>Roofline · Chase on kick</p>
        <p className={css.typeSample.body}>Inter 13 — compact UI text for dense Build and Arrange views.</p>
        <p className={css.typeSample.mono}>128.00 BPM · 4/4 · bar 017.3 · U 1–14 · 2,380 px</p>
        <p className={css.typeSample.show}>SHOW 36</p>
      </div>
    </GlassPanel>
  );
}

/** VD-2: the five elevation levels side by side over a fixed bloom backdrop. */
export function ElevationLadder() {
  return (
    <GlassPanel
      id="ds-elevation"
      title="Elevation ladder"
      actions={<span className={css.note}>blur · fill · border · shadow</span>}
    >
      <div className={css.ladder} data-testid="elevation-ladder" data-elevation="canvas">
        <div className={css.ladderBloom} aria-hidden="true" />
        <div
          className={cx(css.ladderItem, css.wellBox)}
          style={{ left: 24, top: 24, width: 150, height: 96 }}
          data-elevation="well"
        >
          <p className={css.ladderTitle}>−1 Well</p>
          <p className={css.ladderMeta}>inset · {tokens.color.well.fill}</p>
        </div>
        <div
          className={cx(glassPanel, css.ladderItem)}
          style={{ left: 200, top: 96, width: 250, height: 180 }}
          data-elevation="panel"
        >
          <p className={css.ladderTitle}>1 Panel</p>
          <p className={css.ladderMeta}>blur {tokens.blur.panel} · glass.fill</p>
          <RaisedCard className={css.ladderItem} style={{ left: 14, top: 70, width: 170 }} data-elevation="raised">
            <p className={css.ladderTitle}>2 Raised</p>
            <p className={css.ladderMeta}>no own blur</p>
          </RaisedCard>
        </div>
        <div
          className={cx(glassFloating, css.ladderItem)}
          style={{ right: 28, top: 36, width: 220, padding: 16 }}
          data-elevation="floating"
        >
          <p className={css.ladderTitle}>3 Floating</p>
          <p className={css.ladderMeta}>popovers · blur {tokens.blur.popover}</p>
          <p className={css.ladderMeta}>Menus and sheets sit highest, with the brightest edge.</p>
        </div>
        <p className={css.ladderMeta} style={{ position: 'absolute', left: 24, bottom: 14 }}>
          0 Canvas · {tokens.color.base[1]}
        </p>
      </div>
    </GlassPanel>
  );
}
