/**
 * Project dialogs (07 §6.1 project menu; 01 §10 `project.*`): new, open (with
 * the engine's recent list), save as, and recovery after a crash. Paths are
 * engine-side paths: the engine owns the files (07 §2.1).
 */

import { useEffect, useId, useRef, useState } from 'react';

import { Button } from '@/design';

import { displayChord } from '../commands/keys';
import { useRegistryVersion } from '../commands/useActions';
import { hostRequest } from '../engine/calls';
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
        onChange={(e) => {
          onChange(e.target.value);
        }}
      />
      <span id={hintId} className={ui.fieldHint}>
        {hint}
      </span>
    </div>
  );
}

function ErrorLine({ error }: { error: string | null }) {
  return error === null ? null : (
    <p className={ui.fieldError} role="alert">
      {error}
    </p>
  );
}

function NewProjectDialog({ onClose }: { onClose: () => void }) {
  const { host, toasts } = useServices();
  const [name, setName] = useState('Untitled');
  const [path, setPath] = useState('');
  const nameId = useId();
  const p = usePending();
  const submit = async (): Promise<void> => {
    if (name.trim() === '' || path.trim() === '') return;
    if (await p.run('New project', () => engine.projectNew(hostRequest(host), path.trim(), name.trim()))) {
      toasts.push({ severity: 'ok', message: `Created "${name.trim()}".`, key: 'project.new' });
      onClose();
    }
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
          <Button disabled={p.busy || name.trim() === '' || path.trim() === ''} onClick={() => void submit()}>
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
          }}
        />
      </div>
      <PathField label="Folder on the engine" value={path} onChange={setPath} hint="e.g. ~/LuxGraph/My Show.luxproj" />
      <ErrorLine error={p.error} />
    </Dialog>
  );
}

function OpenProjectDialog({ onClose }: { onClose: () => void }) {
  const { host, toasts } = useServices();
  const [path, setPath] = useState('');
  const [recent, setRecent] = useState<readonly string[] | null>(null);
  const p = usePending();
  useEffect(() => {
    let cancelled = false;
    engine.projectListRecent(hostRequest(host)).then(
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
  }, [host]);
  const open = async (target: string): Promise<void> => {
    if (target.trim() === '') return;
    if (await p.run('Open project', () => engine.projectOpen(hostRequest(host), target.trim()))) {
      toasts.push({ severity: 'ok', message: `Opened ${target.trim()}.`, key: 'project.open' });
      onClose();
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
          <Button disabled={p.busy || path.trim() === ''} onClick={() => void open(path)}>
            Open
          </Button>
        </>
      }
    >
      <PathField label="Project path on the engine" value={path} onChange={setPath} hint="A .luxproj folder." />
      <div className={ui.field}>
        <span className={ui.sectionTitle}>Recent</span>
        {recent === null ? (
          <span className={ui.fieldHint}>Loading…</span>
        ) : recent.length === 0 ? (
          <span className={ui.fieldHint}>No recent projects.</span>
        ) : (
          <ul className={ui.list} aria-label="Recent projects">
            {recent.map((r) => (
              <li key={r}>
                <button
                  type="button"
                  className={ui.listRow}
                  onClick={() => {
                    setPath(r);
                  }}
                  onDoubleClick={() => void open(r)}
                >
                  <span className={`${ui.mono} ${ui.truncate}`}>{r}</span>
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
  const { host, toasts } = useServices();
  const [path, setPath] = useState('');
  const p = usePending();
  const submit = async (): Promise<void> => {
    if (path.trim() === '') return;
    if (await p.run('Save as', () => engine.projectSaveAs(hostRequest(host), path.trim()))) {
      toasts.push({ severity: 'ok', message: `Saved to ${path.trim()}.`, key: 'project.saved' });
      onClose();
    }
  };
  return (
    <Dialog
      title="Save project as"
      onClose={onClose}
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={p.busy || path.trim() === ''} onClick={() => void submit()}>
            Save
          </Button>
        </>
      }
    >
      <PathField label="New project path on the engine" value={path} onChange={setPath} hint="A new .luxproj folder." />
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
    if (await p.run('Recover', () => engine.projectRecover(hostRequest(host), choice))) {
      toasts.push({ severity: 'ok', message: RECOVERY_LABELS[choice].label + ': done.', key: 'project.recover' });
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
