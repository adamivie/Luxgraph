/**
 * Living design-system section for the WGSL shader editor (07 §8.11,
 * docs/dev/M1c-B3.md §3.10): the syntax roles on the editor well with their
 * worst contrast over every surface the editor sits on (enforced by
 * `contrast.test.ts`), and the build banner state matrix (GPU rejection with
 * the last good version, black, invalid stored source, suspected GPU loss,
 * CPU backend). Design-only copy; the editor itself lives in
 * `views/graph/shader`. Static, so deterministic under `?frozen`.
 *
 * Owner: editor agent.
 */

import { type ReactNode } from 'react';

import { contrastCases, SYNTAX_TEXT } from '../contrast';
import { GlassPanel } from '../glass/GlassPanel';
import { tokens } from '../tokens';
import { Button } from '../widgets/Button';
import { StatusBanner, type StatusBannerTone } from '../widgets/StatusBanner';
import * as css from './page.css';
import * as sh from './shaderSection.css';

type Role = (typeof SYNTAX_TEXT)[number];
type Piece = readonly [Role, string] | string;

/** A short shader in the template style, one array per line. */
const SAMPLE: readonly (readonly Piece[])[] = [
  [
    ['directiveMarker', '//!'],
    ' ',
    ['directive', 'lux.param'],
    ' ',
    ['definition', 'gain'],
    ' ',
    ['punctuation', ':'],
    ' ',
    ['type', 'f32'],
    ' ',
    ['punctuation', '='],
    ' ',
    ['number', '1'],
    ' ',
    ['directive', 'range'],
    ['punctuation', '('],
    ['number', '0'],
    ['punctuation', ', '],
    ['number', '4'],
    ['punctuation', ')'],
    ' ',
    ['directive', 'label'],
    ['punctuation', '('],
    ['string', '"Gain"'],
    ['punctuation', ')'],
  ],
  [['comment', '// Two-colour gradient across the stage.']],
  [
    ['attribute', '@field'],
    ' ',
    ['keyword', 'fn'],
    ' ',
    ['function', 'shade'],
    ['punctuation', '('],
    ['variable', 'ctx'],
    ['punctuation', ':'],
    ' ',
    ['prelude', 'FieldCtx'],
    ['punctuation', ') -> '],
    ['type', 'vec4f'],
    ' ',
    ['punctuation', '{'],
  ],
  [
    '  ',
    ['keyword', 'let'],
    ' ',
    ['definition', 't'],
    ' ',
    ['punctuation', '='],
    ' ',
    ['builtin', 'fract'],
    ['punctuation', '('],
    ['variable', 'ctx'],
    ['punctuation', '.'],
    ['variable', 'uv'],
    ['punctuation', '.'],
    ['variable', 'x'],
    ' ',
    ['punctuation', '+'],
    ' ',
    ['prelude', 'lux_frame'],
    ['punctuation', '.'],
    ['variable', 'time'],
    ['punctuation', ');'],
  ],
  [
    '  ',
    ['keyword', 'return'],
    ' ',
    ['builtin', 'mix'],
    ['punctuation', '('],
    ['variable', 'params'],
    ['punctuation', '.'],
    ['variable', 'color'],
    ['punctuation', ', '],
    ['invalid', 'colour_b'],
    ['punctuation', ', '],
    ['definition', 't'],
    ['punctuation', ') * '],
    ['variable', 'params'],
    ['punctuation', '.'],
    ['variable', 'gain'],
    ['punctuation', ';'],
  ],
  [['punctuation', '}']],
];

/** The worst contrast of a syntax role over the editor's surfaces. */
function worstRatio(role: Role): number {
  const ratios = contrastCases()
    .filter((c) => c.text === `syntax.${role}`)
    .map((c) => c.ratio);
  return ratios.length === 0 ? 0 : Math.min(...ratios);
}

function renderPiece(piece: Piece, key: number): ReactNode {
  if (typeof piece === 'string') return piece;
  const [role, text] = piece;
  return (
    <span key={key} className={role === 'invalid' ? `${sh.ink[role]} ${sh.squiggle}` : sh.ink[role]}>
      {text}
    </span>
  );
}

interface BannerDemo {
  readonly state: string;
  readonly tone: StatusBannerTone;
  readonly glyph: string;
  readonly title: string;
  readonly detail: string;
  readonly actions: readonly string[];
}

/** One banner per build state (abridged copy of `model/shader/status.ts`). */
const BANNERS: readonly BannerDemo[] = [
  {
    state: 'rejected_last_good',
    tone: 'warn',
    glyph: '⚠',
    title: 'Last good version running — the GPU rejected this version',
    detail: 'GPU pipeline rejected shader: invalid workgroup size.',
    actions: ['Show problem'],
  },
  {
    state: 'rejected_black',
    tone: 'error',
    glyph: '⛔',
    title: 'Renders black — the GPU rejected this version',
    detail: 'No earlier version has run in this engine session, so nothing can stand in for it.',
    actions: ['Show problem'],
  },
  {
    state: 'invalid',
    tone: 'error',
    glyph: '⛔',
    title: 'The stored source does not compile — the node renders black',
    detail: 'Fix the errors listed below and apply; nothing older is kept for a source loaded this way.',
    actions: ['Show problem'],
  },
  {
    state: 'suspect',
    tone: 'warn',
    glyph: '⚠',
    title: 'Suspected of losing the GPU — renders black until enabled',
    detail: 'This shader was running when the GPU was lost. Enable it to build it on the GPU again.',
    actions: ['Enable'],
  },
  {
    state: 'cpu_backend',
    tone: 'info',
    glyph: 'ⓘ',
    title: 'The engine renders on the CPU — shader nodes are GPU-only and render black',
    detail: 'Retry the GPU once a device is available; the shader builds as soon as the engine is on a GPU.',
    actions: ['Retry GPU'],
  },
];

/** Syntax roles and build banners of the WGSL editor. */
export function ShaderEditorSection() {
  return (
    <GlassPanel
      id="ds-shader-editor"
      title="WGSL editor · syntax · build banners"
      actions={<span className={css.note}>worst contrast over well and nested glass · AA ≥ 4.5:1</span>}
    >
      <div className={css.stack}>
        <pre className={sh.code} data-testid="shader-sample" aria-label="WGSL syntax sample">
          {SAMPLE.map((line, i) => (
            <span key={i}>
              {line.map(renderPiece)}
              {'\n'}
            </span>
          ))}
        </pre>
        <ul className={sh.roles} data-testid="shader-syntax-roles">
          {SYNTAX_TEXT.map((role) => (
            <li key={role} className={sh.role} data-token={`color.syntax.${role}`}>
              <span className={sh.ink[role]}>{role}</span>
              <span className={sh.ratio}>
                {tokens.color.syntax[role]} · {worstRatio(role).toFixed(1)}:1
              </span>
            </li>
          ))}
        </ul>
        <div className={sh.banners} data-testid="shader-banner-matrix">
          {BANNERS.map((b) => (
            <StatusBanner
              key={b.state}
              tone={b.tone}
              glyph={b.glyph}
              title={b.title}
              actions={b.actions.map((a) => (
                <Button key={a} size="compact">
                  {a}
                </Button>
              ))}
            >
              {b.detail}
            </StatusBanner>
          ))}
        </div>
      </div>
    </GlassPanel>
  );
}
