/**
 * Project dialogs (07 §6.1 project menu; 01 §10 `project.*`): new, open (with
 * the engine's recent list), save as, and recovery after a crash. Paths are
 * engine-side paths: the engine owns the files (07 §2.1).
 */

import { useEffect, useId, useRef, useState } from 'react';
import { useStore } from 'zustand';

import { Button } from '@/design';

import { displayChord } from '../commands/keys';
import { useRegistryVersion } from '../commands/useActions';
import { hostRequest } from '../engine/calls';
import {
  enginePathProblem,
  newProject,
  openProject,
  type RecentEntry,
  recentProjects,
  saveProjectAs,
} from '../engine/projects';
import { engine, errorMessage, RECOVERY_CHOICES, type RecoveryChoice } from '../engine/requests';
import { type DialogKind, useServices, useShellUi } from '../services';
import * as panelCss from '../panels/panels.css';
import * as ui from '../ui.css';
import { Dialog } from './Dialog';

function usePending(): {
  readonly busy: boolean;
  readonly error: string | null;
  readonly run: (action: string, fn: () => Promise<unknown>) => Promise<boolean>;
} {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return {
    busy,
    error,
    run: async (action, fn) => {
      setBusy(true);
      setError(null);
      try {
        await fn();
        return true;
      } catch (err) {
        setError(errorMessage(err, action));
        return false;
      } finally {
        setBusy(false);
      }
    },
  };
}

function PathField({
  label,
  value,
  onChange,
  hint,
}: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  hint: string;
}) {
  const id = useId();
  const hintId = useId();
  // Only complain once something was typed; an empty field just disables the action.
  const problem = value.trim() === '' ? null : enginePathProblem(value);
  return (
    <div className={ui.field}>
      <label htmlFor={id} className={ui.fieldLabel}>
        {label}
      </label>
      <input
        id={id}
        className={ui.monoField}
        value={value}
        spellCheck={false}
        aria-describedby={hintId}
        aria-invalid={problem !== null}
        onChange={(e) => {
          onChange(e.target.value);
        }}
      />
      <span id={hintId} className={problem === null ? ui.fieldHint : ui.fieldError}>
        {problem ?? hint}
      </span>
    </div>
  );
}

/** The folder that holds the open project (for path suggestions), or null. */
function useProjectFolder(): string | null {
  const { store } = useServices();
  const project = useStore(store, (s) => s.status.engine?.project ?? null);
  if (project === null) return null;
  const cut = Math.max(project.lastIndexOf('/'), project.lastIndexOf('\\'));
  return cut > 0 ? project.slice(0, cut) : null;
}

function joinPath(folder: string | null, leaf: string): string {
  if (folder === null) return '';
  const sep = folder.includes('\\') && !folder.includes('/') ? '\\' : '/';
  return `${folder}${sep}${leaf}`;
}

function slug(name: string): string {
  const s = name
    .trim()
    .replace(/[^A-Za-z0-9 _.-]+/g, '')
    .replace(/\s+/g, ' ');
  return s === '' ? 'Untitled' : s;
}

function ErrorLine({ error }: { error: string | null }) {
  return error === null ? null : (
    <p className={ui.fieldError} role="alert">
      {error}
    </p>
  );
}

