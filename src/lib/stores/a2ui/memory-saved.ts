/**
 * The saved states of the in-memory stand-in for `keeper-a2ui` (`a2ui-memory-transport.ts`), for tests and the
 * dev pages only. It answers `a2ui.state_export`, `state_check`, `surface_restore`, `state_keep`, `kept_list` and
 * `kept_remove` in the shapes and by the order of the real store's, and lets go of kept states in the order of its
 * `trim`; it checks nothing of a definition, keeps nothing on a disk, and nothing of it gets too old. What the real
 * one does is `keeper-a2ui`'s tests' to say.
 */
import type {
  KeptPanel,
  KeptWhy,
  LeftPanel,
  PanelNow,
  SavedPanel,
  StateCheckOutput,
  ValueDifference,
} from "@/lib/core/gen/modules/a2ui";
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import { formatPointer } from "@/lib/stores/a2ui-pointer";
import { A2UI_KNOWN_CATALOG_IDS, type A2uiCalls } from "@/lib/stores/a2ui-transport";
import A2UI_LIMITS from "../../../../syncular/limits.json";

/** A surface of the stand-in, as far as saving one needs it. */
export interface SavableSurface {
  panelId: string;
  revision: number;
  catalogId: string;
  title?: string;
  slot?: string;
  components: Record<string, unknown>[];
  state: unknown;
  /** Drawn from a saved state. */
  restored: boolean;
  /** No agent holds a token of it here. */
  unheard: boolean;
  origins: Origins;
}

/** Who drew it (A2UI/AD-19), as `keeper-a2ui`'s `PanelOrigins`: what was told of the panel, and what a saved state says. */
export interface Origins {
  own?: A2uiPanelOrigin;
  /** There where the panel was drawn from a saved state, whatever that one says. */
  saved?: { word?: A2uiPanelOrigin };
}

/** What the window is shown of it. */
export const shownOrigin = ({ own, saved }: Origins) => (saved === undefined ? own : saved.word);

/** An id of T3's, as `keeper-a2ui`'s `is_an_id`. */
const idIn = (held: unknown): string | undefined =>
  typeof held === "string" &&
  held.length <= A2UI_LIMITS.a2uiOriginIdMaxBytes &&
  /^[A-Za-z0-9][A-Za-z0-9._~:%-]*$/.test(held)
    ? held
    : undefined;

/** A name as it is kept, as `plain` there: one line, and nothing hidden in it. */
function nameIn(held: unknown): string | undefined {
  if (typeof held !== "string") return undefined;
  if (new TextEncoder().encode(held).length > A2UI_LIMITS.a2uiOriginNameMaxBytes) return undefined;
  const read = held
    .replace(/[\p{Default_Ignorable_Code_Point}\u2028-\u202e\ufff9-\ufffb]/gu, "")
    .replace(/[\s\p{Cc}\u2800]+/gu, " ")
    .trim();
  return read === "" ? undefined : read;
}

/** What a file's `origin` is read for, as `of_object` there: what an agent could have said, and no more. */
export function originIn(held: unknown): A2uiPanelOrigin | undefined {
  if (!isBag(held) || (held.told_by !== "t3" && held.told_by !== "agent")) return undefined;
  const [agent, t3_thread] = [nameIn(held.agent), idIn(held.t3_thread)];
  if (agent === undefined && t3_thread === undefined) return undefined;
  const t3_environment = t3_thread === undefined ? undefined : idIn(held.t3_environment);
  return {
    told_by: t3_thread === undefined ? "agent" : held.told_by,
    ...(agent !== undefined && { agent }),
    ...(t3_environment !== undefined && { t3_environment }),
    ...(t3_thread !== undefined && { t3_thread }),
  };
}

/** What a file has of it, as `in_a_file` there: the conversation's id only where the window asks for it. */
function originInFile(told: A2uiPanelOrigin, conversation: boolean): A2uiPanelOrigin | undefined {
  if (conversation && told.t3_thread !== undefined) {
    const { t3_environment, ...rest } = told;
    return told.told_by === "agent" && t3_environment !== undefined ? told : rest;
  }
  const { agent, t3_thread: id } = told;
  if (agent === undefined) return undefined;
  if (id !== undefined && agent.toLowerCase().includes(id.toLowerCase())) return undefined;
  return { told_by: "agent", agent };
}

/** What a dismissed panel's row still knows. */
export interface DismissedRow {
  readonly panelId: string;
  /** What was told of it: its agent may draw it again. */
  readonly own?: A2uiPanelOrigin;
}

