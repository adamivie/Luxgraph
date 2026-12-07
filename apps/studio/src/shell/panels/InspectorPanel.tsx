/**
 * Inspector (07 §6.3, M1 subset): properties of the selected track or
 * controller. Editing beyond the mixer arrives with the M1c editors.
 */

import { createElement } from 'react';

import { ColorChip, StatusChip } from '@/design';

import { inspectorFor, useShellContributions } from '../contributions';
import { healthChip, useDeviceHealth } from '../engine/useDevices';
import { useControllers, useGraphs, useTracks } from '../engine/useDoc';
import { useShellUi } from '../services';
import * as ui from '../ui.css';
import * as css from './panels.css';

function Props({ rows }: { rows: readonly (readonly [string, string])[] }) {
  return (
    <dl className={css.props}>
      {rows.map(([k, v]) => (
        <div key={k} style={{ display: 'contents' }}>
          <dt className={css.propKey}>{k}</dt>
          <dd className={css.propValue} title={v}>
            {v}
          </dd>
        </div>
      ))}
    </dl>
  );
}

function ControllerInspector({ id }: { id: string }) {
  const c = useControllers().find((x) => x.id === id);
  const health = useDeviceHealth().get(id);
  if (c === undefined) return <p className={css.hint}>This controller no longer exists.</p>;
  const chip = healthChip(health?.state ?? null, c.enabled);
  return (
    <>
      <div className={ui.row}>
        <h3 className={ui.emptyTitle}>{c.name}</h3>
        <StatusChip state={chip.state} label={chip.label} />
      </div>
      <Props
        rows={[
          ['Protocol', c.protocol],
          ['Endpoint', c.endpoint],
          ['Ports', String(c.ports)],
          ['Output', c.enabled ? 'Enabled' : 'Disabled'],
          ['Reasons', health === undefined || health.reasons.length === 0 ? '—' : health.reasons.join(', ')],
          ['Id', c.id],
        ]}
      />
    </>
  );
}

export function InspectorPanel() {
  const selection = useShellUi((s) => s.selection);
  const tracks = useTracks();
  const graphs = useGraphs();
  const contributions = useShellContributions();
  const Contributed = selection === null ? undefined : inspectorFor(contributions, selection.k);
  let body;
  if (selection === null) {
    body = <p className={css.hint}>Select a track, controller or graph to see its properties.</p>;
  } else if (Contributed !== undefined) {
    body = createElement(Contributed, { selection });
  } else if (selection.k === 'track') {
    const t = tracks.find((x) => x.id === selection.id);
    body =
      t === undefined ? (
        <p className={css.hint}>This track no longer exists.</p>
      ) : (
        <>
          <div className={ui.row}>
            <ColorChip color={t.color} size={12} lit />
            <h3 className={ui.emptyTitle}>{t.name}</h3>
          </div>
          <Props
            rows={[
              ['Opacity', `${String(Math.round(t.mixer.opacity * 100))}%`],
              ['Intensity', `×${t.mixer.intensity.toFixed(2)}`],
              ['Blend', t.mixer.blend],
              ['Mute', t.mixer.mute ? 'On' : 'Off'],
              ['Solo', t.mixer.solo ? 'On' : 'Off'],
              ['Id', t.id],
            ]}
          />
        </>
      );
  } else if (selection.k === 'controller') {
    body = <ControllerInspector id={selection.id} />;
  } else if (selection.k === 'graph') {
    const g = graphs.find((x) => x.id === selection.id);
    body =
      g === undefined ? (
        <p className={css.hint}>This graph no longer exists.</p>
      ) : (
        <>
          <h3 className={ui.emptyTitle}>{g.name}</h3>
          <Props
            rows={[
              ['Kind', g.kind],
              ['Id', g.id],
            ]}
          />
        </>
      );
  } else {
    body = <p className={css.hint}>No inspector is available for this selection yet.</p>;
  }
  return (
    <div className={css.panel} style={{ gridTemplateRows: 'auto' }}>
      <div className={ui.scroll} style={{ display: 'grid', gap: '10px', alignContent: 'start' }}>
        {body}
      </div>
    </div>
  );
}
