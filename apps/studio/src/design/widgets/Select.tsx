/**
 * Select / combobox (07 §7.3 family): a raised trigger that opens a
 * `GlassPopover` listbox; typeahead filtering for long lists (IC slugs,
 * colour orders, blend modes); ARIA combobox pattern with
 * `aria-activedescendant`; Escape restores the previous value.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface SelectOption<T extends string> {
  readonly value: T;
  readonly label: string;
  readonly detail?: string;
  readonly disabled?: boolean;
}

export interface SelectProps<T extends string> {
  readonly label: string;
  readonly options: readonly SelectOption<T>[];
  readonly value: T | null;
  readonly onChange: (value: T) => void;
  /** Filter as you type (on for > 12 options by default). */
  readonly searchable?: boolean;
  readonly placeholder?: string;
  readonly disabled?: boolean;
  /** Mixed value of a multi-selection (shown as "—", 07 §6.3). */
  readonly mixed?: boolean;
}

export function Select<T extends string>(_props: SelectProps<T>): ReactNode {
  throw new Error('owner: design agent');
}
