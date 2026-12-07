/**
 * Browser (07 §6.3, M1 subset): the open project's tracks, controllers and
 * graphs; selecting one reveals it in its mode.
 */

import { useState } from 'react';

import { ColorChip } from '@/design';

import { useControllers, useDocSummary, useGraphs, useHasDocument, useTracks } from '../engine/useDoc';
import { useReveal, type RevealTarget } from '../reveal';
import { useShellUi } from '../services';
import * as ui from '../ui.css';
import * as css from './panels.css';

interface Entry {
  readonly key: string;
  readonly label: string;
  readonly meta: string;
  readonly target: RevealTarget;
  readonly color?: string;
}

function Group({ title, entries, filter }: { title: string; entries: readonly Entry[]; filter: string }) {
  const reveal = useReveal();
  const selection = useShellUi((s) => s.selection);
  const q = filter.trim().toLowerCase();
  const shown = q === '' ? entries : entries.filter((e) => e.label.toLowerCase().includes(q));
  return (
    <section className={css.group} aria-label={title}>
      <h3 className={ui.sectionTitle}>
        {title} <span className={ui.muted}>{shown.length}</span>
      </h3>
      {shown.length === 0 ? (
        <p className={css.hint}>{q === '' ? 'None yet.' : 'No match.'}</p>
      ) : (
        <ul className={ui.list}>
          {shown.map((e) => {
            const selected =
              selection !== null &&
              e.target.k !== 'param' &&
              selection.k === e.target.k &&
              selection.id === e.target.id;
            return (
              <li key={e.key}>
                <button
                  type="button"
                  className={ui.listRow}
                  aria-current={selected || undefined}
                  onClick={() => {
                    reveal(e.target);
                  }}
                >
                  {e.color !== undefined && <ColorChip color={e.color} shape="bar" />}
                  <span className={ui.truncate}>{e.label}</span>
                  <span className={css.rowMeta}>{e.meta}</span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

export function BrowserPanel() {
  const hasDoc = useHasDocument();
  const summary = useDocSummary();
  const tracks = useTracks();
  const controllers = useControllers();
  const graphs = useGraphs();
  const [filter, setFilter] = useState('');
  if (!hasDoc) {
    return (
      <div className={css.panel}>
        <p className={css.hint}>The project browser lists tracks, controllers and graphs once a project is open.</p>
      </div>
    );
  }
  return (
    <div className={css.panel}>
      <input
        type="search"
        className={ui.textField}
        placeholder={`Filter ${summary.projectName ?? 'project'}…`}
        aria-label="Filter project items"
        value={filter}
        onChange={(e) => {
          setFilter(e.target.value);
        }}
      />
      <div className={ui.scroll}>
        <Group
          title="Tracks"
          filter={filter}
          entries={tracks.map((t) => ({
            key: t.id,
            label: t.name,
            meta: t.mixer.mute ? 'muted' : `${String(Math.round(t.mixer.opacity * 100))}%`,
            target: { k: 'track', id: t.id },
            color: t.color,
          }))}
        />
        <Group
          title="Controllers"
          filter={filter}
          entries={controllers.map((c) => ({
            key: c.id,
            label: c.name,
            meta: c.enabled ? c.protocol : 'off',
            target: { k: 'controller', id: c.id },
          }))}
        />
        <Group
          title="Graphs"
          filter={filter}
          entries={graphs.map((g) => ({ key: g.id, label: g.name, meta: g.kind, target: { k: 'graph', id: g.id } }))}
        />
      </div>
    </div>
  );
}
