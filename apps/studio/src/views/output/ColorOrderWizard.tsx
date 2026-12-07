/**
 * Colour order wizard (09 C.7): lights R, G, B in turn on the target
 * (`output.test_pattern` with `target`), asks what colour was seen,
 * derives the order and applies it with `output.color_order.apply`.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export interface ColorOrderWizardProps {
  readonly controller: string;
  readonly port: number;
  readonly onClose: () => void;
}

export function ColorOrderWizard(_props: ColorOrderWizardProps): ReactNode {
  throw new Error('owner: patch agent');
}
