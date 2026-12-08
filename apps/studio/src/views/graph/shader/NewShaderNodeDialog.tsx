/**
 * "New shader node" (07 §8.2): opened from the palette entry and the canvas
 * context menu; a glass dialog with the three flavour templates (Field, Pixel,
 * Image) as raised cards with a preview of each template's head, name field,
 * Create (Enter) / Cancel (Escape). Creates the node with `add_shader_node`
 * at the palette's drop position as a ghost (07 §4.5), selects it and focuses
 * its code editor.
 *
 * Owner: editor agent.
 */

import { type ReactElement } from 'react';

import { type GraphTarget } from '@/model';

export interface NewShaderNodeDialogProps {
  readonly target: GraphTarget;
  /** Canvas position for the new node. */
  readonly pos: readonly [number, number];
  readonly onClose: () => void;
}

export function NewShaderNodeDialog(props: NewShaderNodeDialogProps): ReactElement {
  void props;
  throw new Error('owner: editor agent');
}
