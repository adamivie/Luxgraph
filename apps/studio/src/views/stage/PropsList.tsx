/**
 * Props list (07 §9.7, dock panel): tree by assembly, tag filter, search;
 * drag to reorder `emitter_order` (`ReorderEmitters`, with the
 * "changes pixel order" warning); multi-select synced with the viewport;
 * context menu (rename, lock, enable, group, duplicate, delete, identify).
 *
 * Owner: stage agent.
 */

import { type KeyboardEvent, type MouseEvent, useMemo, useRef, useState } from 'react';

import { Button } from '@/design';
import {
  effectiveEmitterOrder,
  type EmitterId,
  MODEL_GLYPHS,
  MODEL_LABELS,
  propsTree,
  type PropsTreeNode,
  stageSet,
  tagIndex,
  namesOf,
  uniqueName,
} from '@/model';
import { type MenuItem, useContextMenu, useServices } from '@/shell';

import * as css from './stage.css';
import { emitStageEvent } from './stageActions';
import { useStageDoc, useStageStoreApi, useStageUi } from './stageContext';
import { applyStage, esc, newEntityId } from './stageEdits';
import { selectedProps, type StageSelItem } from './stageStore';

interface FlatRow {
  readonly item: StageSelItem;
  readonly depth: number;
  readonly node: PropsTreeNode;
}

function flatten(
  nodes: readonly PropsTreeNode[],
  depth: number,
  keep: (n: PropsTreeNode) => boolean,
  out: FlatRow[],
): void {
  for (const n of nodes) {
    if (n.kind === 'assembly') {
      const before = out.length;
      out.push({ item: { k: 'assembly', id: n.assembly.id }, depth, node: n });
      flatten(n.children, depth + 1, keep, out);
      // Drop assemblies whose contents are all filtered out (unless the assembly itself matches).
      if (out.length === before + 1 && !keep(n)) out.pop();
    } else if (keep(n)) out.push({ item: { k: 'prop', id: n.prop.id }, depth, node: n });
  }
}

/** Moves `ids` to just before `before` (or to the end) in the emitter order. */
export function reorderIds(order: readonly EmitterId[], ids: readonly string[], before: string | null): EmitterId[] {
  const moving = order.filter((e) => 'Prop' in e && ids.includes(e.Prop));
  const rest = order.filter((e) => !('Prop' in e && ids.includes(e.Prop)));
  const at = before === null ? rest.length : rest.findIndex((e) => 'Prop' in e && e.Prop === before);
  const idx = at < 0 ? rest.length : at;
  return [...rest.slice(0, idx), ...moving, ...rest.slice(idx)];
}

