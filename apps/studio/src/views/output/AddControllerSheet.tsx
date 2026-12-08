/**
 * Add controller sheet (M1c-C1 §3.10): name, protocol, IPv4 address (the port
 * defaults per protocol), ports, universes per port with the first universe
 * and start channel, IC and colour order. "Add like this…" opens it
 * pre-filled from a controller with an empty address. Adding sends one
 * undoable envelope (`add_controller` + `set_ports`); the new controller is
 * selected and shows in Devices as "No report" until outputs are armed.
 *
 * Owner: polish agent.
 */

import { type ReactNode, useId, useMemo, useRef, useState } from 'react';

import { Button, SegmentedControl } from '@/design';
import { KNOWN_ICS, namesOf } from '@/model';
import { Dialog, useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import * as sheet from './addController.css';
import {
  addControllerEdit,
  blankDraft,
  type ControllerDraft,
  DEFAULT_UDP_PORT,
  type DraftErrors,
  type DraftField,
  draftLike,
  draftOrderChoices,
  isUniverseProtocol,
  NEW_PROTOCOLS,
  type NewControllerProtocol,
  UNIVERSE_RANGE,
  validateDraft,
  withProtocol,
} from './addController';
import * as css from './output.css';
import { applyPatch, useOutputStoreApi, useOutputUi } from './outputContext';
import { type AddSheetState } from './outputStore';

function Field({
  id,
  label,
  hint,
  error,
  wide = false,
  children,
}: {
  readonly id: string;
  readonly label: string;
  readonly hint?: string;
  readonly error?: string | undefined;
  readonly wide?: boolean;
  readonly children: ReactNode;
}) {
  return (
    <div className={wide ? `${sheet.field} ${sheet.wide}` : sheet.field}>
      <label className={sheet.label} htmlFor={id}>
        {label}
      </label>
      {children}
      {error !== undefined ? (
        <p id={`${id}-msg`} className={sheet.error}>
          {error}
        </p>
      ) : (
        hint !== undefined && (
          <p id={`${id}-msg`} className={sheet.hint}>
            {hint}
          </p>
        )
      )}
    </div>
  );
}

/** What the ports will be addressed as, in words ("4 ports · universes 0–15 · channel 1"). */
function addressingSummary(d: ControllerDraft): string | null {
  const ports = Number(d.ports);
  if (!Number.isInteger(ports) || ports < 1) return null;
  const portWord = `${String(ports)} port${ports === 1 ? '' : 's'}`;
  if (!isUniverseProtocol(d.protocol)) return `${portWord}, addressed by the protocol (DDP byte offsets).`;
  const per = Number(d.universesPerPort);
  const first = Number(d.firstUniverse);
  if (!Number.isInteger(per) || !Number.isInteger(first) || per < 1) return null;
  const last = first + ports * per - 1;
  return `${portWord} · universes ${String(first)}–${String(last)} · from channel ${d.startChannel.trim() || '1'}`;
}

export function AddControllerSheet({
  state,
  onClose,
}: {
  readonly state: AddSheetState;
  readonly onClose: () => void;
}) {
  const services = useServices();
  const output = useOutputStoreApi();
  const doc = useStageDoc();
  const taken = useMemo(() => namesOf(doc.controllers), [doc.controllers]);
  const source = state.k === 'adopt' ? doc.controllers[state.from] : undefined;
  const [draft, setDraft] = useState<ControllerDraft>(() =>
    source === undefined ? blankDraft(taken) : draftLike(source, taken),
  );
  const [touched, setTouched] = useState<ReadonlySet<DraftField>>(new Set());
  const [submitted, setSubmitted] = useState(false);
  const [busy, setBusy] = useState(false);
  const firstField = useRef<HTMLInputElement>(null);
  const addressField = useRef<HTMLInputElement>(null);
  const base = useId();
  const ids = {
    name: `${base}-name`,
    address: `${base}-address`,
    ports: `${base}-ports`,
    per: `${base}-per`,
    first: `${base}-first`,
    channel: `${base}-channel`,
    ic: `${base}-ic`,
    order: `${base}-order`,
  };

  const result = validateDraft(draft, taken);
  const errors: DraftErrors = 'errors' in result ? result.errors : {};
  const shown = (f: DraftField): string | undefined => (submitted || touched.has(f) ? errors[f] : undefined);
  const set = (patch: Partial<ControllerDraft>): void => {
    setDraft((d) => ({ ...d, ...patch }));
  };
  const touch = (f: DraftField) => (): void => {
    setTouched((t) => (t.has(f) ? t : new Set([...t, f])));
  };
  const inputProps = (f: DraftField, id: string) => ({
    id,
    className: css.input,
    'aria-invalid': shown(f) !== undefined || undefined,
    'aria-describedby': `${id}-msg`,
    onBlur: touch(f),
    spellCheck: false,
  });

  const submit = async (): Promise<void> => {
    setSubmitted(true);
    if (busy) return;
    const checked = validateDraft(draft, taken);
    if ('errors' in checked) return;
    setBusy(true);
    const index = doc.controller_order.length;
    const ok = await applyPatch(services, addControllerEdit(checked.value, index));
    setBusy(false);
    if (!ok) return;
    output.getState().selectController(checked.value.controller.id);
    services.ui.getState().select({ k: 'controller', id: checked.value.controller.id });
    onClose();
  };

  const universes = isUniverseProtocol(draft.protocol);
  const range = universes ? UNIVERSE_RANGE[draft.protocol] : null;
  const orders = draftOrderChoices(draft);
  const ic = KNOWN_ICS.find((i) => i.id === draft.ic);
  const summary = addressingSummary(draft);
  const title = source === undefined ? 'Add controller' : `Add a controller like ${source.name}`;
  return (
    <Dialog
      title={title}
      description="LuxGraph sends to the controller at this address. It shows as “No report” until outputs are armed."
      onClose={onClose}
      onSubmit={() => void submit()}
      initialFocus={source === undefined ? firstField : addressField}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={busy} onClick={() => void submit()}>
            Add controller
          </Button>
        </>
      }
    >
      <div className={sheet.grid} data-testid="add-controller-sheet">
        {source !== undefined && (
          <p className={sheet.template}>
            Copies the protocol settings and ports of {source.name}. Runs are not copied: patch them after adding.
          </p>
        )}
        <Field id={ids.name} label="Name" error={shown('name')} wide>
          <input
            {...inputProps('name', ids.name)}
            ref={firstField}
            value={draft.name}
            maxLength={80}
            autoComplete="off"
            onChange={(e) => {
              set({ name: e.target.value });
            }}
          />
        </Field>
        <div className={`${sheet.field} ${sheet.wide}`}>
          <span className={sheet.label}>Protocol</span>
          <SegmentedControl<NewControllerProtocol>
            label="Protocol"
            options={NEW_PROTOCOLS}
            value={draft.protocol}
            onChange={(p) => {
              setDraft((d) => withProtocol(d, p));
            }}
          />
        </div>
        <Field
          id={ids.address}
          label="Address"
          hint={`IPv4 address; the port defaults to ${String(DEFAULT_UDP_PORT[draft.protocol])}. Add :port to change it.`}
          error={shown('address')}
          wide
        >
          <input
            {...inputProps('address', ids.address)}
            ref={addressField}
            value={draft.address}
            placeholder={`10.0.0.40 (port ${String(DEFAULT_UDP_PORT[draft.protocol])})`}
            inputMode="decimal"
            autoComplete="off"
            onChange={(e) => {
              set({ address: e.target.value });
            }}
          />
        </Field>
        <Field id={ids.ports} label="Ports" error={shown('ports')}>
          <input
            {...inputProps('ports', ids.ports)}
            value={draft.ports}
            inputMode="numeric"
            onChange={(e) => {
              set({ ports: e.target.value });
            }}
          />
        </Field>
        {universes && range !== null ? (
          <>
            <Field id={ids.per} label="Universes per port" error={shown('universesPerPort')}>
              <input
                {...inputProps('universesPerPort', ids.per)}
                value={draft.universesPerPort}
                inputMode="numeric"
                onChange={(e) => {
                  set({ universesPerPort: e.target.value });
                }}
              />
            </Field>
            <Field
              id={ids.first}
              label="First universe"
              hint={`${String(range.min)}–${String(range.max)}`}
              error={shown('firstUniverse')}
            >
              <input
                {...inputProps('firstUniverse', ids.first)}
                value={draft.firstUniverse}
                inputMode="numeric"
                onChange={(e) => {
                  set({ firstUniverse: e.target.value });
                }}
              />
            </Field>
            <Field id={ids.channel} label="Start channel" hint="1–512" error={shown('startChannel')}>
              <input
                {...inputProps('startChannel', ids.channel)}
                value={draft.startChannel}
                inputMode="numeric"
                onChange={(e) => {
                  set({ startChannel: e.target.value });
                }}
              />
            </Field>
          </>
        ) : (
          <p className={sheet.hint}>DDP addresses each port itself; there are no universes to set.</p>
        )}
        <Field id={ids.ic} label="Pixel IC">
          <select
            id={ids.ic}
            className={css.select}
            value={draft.ic}
            onChange={(e) => {
              const next = e.target.value;
              setDraft((d) => {
                const channels = KNOWN_ICS.find((i) => i.id === next)?.channels ?? 3;
                const keep = d.colorOrder.length === channels;
                return { ...d, ic: next, colorOrder: keep ? d.colorOrder : '' };
              });
            }}
          >
            {KNOWN_ICS.map((i) => (
              <option key={i.id} value={i.id}>
                {i.name}
              </option>
            ))}
            {ic === undefined && draft.ic !== '' && <option value={draft.ic}>{draft.ic}</option>}
          </select>
        </Field>
        <Field id={ids.order} label="Colour order">
          <select
            id={ids.order}
            className={css.select}
            value={draft.colorOrder}
            onChange={(e) => {
              set({ colorOrder: e.target.value });
            }}
          >
            <option value="">IC default ({ic?.defaultOrder ?? 'RGB'})</option>
            {orders.map((o) => (
              <option key={o.value} value={o.value}>
                {o.value}
              </option>
            ))}
          </select>
        </Field>
        {summary !== null && (
          <p className={sheet.summary} data-testid="add-controller-summary">
            {summary}
          </p>
        )}
      </div>
    </Dialog>
  );
}

/** The sheet as Output mode shows it (from the Output store); nothing while closed. */
export function AddControllerHost() {
  const state = useOutputUi((s) => s.addSheet);
  const output = useOutputStoreApi();
  const doc = useStageDoc();
  if (state === null) return null;
  // An "Add like this…" source deleted meanwhile: the sheet starts blank.
  const effective: AddSheetState =
    state.k === 'adopt' && doc.controllers[state.from] === undefined ? { k: 'new' } : state;
  const key = effective.k === 'new' ? 'new' : `adopt:${effective.from}`;
  return (
    <AddControllerSheet
      key={key}
      state={effective}
      onClose={() => {
        output.getState().setAddSheet(null);
      }}
    />
  );
}
