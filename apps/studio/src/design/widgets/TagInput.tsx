/**
 * Tag chips with autocomplete (07 §9.3 "tags (chips with autocomplete)"):
 * removable chips in a shallow well, an input that suggests existing tags,
 * validation `[a-z0-9_\-/.]+` (03 tags) with inline error, Backspace removes
 * the last chip.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface TagInputProps {
  readonly label: string;
  readonly tags: readonly string[];
  readonly suggestions: readonly string[];
  readonly onChange: (tags: readonly string[]) => void;
  readonly disabled?: boolean;
}

export function TagInput(_props: TagInputProps): ReactNode {
  throw new Error('owner: design agent');
}
