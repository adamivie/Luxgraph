/**
 * Minimap (07 §8.1, type-coloured): a floating glass panel drawing node
 * blocks coloured by their primary output type and the viewport rectangle on
 * a small canvas; click/drag recentres the viewport. Hidden with `M`.
 *
 * Owner: canvas agent.
 */

import { type ReactElement } from 'react';

import { type EntityId } from '@/model';

import { type Viewport } from '../graphEditorStore';
import { type Rect } from './viewportMath';

export interface MinimapProps {
  readonly blocks: readonly {
    readonly id: EntityId;
    readonly rect: Rect;
    readonly color: string;
    readonly selected: boolean;
  }[];
  readonly bounds: Rect | null;
  readonly viewport: Viewport;
  readonly viewportSize: { readonly w: number; readonly h: number };
  readonly onNavigate: (worldX: number, worldY: number) => void;
}

export function Minimap(_props: MinimapProps): ReactElement {
  throw new Error('owner: canvas agent');
}
