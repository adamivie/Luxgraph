/**
 * Linked-subgraph banner (07 §8.5): "Library graph *Rain* (linked)" with
 * "Edit library…" (opens the library graph itself, editable) and "Unlink"
 * (`set_subgraph` with an inline copy). Both disabled with a reason in Show
 * mode / show lock.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { Button, GLYPHS } from '@/design';
import { type EntityId, type Json, newUlid, readGraphAt, remintGraph } from '@/model';
import { useServices } from '@/shell';

import { graphStoreFor } from '../graphContext';
import { sendGraphOp } from './editAccess';
import * as css from './graphPanels.css';

export interface SubgraphBannerProps {
  readonly host: { readonly graph: EntityId; readonly node: EntityId };
  readonly library: { readonly id: EntityId; readonly name: string };
  readonly disabledReason: string | null;
}

export function SubgraphBanner({ host, library, disabledReason }: SubgraphBannerProps): ReactElement {
  const services = useServices();

  const unlink = async (): Promise<void> => {
    const lib = readGraphAt(services.store.getState().doc.view, { root: library.id, chain: [] });
    if (lib === null) {
      services.toasts.push({ severity: 'warn', message: `Unlink: library graph ${library.name} is gone.` });
      return;
    }
    // The inline copy gets fresh ids so it never collides with the library's (02 §4.3).
    const copy: Json = remintGraph(lib.graph.raw, newUlid);
    const ok = await sendGraphOp(
      services,
      { root: host.graph, chain: [] },
      { op: 'set_subgraph', graph: host.graph, node: host.node, subgraph: { Inline: copy } },
      (inner) => inner,
      `Unlink ${library.name}`,
    );
    if (ok)
      graphStoreFor(services)
        .getState()
        .open({ root: host.graph, chain: [host.node] });
  };

  return (
    <div className={css.banner} role="status">
      <span className={css.lockGlyph} aria-hidden="true">
        {GLYPHS.locked}
      </span>
      <span className={css.bannerTitle}>
        Library graph <strong>{library.name}</strong> (linked): edits here would change every place that uses it.
      </span>
      <Button
        size="compact"
        disabled={disabledReason !== null}
        title={disabledReason ?? 'Open the library graph itself for editing'}
        onClick={() => {
          graphStoreFor(services).getState().open({ root: library.id, chain: [] }, { readOnlyReason: null });
        }}
      >
        Edit library…
      </Button>
      <Button
        size="compact"
        disabled={disabledReason !== null}
        title={disabledReason ?? 'Replace the link by an editable inline copy'}
        onClick={() => void unlink()}
      >
        Unlink
      </Button>
    </div>
  );
}