function NewProjectDialog({ onClose }: { onClose: () => void }) {
  const services = useServices();
  const folder = useProjectFolder();
  const [name, setName] = useState('Untitled');
  const [path, setPath] = useState(() => joinPath(folder, 'Untitled'));
  const [pathEdited, setPathEdited] = useState(false);
  const nameId = useId();
  const p = usePending();
  const ready = name.trim() !== '' && enginePathProblem(path) === null;
  const submit = async (): Promise<void> => {
    if (!ready) return;
    if (await p.run('New project', () => newProject(services, path.trim(), name.trim()))) onClose();
  };
  return (
    <Dialog
      title="New project"
      description="Creates an empty project on the engine and opens it."
      onClose={onClose}
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={p.busy || !ready} onClick={() => void submit()}>
            Create
          </Button>
        </>
      }
    >
      <div className={ui.field}>
        <label htmlFor={nameId} className={ui.fieldLabel}>
          Name
        </label>
        <input
          id={nameId}
          className={ui.textField}
          value={name}
          onChange={(e) => {
            setName(e.target.value);
            if (!pathEdited) setPath(joinPath(folder, slug(e.target.value)));
          }}
        />
      </div>
      <PathField
        label="Project folder on the engine"
        value={path}
        onChange={(v) => {
          setPath(v);
          setPathEdited(true);
        }}
        hint="A new folder, as a full path on the engine machine (e.g. /home/me/Shows/My Show)."
      />
      <ErrorLine error={p.error} />
    </Dialog>
  );
}

