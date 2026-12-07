/**
 * Import flow (07 §9.6): file drop / Import… → detect format (M1: CSV/JSON
 * points; xLights formats are refused by the engine with a clear message,
 * M1e deviation) → options (units, scale, axis mapping) → dry run
 * (`cmd.apply {dry_run: true}`) → review (report + 3D ghost diff) → apply
 * as one undo entry → frame the new content.
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

export interface ImportDialogProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly file?: File;
}

export function ImportDialog(_props: ImportDialogProps): ReactNode {
  throw new Error('owner: stage agent');
}
