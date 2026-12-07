import { type ReactNode } from 'react';

import * as ui from '../ui.css';

export interface EmptyStateProps {
  readonly title: string;
  /** What arrives next / what the user can do now. */
  readonly next: ReactNode;
  readonly children?: ReactNode;
  readonly actions?: ReactNode;
}

/** An empty view that explains what it is and what arrives next (07 §6.1). */
export function EmptyState({ title, next, children, actions }: EmptyStateProps) {
  return (
    <div className={ui.emptyState}>
      <div className={ui.emptyCard}>
        <h2 className={ui.emptyTitle}>{title}</h2>
        {children !== undefined && <p className={ui.emptyText}>{children}</p>}
        <p className={ui.emptyText}>
          <span className={ui.muted}>Next: </span>
          {next}
        </p>
        {actions !== undefined && <div className={ui.actions}>{actions}</div>}
      </div>
    </div>
  );
}