function OpenProjectDialog({ onClose }: { onClose: () => void }) {
  const services = useServices();
  const [path, setPath] = useState('');
  const [recent, setRecent] = useState<readonly RecentEntry[] | null>(null);
  const p = usePending();
  useEffect(() => {
    let cancelled = false;
    recentProjects(services).then(
      (list) => {
        if (!cancelled) setRecent(list);
      },
      () => {
        if (!cancelled) setRecent([]);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [services]);
  const open = async (target: string): Promise<void> => {
    if (enginePathProblem(target) !== null) return;
    // An open that offers recovery has replaced this dialog with the recover dialog: keep that one.
    if (await p.run('Open project', () => openProject(services, target.trim()))) {
      if (services.ui.getState().dialog === 'project.open') onClose();
    }
  };
  return (
    <Dialog
      title="Open project"
      description="Opens a project stored on the engine. Unsaved changes in the current project are autosaved."
      onClose={onClose}
      onSubmit={() => void open(path)}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={p.busy || enginePathProblem(path) !== null} onClick={() => void open(path)}>
            Open
          </Button>
        </>
      }
    >
      <PathField
        label="Project path on the engine"
        value={path}
        onChange={setPath}
        hint="A project folder (or .zip), as a full path on the engine machine."
      />
      <div className={ui.field}>
        <span className={ui.sectionTitle}>Recent</span>
        {recent === null ? (
          <span className={ui.fieldHint}>Loading…</span>
        ) : recent.length === 0 ? (
          <span className={ui.fieldHint}>No recent projects.</span>
        ) : (
          <ul className={ui.list} aria-label="Recent projects">
            {recent.map((r) => (
              <li key={r.path}>
                <button
                  type="button"
                  className={ui.listRow}
                  aria-label={r.name === null ? r.path : `${r.name} (${r.path})`}
                  onClick={() => {
                    setPath(r.path);
                  }}
                  onDoubleClick={() => void open(r.path)}
                >
                  {r.name !== null && <span className={`${ui.truncate} ${ui.leading}`}>{r.name}</span>}
                  <span className={`${ui.mono} ${ui.truncate}`}>{r.path}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
      <ErrorLine error={p.error} />
    </Dialog>
  );
}

function SaveAsDialog({ onClose }: { onClose: () => void }) {
  const services = useServices();
  const folder = useProjectFolder();
  const name = useStore(services.store, (s) => {
    const project = s.doc.view as { readonly project?: { readonly name?: unknown } } | null;
    return typeof project?.project?.name === 'string' ? project.project.name : 'Untitled';
  });
  const [path, setPath] = useState(() => joinPath(folder, `${slug(name)} copy`));
  const p = usePending();
  const submit = async (): Promise<void> => {
    if (enginePathProblem(path) !== null) return;
    if (await p.run('Save as', () => saveProjectAs(services, path.trim()))) onClose();
  };
  return (
    <Dialog
      title="Save project as"
      onClose={onClose}
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={p.busy || enginePathProblem(path) !== null} onClick={() => void submit()}>
            Save
          </Button>
        </>
      }
    >
      <PathField
        label="New project path on the engine"
        value={path}
        onChange={setPath}
        hint="A new folder (or a path ending in .zip), as a full path on the engine machine."
      />
      <ErrorLine error={p.error} />
    </Dialog>
  );
}

const RECOVERY_LABELS: Readonly<Record<RecoveryChoice, { readonly label: string; readonly text: string }>> = {
  recover: { label: 'Recover autosave', text: 'Continue from the newer autosaved state.' },
  open_saved: { label: 'Open last save', text: 'Discard the autosave and open the last saved project.' },
  keep_both: { label: 'Keep both', text: 'Recover into a copy and keep the saved project untouched.' },
};

function RecoverDialog({ onClose }: { onClose: () => void }) {
  const { host, toasts } = useServices();
  const [choice, setChoice] = useState<RecoveryChoice>('recover');
  const first = useRef<HTMLInputElement>(null);
  const p = usePending();
  const groupId = useId();
  const submit = async (): Promise<void> => {
    let applied: number | undefined;
    const ok = await p.run('Recover', async () => {
      applied = (await engine.projectRecover(hostRequest(host), choice))?.applied;
    });
    if (ok) {
      const detail = applied === undefined ? '' : ` (${String(applied)} change${applied === 1 ? '' : 's'} replayed)`;
      toasts.push({
        severity: 'ok',
        message: `${RECOVERY_LABELS[choice].label}: done${detail}.`,
        key: 'project.recover',
      });
      onClose();
    }
  };
  return (
    <Dialog
      title="Recover project"
      description="The engine found an autosave newer than the last save (for example after a crash)."
      onClose={onClose}
      initialFocus={first}
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={p.busy} onClick={() => void submit()}>
            Continue
          </Button>
        </>
      }
    >
      <div role="radiogroup" aria-labelledby={groupId} className={ui.field}>
        <span id={groupId} className={ui.sectionTitle}>
          What to keep
        </span>
        {RECOVERY_CHOICES.map((c, i) => (
          <label key={c} className={ui.listRow}>
            <input
              ref={i === 0 ? first : undefined}
              type="radio"
              name="recovery"
              value={c}
              checked={choice === c}
              onChange={() => {
                setChoice(c);
              }}
            />
            <span>
              <strong>{RECOVERY_LABELS[c].label}</strong> <span className={ui.muted}>{RECOVERY_LABELS[c].text}</span>
            </span>
          </label>
        ))}
      </div>
      <ErrorLine error={p.error} />
    </Dialog>
  );
}

function ShortcutsDialog({ onClose }: { onClose: () => void }) {
  const { registry, platform } = useServices();
  useRegistryVersion();
  const actions = registry.list().filter((a) => registry.keysOf(a.id).length > 0);
  return (
    <Dialog title="Keyboard shortcuts" onClose={onClose} wide footer={<Button onClick={onClose}>Close</Button>}>
      <dl className={panelCss.props} aria-label="Keyboard shortcuts">
        {actions.map((a) => (
          <div key={a.id} style={{ display: 'contents' }}>
            <dt className={ui.secondary}>{a.label}</dt>
            <dd className={ui.row} style={{ margin: 0 }}>
              {registry.keysOf(a.id).map((k) => (
                <kbd key={k} className={ui.kbd}>
                  {displayChord(k, platform)}
                </kbd>
              ))}
            </dd>
          </div>
        ))}
      </dl>
    </Dialog>
  );
}

/** Renders the open shell dialog, if any. */
export function ShellDialogs() {
  const dialog: DialogKind | null = useShellUi((s) => s.dialog);
  const close = useShellUi((s) => s.closeDialog);
  switch (dialog) {
    case null:
      return null;
    case 'project.new':
      return <NewProjectDialog onClose={close} />;
    case 'project.open':
      return <OpenProjectDialog onClose={close} />;
    case 'project.saveAs':
      return <SaveAsDialog onClose={close} />;
    case 'project.recover':
      return <RecoverDialog onClose={close} />;
    case 'shortcuts':
      return <ShortcutsDialog onClose={close} />;
  }
}