/** What the stand-in lends its saved half. */
export interface SavedHost {
  readonly surfaces: ReadonlyMap<string, SavableSurface>;
  /** Dismissed panels that still have a row: a state can take their place. */
  readonly dismissed: ReadonlyMap<string, DismissedRow>;
  now(): number;
  refuse(code: string, reason: string): Error;
  /** What the person at work typed on it; and what a restore brings back. */
  typed(surfaceId: string): Record<string, unknown>;
  setTyped(surfaceId: string, typed: Record<string, unknown>): void;
  /** Who is signed in, and everybody who typed on it and did not send it. */
  owner(): string;
  typists(surfaceId: string): readonly string[];
  /** Draws `saved` as `surfaceId`, a new document; answers its revision. */
  draw(surfaceId: string, saved: SavedPanel, beside: boolean, origins: Origins): number;
  /** Called after `a2ui.state_keep` succeeds, so any standing save ask clears as in Rust. */
  onKept?(surfaceId: string): void;
}

interface Kept {
  id: string;
  surfaceId: string;
  why: KeptWhy;
  saved: SavedPanel;
  /** As the store itself remembers it, which a file cannot say. */
  origins: Origins;
  /** What of it is lost, where it was damaged. */
  damaged: boolean;
  /** Everybody whose typed text it holds; {@link SavedHost.typed}'s is of `by`. */
  typists: readonly string[];
  by: string;
}

type Handlers = Pick<
  { [K in keyof A2uiCalls]: (input: A2uiCalls[K]["input"]) => Promise<A2uiCalls[K]["output"]> },
  | "a2ui.state_export"
  | "a2ui.state_check"
  | "a2ui.surface_restore"
  | "a2ui.state_keep"
  | "a2ui.kept_list"
  | "a2ui.kept_remove"
>;

export interface MemorySaved {
  readonly handlers: Handlers;
  /** Puts by the state of a surface that goes or is replaced. */
  keep(surfaceId: string, surface: SavableSurface, why: KeptWhy): string;
  /** What is kept, newest first. */
  kept(): readonly { id: string; surfaceId: string; why: KeptWhy }[];
  /** The next state that is put by does not stay, as on a disk that is full. */
  forgetNext(): void;
  /** A kept state of which only its values can still be read. */
  damage(id: string): void;
  /** A panel that could neither be drawn nor kept, and who typed on it. */
  leave(panel: LeftPanel, typists?: readonly string[]): void;
}

/**
 * The bounds of `syncular/limits.json`: `a2uiKeptMaxStates` of a panel and `a2uiKeptMaxPanels`, each for what the
 * person saved and for the rest by itself, and `a2uiKeptMaxBytes` of all together.
 */
const STATES_MAX = 10;
const PANELS_MAX = 20;
const BYTES_MAX = 32 * 1024 * 1024;

/** `KeptWhy::weight` of `keeper-a2ui-api`. */
const WEIGHT: Record<KeptWhy, number> = {
  replaced: 0,
  changed_elsewhere: 0,
  deleted: 1,
  evicted: 2,
  refused: 2,
  removed_elsewhere: 2,
  replaced_elsewhere: 2,
  replaced_by_person: 3,
  restored_over: 3,
  dismissed: 3,
  saved: 3,
};

const isBag = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const copy = <T>(value: T): T => JSON.parse(JSON.stringify(value)) as T;

/** Stands for the file's SHA-256: it changes when anything of it does. */
function digestOf(saved: Omit<SavedPanel, "digest">): string {
  let sum = 0x811c9dc5;
  for (const char of JSON.stringify(saved)) {
    sum = Math.imul(sum ^ (char.codePointAt(0) ?? 0), 0x01000193) >>> 0;
  }
  return sum.toString(16).padStart(8, "0").repeat(8);
}

/** The values under `/state` that differ, each by its pointer. */
function differ(saved: unknown, now: unknown, path: readonly string[], out: ValueDifference[]) {
  const both = [saved, now];
  if (both.every(isBag) || both.every(Array.isArray)) {
    const [was, is] = both as [Record<string, unknown>, Record<string, unknown>];
    for (const key of new Set([...Object.keys(was), ...Object.keys(is)])) {
      const at = [...path, key];
      if (!(key in was)) out.push({ path: formatPointer(at), change: "added" });
      else if (!(key in is)) out.push({ path: formatPointer(at), change: "removed" });
      else differ(was[key], is[key], at, out);
    }
    return;
  }
  if (JSON.stringify(saved) !== JSON.stringify(now)) {
    out.push({ path: formatPointer(path), change: "changed" });
  }
}

