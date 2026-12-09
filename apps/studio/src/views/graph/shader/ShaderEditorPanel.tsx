/**
 * The WGSL code editor panel for `user.shader:` nodes (07 §8.11), contributed
 * through `PARAM_PANELS` (`../inspector/paramPanels.ts`, hides `source` and
 * `file`): build banner (`ShaderBuildBanner`), toolbar (flavour chip, apply
 * state, auto-apply toggle, Apply, expand to the large editor), the
 * CodeMirror editor (`ShaderCodeEditor`, loaded with `React.lazy` so
 * CodeMirror stays out of the main chunk), and the problems list
 * (`ShaderProblems`). Reflected params render below as the inspector's
 * ordinary rows (the descriptor comes from `graph.node_types`), so they
 * re-reconcile after each apply.
 *
 * Read-only (show lock, show mode, inline subgraph: engine gap X1) keeps the
 * editor browsable with the reason shown; nothing is sent.
 */

import {
  lazy,
  type ReactElement,
  Suspense,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import { useStore } from 'zustand';

import { Button, StatusBanner, Toggle } from '@/design';
import { type Diagnostic } from '@/gen/proto';
import {
  APPLY_BLOCKERS,
  APPLY_LABEL,
  applyBlocker,
  AUTO_APPLY_MS,
  DEFAULT_MEMO,
  flavourOf,
  graphCommandAt,
  hasErrorDiagnostics,
  isDefaultMemo,
  MEMO_WRITE_MS,
  memoKey,
  memoKeyParts,
  memoProjectPrefix,
  parseDescriptor,
  parseMemo,
  type ReflectState,
  setShaderSourceOp,
  type ShaderEditorMemo,
  type ShaderFlavour,
} from '@/model';
import { reportFailure, type ShellServices, useServices } from '@/shell';

import { graphApiFor } from '../graphApi';
import { useCatalogue, useGraphEditor, useGraphRead } from '../graphContext';
import { useEditBlock } from '../panels/editAccess';
import { type ParamPanelProps } from '../inspector/paramPanels';
import { onShaderFocusRequest, type ShaderFocusRequest, takeShaderFocus } from './focusRequest';
import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { ShaderBuildBanner } from './ShaderBuildBanner';
import { type ShaderEditorHandle, type ShaderViewState } from './editorTypes';
import * as css from './shaderEditor.css';
import { ShaderProblems } from './ShaderProblems';
import { useShaderLayout } from './shaderLayout';
import { useShaderReflect } from './useShaderReflect';
import { useShaderStatus } from './useShaderStatus';

const ShaderCodeEditor = lazy(() => import('./ShaderCodeEditor').then((m) => ({ default: m.ShaderCodeEditor })));

/** Engines without `graph.at.v1` (M1c-C1 X1) cannot address inline subgraphs. */
export const INLINE_SUBGRAPH_REASON =
  'This engine edits shader nodes inside an inline subgraph only in its library graph or after exploding it.';

/** Unknown read-only cause (the inspector said read-only without a reason). */
const READ_ONLY_REASON = 'This graph is read-only here.';

const CONFLICT_BLOCKER = 'The source changed elsewhere: load it or keep your edits first.';

const FLAVOUR_LABEL: Readonly<Record<ShaderFlavour, string>> = { field: 'Field', pixel: 'Pixel', image: 'Image' };

/** How long "Applied" stays in the toolbar. */
const APPLIED_SHOWN_MS = 1000;

/** Pref holding the `graph:node` pairs with a memo, per project (stale ones are pruned on write). */
function memoIndexKey(projectKey: string): string {
  return `${memoProjectPrefix(projectKey)}index`;
}

function parseIndex(v: unknown): readonly string[] | undefined {
  return Array.isArray(v) ? (v as unknown[]).filter((x): x is string => typeof x === 'string') : undefined;
}

function nodeExists(services: ShellServices, graph: string, node: string): boolean {
  const graphs = services.store.getState().doc.mirror['graphs'];
  if (typeof graphs !== 'object' || graphs === null || Array.isArray(graphs)) return false;
  const g = (graphs as Readonly<Record<string, unknown>>)[graph];
  if (typeof g !== 'object' || g === null || Array.isArray(g)) return false;
  const nodes = (g as Readonly<Record<string, unknown>>)['nodes'];
  return typeof nodes === 'object' && nodes !== null && node in nodes;
}

/** Stores (or removes) one memo and prunes memos of nodes that no longer exist in this project. */
function writeMemo(services: ShellServices, projectKey: string, graph: string, node: string, memo: ShaderEditorMemo) {
  const key = memoKey(projectKey, graph, node);
  const indexKey = memoIndexKey(projectKey);
  const index = new Set(services.prefs.get(indexKey, parseIndex, []));
  const self = `${graph}:${node}`;
  for (const entry of [...index]) {
    if (entry === self) continue;
    const parts = memoKeyParts(`${memoProjectPrefix(projectKey)}${entry}`, projectKey);
    if (parts === null || !nodeExists(services, parts.graph, parts.node)) {
      index.delete(entry);
      services.prefs.delete(`${memoProjectPrefix(projectKey)}${entry}`);
    }
  }
  if (isDefaultMemo(memo)) {
    services.prefs.delete(key);
    index.delete(self);
  } else {
    services.prefs.set(key, memo);
    index.add(self);
  }
  if (index.size === 0) services.prefs.delete(indexKey);
  else services.prefs.set(indexKey, [...index]);
}

type ApplyChip =
  { readonly kind: 'idle' } | { readonly kind: 'applying'; readonly source: string } | { readonly kind: 'applied' };

function sameDiagnostic(a: Diagnostic, b: Diagnostic): boolean {
  return (
    a.code === b.code &&
    a.message === b.message &&
    (a.span?.line ?? 0) === (b.span?.line ?? 0) &&
    (a.span?.col ?? 0) === (b.span?.col ?? 0)
  );
}

function reflectDiagnostics(state: ReflectState): readonly Diagnostic[] {
  return state.kind === 'done' ? state.result.diagnostics : [];
}

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function ShaderEditorPanel({ target, node, readOnly, params }: ParamPanelProps): ReactElement | null {
  const read = useGraphRead(target);
  const catalogue = useCatalogue(target.root);
  const doc = read?.graph.nodes.get(node);
  if (doc === undefined) return null;
  const source = doc.params['source'];
  return (
    <ShaderEditorBody
      // A different node is a different editor (history, memo).
      key={`${target.root}:${target.chain.join('/')}:${node}`}
      target={target}
      node={node}
      readOnly={readOnly}
      applied={typeof source === 'string' ? source : ''}
      label={doc.label ?? catalogue.get(doc.ty)?.label ?? null}
      params={params}
    />
  );
}

interface BodyProps extends ParamPanelProps {
  readonly applied: string;
  readonly label: string | null;
}

function ShaderEditorBody({ target, node, readOnly, applied, label, params }: BodyProps): ReactElement {
  const services = useServices();
  // M1c-C1: 420 px inspector (remembered) or the bottom dock while this editor is shown.
  const layout = useShaderLayout();
  const ids = useId();
  const hintId = `${ids}-hint`;
  const countId = `${ids}-count`;
  const bannerId = `${ids}-banner`;
  const editorReason = useGraphEditor((s) => (s.target?.root === target.root ? s.readOnlyReason : null));
  const blocked = useEditBlock(editorReason);
  const nativeAt = useGraphFeature(GRAPH_FEATURES.at);
  const inline = target.chain.length > 0 && !nativeAt;
  const reason = inline ? INLINE_SUBGRAPH_REASON : (blocked ?? (readOnly ? READ_ONLY_REASON : null));
  const projectKey = useStore(services.store, (s) => s.status.engine?.project ?? 'default');
  const key = memoKey(projectKey, target.root, node);
  const name = label ?? 'shader';

  // ---------------------------------------------------------------- memo + initial text (once per mount)
  const [initial] = useState(() => {
    const memo = services.prefs.get(key, (raw) => parseMemo(raw) ?? undefined, DEFAULT_MEMO);
    const draft = memo.draft !== null && memo.draft !== applied ? memo.draft : null;
    return {
      memo,
      text: draft ?? applied,
      base: draft === null ? applied : (memo.base ?? applied),
      conflict: draft !== null && memo.base !== applied,
    };
  });
  const [text, setText] = useState(initial.text);
  const [base, setBase] = useState(initial.base);
  const [conflict, setConflict] = useState<string | null>(initial.conflict ? applied : null);
  const [autoApply, setAutoApply] = useState(initial.memo.autoApply);
  const [problemsOpen, setProblemsOpen] = useState(initial.memo.problemsOpen);
  const [expanded, setExpanded] = useState(false);
  const [overlayWell, setOverlayWell] = useState<HTMLDivElement | null>(null);
  const [chip, setChip] = useState<ApplyChip>({ kind: 'idle' });
  const [rejection, setRejection] = useState<string | null>(null);
  const [ready, setReady] = useState(false);
  const viewState = useRef<ShaderViewState>({
    anchor: initial.memo.anchor,
    head: initial.memo.head,
    scrollTop: initial.memo.scrollTop,
    folds: initial.memo.folds,
  });
  const handle = useRef<ShaderEditorHandle | null>(null);
  const textRef = useRef(text);
  useLayoutEffect(() => {
    textRef.current = text;
  }, [text]);
  const lastKey = useRef(0);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const wellRef = useRef<HTMLDivElement | null>(null);
  const applyRef = useRef<HTMLButtonElement | null>(null);
  const closeRef = useRef<HTMLButtonElement | null>(null);

  const reflect = useShaderReflect(initial.text);
  const { status, refresh } = useShaderStatus(inline ? null : target.root, target.chain, node);

  // ---------------------------------------------------------------- persistence (throttled + on unmount)
  const memoNow = useCallback(
    (): ShaderEditorMemo => ({
      draft: textRef.current === applied ? null : textRef.current,
      base: textRef.current === applied ? null : base,
      anchor: viewState.current.anchor,
      head: viewState.current.head,
      scrollTop: viewState.current.scrollTop,
      folds: viewState.current.folds,
      autoApply,
      problemsOpen,
    }),
    [applied, base, autoApply, problemsOpen],
  );
  const memoNowRef = useRef(memoNow);
  useLayoutEffect(() => {
    memoNowRef.current = memoNow;
  }, [memoNow]);
  const writeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const scheduleWrite = useCallback(() => {
    if (writeTimer.current !== null) return;
    writeTimer.current = setTimeout(() => {
      writeTimer.current = null;
      writeMemo(services, projectKey, target.root, node, memoNowRef.current());
    }, MEMO_WRITE_MS);
  }, [services, projectKey, target.root, node]);
  useEffect(() => {
    scheduleWrite();
  }, [text, autoApply, problemsOpen, base, scheduleWrite]);
  useEffect(
    () => () => {
      if (writeTimer.current !== null) clearTimeout(writeTimer.current);
      writeTimer.current = null;
      writeMemo(services, projectKey, target.root, node, memoNowRef.current());
    },
    [services, projectKey, target.root, node],
  );

  // ---------------------------------------------------------------- external changes of the applied source
  const sent = useRef(new Set<string>());
  const prevApplied = useRef(applied);
  useEffect(() => {
    const prev = prevApplied.current;
    if (prev === applied) return;
    prevApplied.current = applied;
    if (sent.current.has(applied)) {
      // Our own apply arrived.
      sent.current.delete(applied);
      setBase(applied);
      setChip({ kind: 'applied' });
      return;
    }
    const current = textRef.current;
    if (current === applied) {
      setBase(applied);
      setConflict(null);
    } else if (current === prev) {
      // No draft: follow the document (undo, another client, hot reload).
      handle.current?.replaceText(applied);
      setText(applied);
      setBase(applied);
      reflect.update(applied);
    } else {
      setConflict(applied);
    }
  }, [applied, reflect]);

  useEffect(() => {
    if (chip.kind !== 'applied') return;
    const t = setTimeout(() => {
      setChip({ kind: 'idle' });
    }, APPLIED_SHOWN_MS);
    return () => {
      clearTimeout(t);
    };
  }, [chip]);

  // ---------------------------------------------------------------- apply
  const state = reflect.state;
  const reflectedSource = state.kind === 'done' ? state.source : null;
  const reflectErrors = state.kind === 'done' && state.hasErrors;
  const blocker =
    reason ??
    (conflict !== null && text !== applied ? CONFLICT_BLOCKER : null) ??
    applyBlocker({ draft: text, applied, reflectedSource, reflectHasErrors: reflectErrors, readOnlyReason: null });

  const apply = useCallback(async (): Promise<void> => {
    if (reason !== null) return;
    const flushed = await reflect.flush();
    const t = textRef.current;
    if (flushed.kind !== 'done' || flushed.source !== t || hasErrorDiagnostics(flushed.result.diagnostics)) return;
    if (t === applied || (conflict !== null && t !== applied)) return;
    const sync = services.host.connection?.sync;
    if (sync === undefined) {
      services.toasts.push({
        severity: 'warn',
        message: `${APPLY_LABEL}: not connected to the engine.`,
        key: 'shader:offline',
      });
      return;
    }
    // The node's new type is known before `graph.node_types` refetches (no "Unknown type" flash).
    const { ty, descriptor } = flushed.result;
    const parsed =
      typeof ty !== 'string' || typeof descriptor !== 'object' || descriptor === null
        ? null
        : parseDescriptor({ ...descriptor, ty });
    if (parsed !== null) graphApiFor(services).userTypes.remember([parsed]);
    sent.current.add(t);
    setChip({ kind: 'applying', source: t });
    setRejection(null);
    try {
      await sync.submit({
        commands: [graphCommandAt(setShaderSourceOp(target.root, node, t), target.chain)],
        label: APPLY_LABEL,
      });
    } catch (err) {
      sent.current.delete(t);
      setChip({ kind: 'idle' });
      setRejection(errorText(err));
      reportFailure(services.toasts, err, APPLY_LABEL);
      // R1: place the spans from a fresh reflect of the same text.
      reflect.retry();
    }
  }, [reason, reflect, applied, conflict, services, target.root, target.chain, node]);
  const applyLatest = useRef(apply);
  useLayoutEffect(() => {
    applyLatest.current = apply;
  }, [apply]);

  // Auto-apply: 600 ms after the last keystroke once the reflect of exactly this text is clean.
  useEffect(() => {
    if (!autoApply || blocker !== null || chip.kind === 'applying') return;
    const wait = Math.max(0, lastKey.current + AUTO_APPLY_MS - Date.now());
    const t = setTimeout(() => {
      void applyLatest.current();
    }, wait);
    return () => {
      clearTimeout(t);
    };
  }, [autoApply, blocker, chip.kind, text, state]);

  // ---------------------------------------------------------------- editor callbacks
  const onChange = useCallback(
    (next: string) => {
      lastKey.current = Date.now();
      setText(next);
      reflect.update(next);
      setRejection(null);
    },
    [reflect],
  );
  const onViewState = useCallback(
    (s: ShaderViewState) => {
      viewState.current = s;
      scheduleWrite();
    },
    [scheduleWrite],
  );
  const onApply = useCallback(() => {
    void applyLatest.current();
  }, []);
  const onRelease = useCallback(() => {
    if (expanded) closeRef.current?.focus();
    else applyRef.current?.focus();
  }, [expanded]);
  const onReady = useCallback(() => {
    setReady(true);
  }, []);

  // ---------------------------------------------------------------- focus requests (palette, badge, Ctrl/Cmd+Shift+E)
  const serve = useCallback((req: ShaderFocusRequest) => {
    const h = handle.current;
    if (h === null) return;
    // Reveal the code being focused, not the whole panel: when a palette request is served
    // the panel may or may not have reached its final place and height in the inspector
    // (448 px outside the scroll container or 660 px inside it, depending on timing), so a
    // `nearest` scroll of the whole panel landed in different places run to run.
    (wellRef.current ?? panelRef.current)?.scrollIntoView({ block: 'nearest' });
    if (req.span === null) h.focus();
    else h.revealSpan(req.span.line, req.span.col, req.span.len);
  }, []);
  useEffect(() => {
    if (!ready) return;
    const take = (): void => {
      const req = takeShaderFocus(services, node);
      if (req !== null) serve(req);
    };
    take();
    return onShaderFocusRequest(services, take);
  }, [ready, services, node, serve]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (!(e.ctrlKey || e.metaKey) || !e.shiftKey || e.altKey || e.key.toLowerCase() !== 'e') return;
      e.preventDefault();
      handle.current?.focus();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, []);

  // ---------------------------------------------------------------- diagnostics
  const reflected = reflectDiagnostics(state);
  const statusDiags = useMemo(
    () => (status === null || status.state === 'invalid' || status.state === 'ok' ? [] : (status.diagnostics ?? [])),
    [status],
  );
  const problems = useMemo(
    () => [...reflected, ...statusDiags.filter((d) => !reflected.some((r) => sameDiagnostic(r, d)))],
    [reflected, statusDiags],
  );
  const reveal = useCallback((d: Diagnostic) => {
    const h = handle.current;
    if (h === null) return;
    if (d.span === undefined || d.span === null) h.focus();
    else h.revealSpan(d.span.line, d.span.col, d.span.len);
  }, []);
  const showProblem = useCallback(() => {
    setProblemsOpen(true);
    const first = statusDiags.find((d) => d.span !== undefined && d.span !== null) ?? statusDiags[0];
    if (first !== undefined) reveal(first);
  }, [statusDiags, reveal]);

  // ---------------------------------------------------------------- render
  const flavour = flavourOf(text);
  const editorLabel = `WGSL source of ${name}`;
  const editor = (
    <Suspense fallback={<div className={css.editorLoading}>Loading the code editor…</div>}>
      <ShaderCodeEditor
        initialText={initial.text}
        label={editorLabel}
        readOnly={reason !== null}
        diagnostics={reflected}
        diagnosticsSource={reflectedSource}
        onChange={onChange}
        onApply={onApply}
        anchor={initial.memo.anchor}
        head={initial.memo.head}
        scrollTop={initial.memo.scrollTop}
        folds={initial.memo.folds}
        onViewState={onViewState}
        onRelease={onRelease}
        describedBy={`${hintId} ${countId}${status !== null && status.state !== 'ok' ? ` ${bannerId}` : ''}`}
        mount={expanded ? overlayWell : null}
        handleRef={handle}
        onReady={onReady}
      />
    </Suspense>
  );
  const applyText =
    chip.kind === 'applying'
      ? 'Applying…'
      : chip.kind === 'applied'
        ? '✓ Applied'
        : text === applied
          ? 'Running'
          : state.kind === 'pending'
            ? 'Checking…'
            : reflectErrors && reflectedSource === text
              ? '✕ Has errors — not applied'
              : state.kind === 'failed'
                ? 'Not checked — engine unreachable'
                : '● Unapplied changes';
  const applyButton = (ref: { current: HTMLButtonElement | null } | null) => (
    <Button
      ref={ref ?? undefined}
      size="compact"
      disabled={blocker !== null}
      title={blocker ?? 'Apply now (Ctrl/⌘+Enter)'}
      aria-description={blocker ?? undefined}
      onClick={onApply}
    >
      Apply
    </Button>
  );

  return (
    <div
      ref={panelRef}
      className={css.panel}
      data-testid="shader-editor"
      aria-label={`Shader code of ${name}`}
      role="group"
    >
      {status !== null && (
        <ShaderBuildBanner
          id={bannerId}
          status={status}
          readOnlyReason={reason}
          onShowProblem={showProblem}
          onChanged={refresh}
        />
      )}
      {rejection !== null && (
        <StatusBanner
          tone="error"
          glyph="⛔"
          title="The engine refused this source — the last applied version keeps running"
          actions={
            <Button
              size="compact"
              onClick={() => {
                setRejection(null);
              }}
            >
              Dismiss
            </Button>
          }
        >
          {rejection}
        </StatusBanner>
      )}
      {conflict !== null && text !== applied && (
        <StatusBanner
          tone="warn"
          glyph="⚠"
          title="The source changed elsewhere (undo, another client or the .wgsl file)"
          actions={
            <>
              <Button
                size="compact"
                onClick={() => {
                  handle.current?.replaceText(applied);
                  setText(applied);
                  setBase(applied);
                  setConflict(null);
                  reflect.update(applied);
                }}
              >
                Load the new source
              </Button>
              <Button
                size="compact"
                onClick={() => {
                  setBase(applied);
                  setConflict(null);
                }}
              >
                Keep my edits
              </Button>
            </>
          }
        >
          Your unapplied edits are still in the editor; applying them replaces the new source.
        </StatusBanner>
      )}
      {reason !== null && <p className={css.reason}>{reason}</p>}
      <div className={css.toolbar} role="toolbar" aria-label="Shader editor">
        <span className={css.flavourChip} title="Shader flavour (from the entry point)">
          <span aria-hidden="true">◆</span>
          {flavour === null ? 'No entry point' : FLAVOUR_LABEL[flavour]}
        </span>
        <span className={css.applyState} aria-live="polite" data-testid="shader-apply-state">
          {applyText}
        </span>
        <span className={css.toolbarSpacer} />
        <Toggle
          size="compact"
          pressed={autoApply}
          disabled={reason !== null}
          title="Apply 600 ms after typing pauses when the source has no errors"
          onPressedChange={setAutoApply}
        >
          Live
        </Toggle>
        {applyButton(applyRef)}
        <Toggle
          size="compact"
          pressed={layout.docked}
          title={
            layout.docked
              ? 'Move the editor back to the side inspector'
              : 'Dock the editor below the canvas (full width, resizable)'
          }
          data-testid="shader-dock"
          onPressedChange={layout.setDocked}
        >
          Dock
        </Toggle>
        <Button
          size="compact"
          aria-label="Open the large editor"
          aria-expanded={expanded}
          onClick={() => {
            setExpanded(true);
          }}
        >
          ⤢
        </Button>
      </div>
      <div ref={wellRef} className={css.editorWell}>
        {expanded ? <p className={css.editorLoading}>Editing in the large editor.</p> : null}
        {editor}
      </div>
      <p id={hintId} className={css.hint}>
        <kbd className={css.kbd}>Ctrl/⌘ Enter</kbd> apply · <kbd className={css.kbd}>F8</kbd> next problem ·{' '}
        <kbd className={css.kbd}>Esc</kbd> <kbd className={css.kbd}>Esc</kbd> leave the editor · Ctrl/⌘ Z in the editor
        undoes typing; Undo outside it reverts an apply.
      </p>
      {/* M1c-C1: the reflected params sit above the problems list. */}
      {params}
      <ShaderProblems
        diagnostics={problems}
        onReveal={reveal}
        open={problemsOpen}
        onOpenChange={setProblemsOpen}
        countId={countId}
      />
      {state.kind === 'done' && reflectedSource === text && blocker === APPLY_BLOCKERS.errors && (
        <p className={css.hint}>{APPLY_BLOCKERS.errors}</p>
      )}
      {expanded &&
        createPortal(
          <div
            className={css.overlayBackdrop}
            onKeyDown={(e) => {
              if (e.key === 'Escape' && !(e.target instanceof HTMLElement && e.target.closest('.cm-editor') !== null)) {
                e.preventDefault();
                setExpanded(false);
              }
            }}
          >
            <div className={css.overlay} role="dialog" aria-modal="true" aria-label={`Shader code of ${name}`}>
              <div className={css.overlayHeader}>
                <span>{name}</span>
                <span className={css.applyState}>{applyText}</span>
                <span className={css.toolbarSpacer} />
                {applyButton(null)}
                <Button
                  ref={closeRef}
                  size="compact"
                  onClick={() => {
                    setExpanded(false);
                  }}
                >
                  Close
                </Button>
              </div>
              <div ref={setOverlayWell} className={css.overlayWell} />
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
}
