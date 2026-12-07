/**
 * Toolbar + tool buttons (07 §9.2 tools, §11 toolbar toggles): a floating
 * glass toolbar (elevation 3 over the viewport, using the pre-blurred
 * viewport copy) of square raised icon buttons; the active tool carries the
 * LED chip; tooltip shows label + shortcut; `role="toolbar"` with roving
 * tabindex.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface ToolbarProps {
  readonly label: string;
  readonly orientation?: 'horizontal' | 'vertical';
  /** Draw over a 3D viewport (glass uses the viewport copy, 07 §7.2). */
  readonly overViewport?: boolean;
  readonly children: ReactNode;
}

export function Toolbar(_props: ToolbarProps): ReactNode {
  throw new Error('owner: design agent');
}

export interface ToolButtonProps {
  readonly label: string;
  readonly glyph: string;
  readonly shortcut?: string;
  readonly active?: boolean;
  readonly disabled?: boolean;
  /** Reason shown in the tooltip when disabled ("Unlock to move", 07 §9.2). */
  readonly disabledReason?: string;
  readonly onClick: () => void;
}

export function ToolButton(_props: ToolButtonProps): ReactNode {
  throw new Error('owner: design agent');
}
