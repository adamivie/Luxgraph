/**
 * Creating a graph and putting it on a track (verification fix, M1c B2): the
 * two steps a new user needs between "build an effect" and "perform it".
 *
 * - `newGraphJson`: a fresh Content graph with its output node already placed
 *   (like an Out TOP in TouchDesigner), so the first palette node has
 *   somewhere to go.
 * - `playOnTrackPlan`: the commands that put a graph into a new clip slot of
 *   an existing content track (`add_clip_slot`), or onto a new track whose
 *   first slot holds it (`add_track`), with the track and slot to launch and
 *   the clip instance to focus in the editor.
 *
 * Pure functions over the document view; the dialog sends the plan as one
 * envelope (one undo entry).
 *
 * Owner: verification (B2).
 */

import {
  type EntityId,
  GRAPH_OUTPUT_NODE_TYPE,
  graphCommand,
  type GraphSummary,
  type Json,
  mixerCommand,
  readMixer,
  type TrackDoc,
} from '@/model';
import { type Command } from '@/net';

type Rec = Readonly<Record<string, unknown>>;

function rec(v: unknown): Rec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : null;
}

/** "Graph N": the first name of that form no graph uses. */
export function nextGraphName(summaries: readonly Pick<GraphSummary, 'name'>[], base = 'Graph'): string {
  const used = new Set(summaries.map((g) => g.name));
  for (let i = 1; ; i++) {
    const name = `${base} ${String(i)}`;
    if (!used.has(name)) return name;
  }
}

/** A new Content graph `id` named `name`, holding only its output node `outId`. */
export function newGraphJson(id: EntityId, name: string, outId: EntityId): Json {
  return {
    schema: 'luxgraph/graph@1.0.0',
    id,
    name,
    kind: 'Content',
    nodes: {
      [outId]: { id: outId, ty: GRAPH_OUTPUT_NODE_TYPE, label: 'Out', pos: [480, 0] },
    },
    edges: {},
  };
}

/** The `add_graph` command for {@link newGraphJson}. */
export function newGraphCommand(id: EntityId, name: string, outId: EntityId): Command {
  return graphCommand({ op: 'add_graph', graph: newGraphJson(id, name, outId) });
}

/** Content tracks (not groups) a clip can be added to, in mixer order. */
export function contentTracks(view: unknown): readonly TrackDoc[] {
  return readMixer(rec(view)?.['mixer']).tracks.filter((t) => rec(t.kind)?.['Group'] === undefined);
}

/** Where to put the graph: an existing track, or a new one with this name. */
export type TrackChoice =
  { readonly kind: 'track'; readonly track: EntityId } | { readonly kind: 'new'; readonly name: string };

export interface PlayOnTrackPlan {
  readonly commands: readonly Command[];
  readonly track: EntityId;
  /** Index of the new slot in the track's grid (what `clip.launch` takes). */
  readonly slot: number;
  readonly clip: EntityId;
  /** Display name of the track. */
  readonly trackName: string;
  /** "Track › Clip": the owner crumb of the clip instance. */
  readonly ownerLabel: string;
}

/** Track colours for new tracks, cycled by track count (`[u8; 3]`, the strip's chip colour). */
export const NEW_TRACK_COLORS: readonly (readonly [number, number, number])[] = [
  [255, 122, 69],
  [77, 163, 255],
  [176, 102, 255],
  [61, 220, 151],
  [255, 196, 61],
  [255, 92, 160],
];

/**
 * The commands that put `graph` (named `clipName`) into a new clip slot on
 * `choice`. `ids` supplies fresh ULIDs (clip, and track for a new track). Null
 * when the chosen track no longer exists or is not a content track.
 */
export function playOnTrackPlan(
  view: unknown,
  graph: EntityId,
  clipName: string,
  choice: TrackChoice,
  ids: { readonly clip: EntityId; readonly track: EntityId },
  /**
   * Make the new slot the track's `autoplay` slot, so it plays as soon as the
   * mixer recompiles (engines without `clip.launch`, clips.v1).
   */
  autoplay = false,
): PlayOnTrackPlan | null {
  const slotJson: Json = { clip: { clip: ids.clip, graph, name: clipName }, has_stop: true };
  if (choice.kind === 'new') {
    const name = choice.name.trim() === '' ? clipName : choice.name.trim();
    const count = readMixer(rec(view)?.['mixer']).tracks.length;
    const color = NEW_TRACK_COLORS[count % NEW_TRACK_COLORS.length] ?? [255, 255, 255];
    return {
      commands: [
        mixerCommand({
          op: 'add_track',
          track: {
            id: ids.track,
            name,
            color: [...color],
            clip_slots: [slotJson],
            ...(autoplay ? { autoplay: 0 } : {}),
          },
        }),
      ],
      track: ids.track,
      slot: 0,
      clip: ids.clip,
      trackName: name,
      ownerLabel: `${name} › ${clipName}`,
    };
  }
  const t = contentTracks(view).find((x) => x.id === choice.track);
  if (t === undefined) return null;
  const slot = t.clip_slots.length;
  const autoplayPath = `/mixer/tracks/${t.id}/autoplay`;
  return {
    commands: [
      mixerCommand({ op: 'add_clip_slot', track: t.id, slot: slotJson }),
      ...(autoplay ? [{ kind: 'set', args: { path: autoplayPath, value: slot } } satisfies Command] : []),
    ],
    track: t.id,
    slot,
    clip: ids.clip,
    trackName: t.name,
    ownerLabel: `${t.name} › ${clipName}`,
  };
}
