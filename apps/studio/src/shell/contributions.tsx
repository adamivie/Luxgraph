/**
 * Views contributed to the shell (docs/dev/M1c-frontend.md §2.3). The shell
 * owns the frame (top bar, docks, inspector panel, status bar); the editors of
 * wave M1c live in `@/views`, which depends on the shell. To keep the module
 * graph acyclic the shell never imports them: `@/routes` provides them through
 * this context. A mode without a contributed view keeps the shell's built-in
 * view; a selection kind without a contributed inspector keeps the built-in
 * inspector (or the hint for kinds the shell does not know).
 */

import { type ComponentType, createContext, type ReactNode, useContext } from 'react';

import { type WorkspaceMode } from '@/state';

import { type SelKind, type SelRef } from './services';

/** Props of a contributed inspector: the primary selection it renders. */
export interface InspectorProps {
  readonly selection: SelRef;
}

export interface InspectorContribution {
  /** Selection kinds this inspector renders (the first contribution that lists a kind wins). */
  readonly kinds: readonly SelKind[];
  readonly component: ComponentType<InspectorProps>;
}

export interface ShellContributions {
  /** Main view per workspace mode (07 §6.2). */
  readonly modes: Readonly<Partial<Record<WorkspaceMode, ComponentType>>>;
  readonly inspectors: readonly InspectorContribution[];
}

export const NO_CONTRIBUTIONS: ShellContributions = { modes: {}, inspectors: [] };

const ContributionsContext = createContext<ShellContributions>(NO_CONTRIBUTIONS);

export function ShellContributionsProvider({
  value,
  children,
}: {
  value: ShellContributions;
  children: ReactNode;
}) {
  return <ContributionsContext value={value}>{children}</ContributionsContext>;
}

export function useShellContributions(): ShellContributions {
  return useContext(ContributionsContext);
}

/** The contributed inspector for `kind`, if any. */
export function inspectorFor(
  contributions: ShellContributions,
  kind: SelKind,
): ComponentType<InspectorProps> | undefined {
  return contributions.inspectors.find((c) => c.kinds.includes(kind))?.component;
}
