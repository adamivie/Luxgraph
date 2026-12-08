/**
 * The WGSL code editor panel for `user.shader:` nodes (07 §8.11), contributed
 * through `PARAM_PANELS` (`../inspector/paramPanels.ts`, hides `source`):
 * build banner (`ShaderBuildBanner`), toolbar (Apply, auto-apply toggle,
 * flavour chip, problems count, expand to the large editor), the CodeMirror
 * editor (`ShaderCodeEditor`, loaded with `React.lazy` so CodeMirror stays out
 * of the main chunk), and the problems list (`ShaderProblems`). Reflected
 * params render below as the inspector's ordinary rows (the descriptor comes
 * from `graph.node_types`), so they re-reconcile after each apply.
 *
 * Read-only (show lock, show mode, inline subgraph: engine gap X1) keeps the
 * editor browsable with the reason shown; nothing is sent.
 *
 * Owner: editor agent.
 */

import { type ReactElement } from 'react';

import { type ParamPanelProps } from '../inspector/paramPanels';

export function ShaderEditorPanel(props: ParamPanelProps): ReactElement {
  void props;
  throw new Error('owner: editor agent');
}
