/**
 * Quick-fix menu (02 §19): the fixes of one diagnostic as menu items; choosing
 * one sends its `commands` (ready `cmd.apply` items from the engine) as one
 * envelope labelled with the fix label.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type GraphQuickFix } from '@/model';

export interface QuickFixMenuProps {
  readonly fixes: readonly GraphQuickFix[];
  readonly anchor: HTMLElement;
  readonly onClose: () => void;
}

export function QuickFixMenu(_props: QuickFixMenuProps): ReactElement {
  throw new Error('owner: panels agent');
}
