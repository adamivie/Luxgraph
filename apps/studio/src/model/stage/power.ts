/**
 * Power model mapping (04 §6, 07 §25.3): which props hang off which PSU. A
 * port names its injection zone (`PortOutput.zone`), the zone names its PSU,
 * and the port's runs name the props it drives; the output-faithful preview
 * outlines the props of PSUs that limit.
 */

import { type StageDoc } from './doc';

/** The zones of a power model, as far as the mapping needs them. */
export interface PowerZoneRef {
  readonly id: string;
  readonly psu: string;
}

/** Prop ids driven by a port whose zone is on one of `psus`. */
export function propsOfPsus(
  stage: Pick<StageDoc, 'controllers'>,
  zones: readonly PowerZoneRef[],
  psus: ReadonlySet<string>,
): ReadonlySet<string> {
  const out = new Set<string>();
  if (psus.size === 0) return out;
  const zonePsu = new Map(zones.map((z) => [z.id, z.psu]));
  for (const c of Object.values(stage.controllers)) {
    for (const port of c.ports) {
      const output = port.output;
      const zone =
        typeof output === 'object' && output !== null && !Array.isArray(output)
          ? (output as Readonly<Record<string, unknown>>)['zone']
          : undefined;
      if (typeof zone !== 'string') continue;
      const psu = zonePsu.get(zone);
      if (psu === undefined || !psus.has(psu)) continue;
      for (const run of port.runs) {
        if ('String' in run && 'Prop' in run.String.emitter) out.add(run.String.emitter.Prop);
      }
    }
  }
  return out;
}
