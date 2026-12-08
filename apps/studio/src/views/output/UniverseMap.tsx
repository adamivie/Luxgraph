/**
 * Universe map (07 §11.4): one row per universe a controller sends, spans
 * drawn across the 512 channels in their prop's swatch, overlaps striped red
 * (S0806). Click (Enter) a span to read its address; double-click
 * (Shift+Space) lights its first pixel through walk.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

import { type UniverseSpanInfo } from '@/gen/proto';
import {
  effectiveEmitterOrder,
  grouped,
  hasUniverses,
  SWATCH_COUNT,
  universeLayout,
  type UniverseRow,
  universeRows,
} from '@/model';
import { useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import { lookupPixel } from './address';
import { useOutputStoreApi } from './outputContext';
import * as css from './output.css';
import { swatchColor } from './swatch';
import { usePatchData } from './usePatchData';

export interface UniverseMapProps {
  readonly controller?: string;
}

export function spanLabel(row: UniverseRow, s: UniverseSpanInfo, propName: string | null): string {
  const last = s.first_channel + s.len - 1;
  return `U${String(row.universe)} ch ${String(s.first_channel)}–${String(last)}: ${propName ?? 'unknown prop'}${
    s.conflict ? ', overlaps another run' : ''
  }`;
}

export function UniverseMap({ controller }: UniverseMapProps): ReactNode {
  const services = useServices();
  const output = useOutputStoreApi();
  const doc = useStageDoc();
  const data = usePatchData();
  const swatchOf = new Map<string, number>();
  effectiveEmitterOrder(doc).forEach((e, i) => {
    if ('Prop' in e) swatchOf.set(e.Prop, i % SWATCH_COUNT);
  });
  const models = data.controllers.filter(
    (m) => (controller === undefined || m.controller.id === controller) && hasUniverses(m.controller),
  );
  if (models.length === 0)
    return (
      <p className={css.hint}>
        {controller === undefined
          ? 'No controller sends universes.'
          : 'This controller streams bytes (DDP); it has no universes. Its ports show byte ranges instead.'}
      </p>
    );
  if (data.summary === null)
    return <p className={css.hint}>The universe map appears when the engine answers patch.summary.</p>;

  const inspect = (pixel: number): void => {
    void lookupPixel(services, doc, pixel).then((r) => {
      if (r.kind === 'addr') output.getState().setReadout({ text: r.text, tone: 'info' });
      else if (r.kind === 'unpatched') output.getState().setReadout({ text: r.text, tone: 'warn' });
    });
  };
  const walk = (pixel: number): void => {
    void lookupPixel(services, doc, pixel).then((r) => {
      if (r.kind !== 'addr') return;
      output.getState().setReadout({ text: r.text, tone: 'info' });
      const prop = r.addr.prop ?? null;
      if (prop !== null && r.addr.prop_node !== null && r.addr.prop_node !== undefined)
        output.getState().setWalk({ prop, node: r.addr.prop_node });
    });
  };

  return (
    <div className={css.body}>
      {models.map((m) => {
        const summary = m.summary;
        const layout = universeLayout(m.controller);
        const width = layout?.channelsPerUniverse ?? 512;
        const rows = summary === null ? [] : universeRows(summary);
        const conflicts = rows.reduce((n, r) => n + r.conflicts, 0);
        return (
          <section key={m.controller.id} aria-label={`${m.controller.name} universes`}>
            <div className={css.panelHeader}>
              <h3 className={css.panelTitle}>{m.controller.name}</h3>
              <span className={css.muted}>
                {rows.length} universe{rows.length === 1 ? '' : 's'}
                {conflicts > 0 ? ` · ${String(conflicts)} overlapping spans` : ''}
              </span>
            </div>
            {rows.length === 0 ? (
              <p className={css.muted}>Nothing is patched to this controller yet.</p>
            ) : (
              <div role="list" aria-label={`${m.controller.name} universe rows`}>
                <div className={css.uniScale} aria-hidden>
                  <span />
                  <span className={css.uniScaleTicks}>
                    <span>1</span>
                    <span>{Math.round(width / 2)}</span>
                    <span>{width}</span>
                  </span>
                  <span />
                </div>
                {rows.map((row) => (
                  <div key={row.universe} className={css.uniRow} role="listitem">
                    <span className={css.uniLabel}>U{row.universe}</span>
                    <span className={css.uniTrack}>
                      {row.spans.map((s) => {
                        const name = s.prop === null ? null : (doc.props[s.prop]?.name ?? s.prop);
                        const label = spanLabel(row, s, name);
                        return (
                          <button
                            key={`${String(s.first_channel)}-${String(s.first_pixel)}`}
                            type="button"
                            className={css.uniSpan}
                            data-conflict={s.conflict || undefined}
                            style={{
                              left: `${String(((s.first_channel - 1) / width) * 100)}%`,
                              width: `${String((s.len / width) * 100)}%`,
                              ...(s.conflict
                                ? {}
                                : { background: swatchColor(s.prop === null ? 0 : (swatchOf.get(s.prop) ?? 0)) }),
                            }}
                            aria-label={label}
                            title={label}
                            onClick={() => {
                              inspect(s.first_pixel);
                            }}
                            onDoubleClick={() => {
                              walk(s.first_pixel);
                            }}
                            onKeyDown={(e) => {
                              if (e.key === ' ' && e.shiftKey) {
                                e.preventDefault();
                                walk(s.first_pixel);
                              }
                            }}
                          />
                        );
                      })}
                    </span>
                    <span className={css.uniUse}>
                      {grouped(row.used)}/{width}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </section>
        );
      })}
    </div>
  );
}