export function PropsList() {
  const services = useServices();
  const doc = useStageDoc();
  const store = useStageStoreApi();
  const selection = useStageUi((s) => s.selection);
  const [query, setQuery] = useState('');
  const [tag, setTag] = useState<string | null>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  const dragging = useRef<readonly string[]>([]);
  const listRef = useRef<HTMLUListElement | null>(null);

  const tags = useMemo(() => [...tagIndex(doc).entries()], [doc]);
  const rows = useMemo(() => {
    const q = query.trim().toLowerCase();
    const keep = (n: PropsTreeNode): boolean => {
      if (n.kind === 'assembly') return q !== '' && n.assembly.name.toLowerCase().includes(q);
      if (tag !== null && !n.prop.tags.includes(tag)) return false;
      if (q === '') return true;
      return (
        n.prop.name.toLowerCase().includes(q) ||
        MODEL_LABELS[n.model].toLowerCase().includes(q) ||
        n.prop.tags.some((t) => t.toLowerCase().includes(q))
      );
    };
    const out: FlatRow[] = [];
    flatten(propsTree(doc), 0, keep, out);
    return out;
  }, [doc, query, tag]);

  const key = (i: StageSelItem): string => (i.k === 'pixel' ? `px:${String(i.index)}` : `${i.k}:${i.id}`);
  const isSelected = (i: StageSelItem): boolean => selection.items.some((x) => key(x) === key(i));
  const focusKey = focus ?? (rows[0] === undefined ? null : key(rows[0].item));

  const select = (item: StageSelItem, e: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }): void => {
    const st = store.getState();
    const primary = st.selection.primary;
    if (e.shiftKey && primary !== null) {
      const a = rows.findIndex((r) => key(r.item) === key(primary));
      const b = rows.findIndex((r) => key(r.item) === key(item));
      if (a >= 0 && b >= 0) {
        const [lo, hi] = a < b ? [a, b] : [b, a];
        st.select(
          rows.slice(lo, hi + 1).map((r) => r.item),
          item,
          'replace',
        );
        return;
      }
    }
    st.select([item], item, e.ctrlKey || e.metaKey ? 'toggle' : 'replace');
  };

  const reorder = (ids: readonly string[], before: string | null): void => {
    const order = effectiveEmitterOrder(doc);
    const next = reorderIds(order, ids, before);
    if (next.every((e, i) => JSON.stringify(e) === JSON.stringify(order[i]))) return;
    void applyStage(services, [{ op: 'reorder_emitters', order: next }], 'Reorder props').then((ok) => {
      if (ok)
        services.toasts.push({
          severity: 'info',
          message: 'The pixel order changed: patching and canvases that follow emitter order now use the new order.',
          key: 'stage:reorder',
        });
    });
  };

  const menuItems = (): readonly MenuItem[] => {
    const ids = selectedProps(store.getState().selection);
    const one = ids.length === 1 ? doc.props[ids[0] ?? ''] : undefined;
    const none = ids.length === 0;
    return [
      {
        label: 'Rename',
        disabled: one === undefined,
        onSelect: () => {
          if (one !== undefined) setRenaming(one.id);
        },
      },
      {
        label: 'Enable',
        disabled: none,
        onSelect: () => {
          void applyStage(
            services,
            ids.map((id) => stageSet(`/stage/props/${esc(id)}/enabled`, true)),
            'Enable props',
          );
        },
      },
      {
        label: 'Disable',
        disabled: none,
        onSelect: () => {
          void applyStage(
            services,
            ids.map((id) => stageSet(`/stage/props/${esc(id)}/enabled`, false)),
            'Disable props',
          );
        },
      },
      {
        label: 'Lock',
        disabled: none,
        onSelect: () => {
          void applyStage(
            services,
            ids.map((id) => stageSet(`/stage/props/${esc(id)}/locked`, true)),
            'Lock props',
          );
        },
      },
      {
        label: 'Unlock',
        disabled: none,
        onSelect: () => {
          void applyStage(
            services,
            ids.map((id) => stageSet(`/stage/props/${esc(id)}/locked`, false)),
            'Unlock props',
          );
        },
      },
      {
        label: 'Group',
        disabled: none,
        separatorBefore: true,
        onSelect: () => {
          const id = newEntityId();
          void applyStage(
            services,
            [
              {
                op: 'add_group',
                group: {
                  id,
                  name: uniqueName('Group', namesOf(doc.groups), true),
                  members: ids.map((p) => ({ kind: 'emitter' as const, id: { Prop: p } })),
                },
              },
            ],
            'Group props',
          );
        },
      },
      {
        label: 'Duplicate',
        disabled: none,
        actionId: 'stage.duplicate',
      },
      {
        label: 'Identify on stage',
        disabled: none,
        onSelect: () => {
          emitStageEvent(store, { t: 'frame', what: 'selection' });
        },
      },
      { label: 'Delete', disabled: none, danger: true, separatorBefore: true, actionId: 'stage.delete' },
    ];
  };
  const ctx = useContextMenu('Prop actions', menuItems);

  const onKeyDown = (e: KeyboardEvent<HTMLUListElement>): void => {
    ctx.onKeyDown(e);
    if (e.defaultPrevented) return;
    const i = rows.findIndex((r) => key(r.item) === focusKey);
    const row = rows[i];
    const go = (j: number): void => {
      const r = rows[Math.max(0, Math.min(rows.length - 1, j))];
      if (r === undefined) return;
      setFocus(key(r.item));
      listRef.current?.querySelector<HTMLElement>(`[data-key="${CSS.escape(key(r.item))}"]`)?.focus();
    };
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (e.altKey && row?.item.k === 'prop') {
        const props = rows.filter((r) => r.item.k === 'prop');
        const pi = props.findIndex((r) => key(r.item) === focusKey);
        const ids = selectedProps(selection).includes(row.item.id) ? selectedProps(selection) : [row.item.id];
        if (e.key === 'ArrowUp') {
          const target = props[pi - 1];
          if (target?.item.k === 'prop') reorder(ids, target.item.id);
        } else {
          const after = props[pi + 2];
          reorder(ids, after?.item.k === 'prop' ? after.item.id : null);
        }
        return;
      }
      go(i + (e.key === 'ArrowDown' ? 1 : -1));
    } else if (e.key === 'Home') {
      e.preventDefault();
      go(0);
    } else if (e.key === 'End') {
      e.preventDefault();
      go(rows.length - 1);
    } else if ((e.key === 'Enter' || e.key === ' ') && row !== undefined) {
      e.preventDefault();
      select(row.item, e);
    } else if (e.key === 'F2' && row?.item.k === 'prop') {
      e.preventDefault();
      setRenaming(row.item.id);
    }
  };

  const total = Object.keys(doc.props).length;
  return (
    <div className={css.propsSection} aria-label="Props">
      <div className={css.sectionHead}>
        <span style={{ flex: '1 1 auto' }}>Props</span>
        <span className={css.rowMeta}>{total}</span>
      </div>
      <input
        className={css.filter}
        type="search"
        aria-label="Filter props"
        placeholder="Filter props, models, tags"
        value={query}
        onChange={(e) => {
          setQuery(e.currentTarget.value);
        }}
      />
      {tags.length > 0 && (
        <div className={css.tags} role="group" aria-label="Filter by tag">
          {tags.map(([t, n]) => (
            <button
              key={t}
              type="button"
              className={css.toolButton}
              aria-pressed={tag === t}
              onClick={() => {
                setTag(tag === t ? null : t);
              }}
            >
              {t} <span className={css.rowMeta}>{n}</span>
            </button>
          ))}
        </div>
      )}
      <div className={css.sideScroll}>
        {rows.length === 0 ? (
          <p className={css.muted}>
            {total === 0
              ? 'No props yet. Place one with the place tool (A) or import a point list.'
              : 'No props match the filter.'}
          </p>
        ) : (
          <ul
            ref={listRef}
            className={css.tree}
            role="tree"
            aria-label="Props by assembly"
            aria-multiselectable
            onKeyDown={onKeyDown}
            onContextMenu={(e: MouseEvent<HTMLUListElement>) => {
              const el = (e.target as HTMLElement).closest<HTMLElement>('[data-key]');
              const k = el?.dataset['key'];
              const row = rows.find((r) => key(r.item) === k);
              if (row !== undefined && !isSelected(row.item)) store.getState().select([row.item], row.item, 'replace');
              ctx.onContextMenu(e);
            }}
          >
            {rows.map((r) => {
              const k = key(r.item);
              const n = r.node;
              const name = n.kind === 'assembly' ? n.assembly.name : n.prop.name;
              return (
                <li
                  key={k}
                  role="treeitem"
                  aria-level={r.depth + 1}
                  aria-selected={isSelected(r.item)}
                  data-key={k}
                  tabIndex={k === focusKey ? 0 : -1}
                  className={css.row}
                  data-disabled={n.kind === 'prop' && !n.prop.enabled}
                  style={{ paddingLeft: 6 + r.depth * 14 }}
                  draggable={n.kind === 'prop' && renaming !== n.prop.id}
                  onFocus={() => {
                    setFocus(k);
                  }}
                  onClick={(e) => {
                    setFocus(k);
                    select(r.item, e);
                  }}
                  onDoubleClick={() => {
                    emitStageEvent(store, { t: 'frame', what: 'selection' });
                  }}
                  onDragStart={(e) => {
                    if (n.kind !== 'prop') return;
                    const sel = selectedProps(store.getState().selection);
                    dragging.current = sel.includes(n.prop.id) ? sel : [n.prop.id];
                    e.dataTransfer.effectAllowed = 'move';
                    e.dataTransfer.setData('text/plain', dragging.current.join(','));
                  }}
                  onDragOver={(e) => {
                    if (dragging.current.length > 0) e.preventDefault();
                  }}
                  onDrop={(e) => {
                    e.preventDefault();
                    const ids = dragging.current;
                    dragging.current = [];
                    if (ids.length === 0) return;
                    if (n.kind === 'assembly') {
                      void applyStage(
                        services,
                        ids.map((id) => ({
                          op: 'set_parent' as const,
                          target: { kind: 'prop' as const, id },
                          parent: n.assembly.id,
                          keep_world: true,
                        })),
                        'Move into assembly',
                      );
                    } else if (!ids.includes(n.prop.id)) reorder(ids, n.prop.id);
                  }}
                >
                  <span className={css.rowGlyph} aria-hidden>
                    {n.kind === 'assembly' ? '▣' : MODEL_GLYPHS[n.model]}
                  </span>
                  {n.kind === 'prop' && renaming === n.prop.id ? (
                    <input
                      className={css.input}
                      aria-label="New name"
                      defaultValue={name}
                      // Rename mode is entered deliberately (F2 / menu).
                      autoFocus
                      onClick={(e) => {
                        e.stopPropagation();
                      }}
                      onKeyDown={(e) => {
                        e.stopPropagation();
                        if (e.key === 'Enter') e.currentTarget.blur();
                        else if (e.key === 'Escape') setRenaming(null);
                      }}
                      onBlur={(e) => {
                        const v = e.currentTarget.value.trim();
                        setRenaming(null);
                        if (v !== '' && v !== name)
                          void applyStage(
                            services,
                            [stageSet(`/stage/props/${esc(n.prop.id)}/name`, v)],
                            'Rename prop',
                          );
                      }}
                    />
                  ) : (
                    <span className={css.rowName}>
                      {name}
                      {n.kind === 'prop' && n.prop.locked && <span className={css.rowMeta}> · locked</span>}
                    </span>
                  )}
                  <span className={css.rowMeta}>
                    {n.kind === 'prop' ? `${String(n.order + 1)} · ${n.nodes.toLocaleString('en-US')}` : ''}
                  </span>
                </li>
              );
            })}
          </ul>
        )}
      </div>
      <div className={css.actions}>
        <Button
          size="compact"
          onClick={() => {
            const id = newEntityId();
            void applyStage(
              services,
              [
                {
                  op: 'add_assembly',
                  assembly: { id, name: uniqueName('Assembly', namesOf(doc.assemblies), true) },
                },
              ],
              'Add assembly',
            );
          }}
        >
          New assembly
        </Button>
        <Button
          size="compact"
          onClick={() => {
            emitStageEvent(store, { t: 'import' });
          }}
        >
          Import…
        </Button>
      </div>
    </div>
  );
}