export function createMemorySaved(host: SavedHost): MemorySaved {
  let kept: Kept[] = [];
  let left: (LeftPanel & { readonly typists?: readonly string[] })[] = [];
  let made = 0;
  let forget = false;
  const next = () => {
    made += 1;
    return made.toString(16).padStart(32, "0");
  };

  const savedOf = (surfaceId: string, surface: SavableSurface): SavedPanel => {
    const typed = host.typed(surfaceId);
    const origin = shownOrigin(surface.origins);
    return {
      format: 1,
      panel_id: surface.panelId,
      ...(surface.title === undefined ? {} : { title: surface.title }),
      saved_at_ms: host.now(),
      catalog_id: surface.catalogId,
      ...(surface.slot === undefined ? {} : { slot: surface.slot }),
      components: copy(surface.components),
      state: copy(surface.state) as Record<string, unknown>,
      ...(origin === undefined ? {} : { origin: copy(origin) }),
      ...(Object.keys(typed).length === 0 ? {} : { typed: copy(typed) }),
    };
  };
  const keep = (surfaceId: string, surface: SavableSurface, why: KeptWhy): string => {
    const id = next();
    if (forget) {
      forget = false;
      return id;
    }
    const { origins } = surface;
    const typists = host.typists(surfaceId);
    const saved = savedOf(surfaceId, surface);
    kept = [
      { id, surfaceId, why, saved, origins, damaged: false, typists, by: host.owner() },
      ...kept,
    ];
    letGo(surface.panelId, WEIGHT[why] > 0 ? id : null);
    return id;
  };
  /** As `keeper-a2ui`'s `trim`: what the bounds take, `leaving` being the last state of a panel that goes now. */
  const letGo = (panelId: string, leaving: string | null) => {
    const order = (one: Kept) => [
      Number(one.id === leaving),
      Number(one.why === "saved"),
      Number(one.saved.typed != null),
      WEIGHT[one.why],
    ];
    /** The last to go first; `kept` has the newest first, and a sort keeps that among equals. */
    const ranked = (of: readonly Kept[]) =>
      [...of].sort((a, b) => {
        const [is, other] = [order(a), order(b)];
        const at = is.findIndex((value, index) => value !== other[index]);
        return at < 0 ? 0 : (other[at] ?? 0) - (is[at] ?? 0);
      });
    const gone = new Set<Kept>();
    for (const saved of [true, false]) {
      const shelf = ranked(kept.filter(({ why }) => (why === "saved") === saved));
      const ofPanel = shelf.filter((one) => one.saved.panel_id === panelId);
      for (const one of ofPanel.slice(STATES_MAX)) gone.add(one);
      const left = shelf.filter((one) => !gone.has(one)).map((one) => one.saved.panel_id);
      const panels = [...new Set(left)].slice(0, PANELS_MAX);
      for (const one of shelf) if (!panels.includes(one.saved.panel_id)) gone.add(one);
    }
    let bytes = 0;
    for (const one of ranked(kept.filter((one) => !gone.has(one)))) {
      bytes += JSON.stringify(one.saved).length;
      if (bytes > BYTES_MAX) gone.add(one);
    }
    kept = kept.filter((one) => !gone.has(one));
  };

  /** The surfaces of the panel `panelId`, a dismissed one with a row among them. */
  const placesOf = (panelId: string): string[] =>
    [
      ...[...host.surfaces].map(([id, surface]) => [id, surface.panelId] as const),
      ...[...host.dismissed].map(([id, row]) => [id, row.panelId] as const),
    ]
      .filter(([, of]) => of === panelId)
      .map(([id]) => id)
      .sort();
  const newer = (saved: SavedPanel) =>
    saved.format !== 1 || !A2UI_KNOWN_CATALOG_IDS.includes(saved.catalog_id);

  interface Reading {
    saved: SavedPanel | null;
    reason: string | null;
    changed: boolean;
    kept: Kept | null;
  }
  const read = (input: { text?: string | null; kept_id?: string | null }): Reading => {
    if (typeof input.kept_id === "string") {
      const found = kept.find(({ id }) => id === input.kept_id);
      if (found === undefined) throw host.refuse("NOT_FOUND", "a2ui_unknown_kept");
      const reason = found.damaged
        ? "a2ui_saved_damaged"
        : newer(found.saved)
          ? "a2ui_saved_newer"
          : null;
      const { typed, ...others } = found.saved;
      const saved = found.by === host.owner() ? found.saved : others;
      return { saved: found.damaged ? null : saved, reason, changed: false, kept: found };
    }
    if (typeof input.text !== "string") throw host.refuse("INVALID_ARGUMENT", "a2ui_saved_source");
    const damaged: Reading = {
      saved: null,
      reason: "a2ui_saved_damaged",
      changed: false,
      kept: null,
    };
    let file: unknown;
    try {
      file = JSON.parse(input.text);
    } catch {
      return damaged;
    }
    if (!isBag(file) || typeof file.panel_id !== "string" || !isBag(file.state)) return damaged;
    if (file.origin != null && !isBag(file.origin)) return damaged;
    const { digest, ...written } = file as SavedPanel;
    const changed = written.format === 1 && digest !== digestOf(written);
    const { origin: held, ...rest } = written;
    const origin = originIn(held);
    const saved: SavedPanel = { ...rest, ...(origin !== undefined && { origin }) };
    return { saved, reason: newer(saved) ? "a2ui_saved_newer" : null, changed, kept: null };
  };
  const wordOf = (saved: SavedPanel): Origins => ({
    saved: { word: (saved.origin ?? undefined) as A2uiPanelOrigin | undefined },
  });
  /** As `keeper-a2ui`'s `put_here`: what keeper kept is what it was, also where nobody had told of it. */
  const putBack = (was: Origins, own: A2uiPanelOrigin | undefined): Origins => ({
    own: was.own ?? own,
    saved: was.saved ?? (was.own === undefined && own !== undefined ? {} : undefined),
  });
  const live = (surfaceId: string): SavableSurface => {
    const surface = host.surfaces.get(surfaceId);
    if (surface === undefined) throw host.refuse("NOT_FOUND", "a2ui_unknown_surface");
    return surface;
  };
  const nowOf = (saved: SavedPanel): PanelNow[] =>
    [...host.surfaces]
      .filter(([, surface]) => surface.panelId === saved.panel_id)
      .map(([surface_id, surface]) => {
        const values: ValueDifference[] = [];
        differ(saved.state, surface.state, ["state"], values);
        return {
          surface_id,
          restored: surface.restored,
          title_differs: (saved.title ?? null) !== (surface.title ?? null),
          drawing_differs:
            saved.catalog_id !== surface.catalogId ||
            JSON.stringify(saved.components) !== JSON.stringify(surface.components),
          values_differ: values.length,
          values: values.slice(0, 50),
        };
      });

  const handlers: Handlers = {
    "a2ui.state_export": async ({ surface_id, include_typed, include_conversation_id, tags }) => {
      const surface = live(surface_id);
      const { typed, origin: _, ...rest } = savedOf(surface_id, surface);
      const told = shownOrigin(surface.origins);
      const origin = told && originInFile(told, include_conversation_id === true);
      const { format, panel_id, title, ...more } = rest;
      const file = {
        format,
        panel_id,
        ...(title == null ? {} : { title }),
        ...(tags == null || tags.length === 0 ? {} : { tags }),
        ...more,
        ...(origin === undefined ? {} : { origin }),
        ...(include_typed === true && typed != null ? { typed } : {}),
      };
      const text = `${JSON.stringify({ ...file, digest: digestOf(file) }, null, 2)}\n`;
      return { surface_id, revision: surface.revision, text };
    },
    "a2ui.state_check": async (input) => {
      const { saved, reason, changed, kept: from } = read(input);
      const answer: StateCheckOutput = {
        drawable: reason === null,
        changed,
        now: saved === null ? [] : nowOf(saved),
        here: saved === null || reason !== null ? [] : placesOf(saved.panel_id),
        ...(reason === null ? {} : { reason }),
        ...(saved === null ? {} : { saved: copy(saved) }),
      };
      if (from?.damaged !== true) return answer;
      return { ...answer, parts: { state: copy(from.saved.state), lost: ["definition"] } };
    },
    "a2ui.surface_restore": async (input) => {
      const { saved, reason, changed, kept: from } = read(input);
      if (saved === null || reason !== null) {
        throw host.refuse("INVALID_ARGUMENT", reason ?? "a2ui_saved_damaged");
      }
      if (typeof input.here !== "string") {
        const surface_id = `restored_${next()}`;
        const revision = host.draw(surface_id, saved, true, wordOf(saved));
        host.setTyped(surface_id, saved.typed ?? {});
        return { surface_id, revision, changed };
      }
      const surface_id = input.here;
      const present = host.surfaces.get(surface_id);
      const gone = host.dismissed.get(surface_id);
      const panelId = present?.panelId ?? gone?.panelId;
      if (panelId === undefined) throw host.refuse("NOT_FOUND", "a2ui_unknown_surface");
      if (panelId !== saved.panel_id) throw host.refuse("INVALID_ARGUMENT", "a2ui_other_panel");
      const before = kept;
      const undo = present === undefined ? null : keep(surface_id, present, "restored_over");
      if (undo !== null && !kept.some(({ id }) => id === undo)) {
        // Nothing takes the place of what was not kept.
        kept = before;
        throw host.refuse("INTERNAL", "storage");
      }
      // What keeper kept by itself is live again; what the person put there stays.
      if (from !== null && from.why !== "saved") kept = kept.filter((one) => one !== from);
      const own = present === undefined ? gone?.own : present.origins.own;
      const origins =
        from === null || present?.restored === true
          ? { ...wordOf(saved), own }
          : putBack(from.origins, own);
      const revision = host.draw(surface_id, saved, false, origins);
      host.setTyped(surface_id, saved.typed ?? {});
      return { surface_id, revision, changed, ...(undo === null ? {} : { undo }) };
    },
    "a2ui.state_keep": async ({ surface_id }) => {
      const surface = live(surface_id);
      const own = () => kept.filter(({ why }) => why === "saved").length;
      const before = own();
      const kept_id = keep(surface_id, surface, "saved");
      host.onKept?.(surface_id);
      const gave_way = before + 1 - own();
      return {
        surface_id,
        kept_id,
        panel_id: surface.panelId,
        kept_at_ms: host.now(),
        ...(gave_way > 0 && { gave_way }),
      };
    },
    "a2ui.kept_list": async ({ panel_id, surface_id }) => {
      const ofSurface =
        typeof surface_id === "string"
          ? (host.surfaces.get(surface_id)?.panelId ??
            host.dismissed.get(surface_id)?.panelId ??
            kept.find((one) => one.surfaceId === surface_id)?.saved.panel_id ??
            null)
          : null;
      const asked = typeof surface_id === "string" ? ofSurface : (panel_id ?? null);
      const every = typeof surface_id !== "string" && typeof panel_id !== "string";
      const rows = kept.filter(({ saved }) => every || saved.panel_id === asked);
      return {
        ...(ofSurface === null ? {} : { panel_id: ofSurface }),
        kept: rows.map(
          ({ id, surfaceId, why, saved, damaged, by }): KeptPanel => ({
            kept_id: id,
            panel_id: saved.panel_id,
            surface_id: surfaceId,
            ...(saved.title == null ? {} : { title: saved.title }),
            why,
            kept_at_ms: saved.saved_at_ms,
            bytes: JSON.stringify(saved).length,
            raw: damaged,
            has_typed: saved.typed != null && by === host.owner(),
            here: damaged || newer(saved) ? [] : placesOf(saved.panel_id),
          }),
        ),
        left: left.map(({ typists: _, ...panel }) => panel),
      };
    },
    "a2ui.kept_remove": async ({ kept_id, surface_id }) => {
      // As `keeper-a2ui`'s `remove`: what somebody else typed is not theirs to delete, though the row is listed.
      const typists =
        kept.find(({ id }) => id === kept_id)?.typists ??
        left.find((panel) => panel.surface_id === surface_id)?.typists ??
        [];
      if (typists.some((one) => one !== host.owner())) {
        throw host.refuse("CONFLICT", "a2ui_typed_owner_changed");
      }
      const before = kept.length + left.length;
      kept = kept.filter(({ id }) => id !== kept_id);
      left = left.filter((panel) => panel.surface_id !== surface_id);
      const removed = before - kept.length - left.length;
      if (removed === 0) throw host.refuse("NOT_FOUND", "a2ui_unknown_kept");
      return { removed };
    },
  };
  return {
    handlers,
    keep,
    forgetNext() {
      forget = true;
    },
    kept: () => kept.map(({ id, surfaceId, why }) => ({ id, surfaceId, why })),
    damage(id) {
      kept = kept.map((one) => (one.id === id ? { ...one, damaged: true } : one));
    },
    leave(panel, typists = []) {
      left = [...left, { ...panel, typists }];
    },
  };
}
