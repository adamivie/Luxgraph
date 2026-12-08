/**
 * Problems list under the editor (07 §8.11, §21.4): every diagnostic of the
 * current text (reflect) and of the node's build (`shader.status`), errors
 * first, each with a severity glyph, code, `line:col` and message; a roving
 * tabindex list (arrow keys, Enter reveals the span in the editor and focuses
 * it). Count announced politely when it changes.
 *
 * Owner: editor agent.
 */

import { type ReactElement } from 'react';

import { type Diagnostic } from '@/gen/proto';

export interface ShaderProblemsProps {
  readonly diagnostics: readonly Diagnostic[];
  readonly onReveal: (d: Diagnostic) => void;
}

export function ShaderProblems(props: ShaderProblemsProps): ReactElement {
  void props;
  throw new Error('owner: editor agent');
}
