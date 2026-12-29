/**
 * The question before a panel's state is saved (D-125): where, who reads it there, what it is called, whether
 * what the person typed goes with it, and whether agents are kept from it.
 *
 * Nothing leaves this device before the press. A drive others read is never proposed; it is chosen, and
 * chosen again when its readers changed, also while the question stood there: the press asks anew. Where no
 * drive takes a panel now, there is nothing to ask: the state is kept on this device and the reason is said.
 *
 * A save of which nobody knows the end is looked for as this opens, and asked about before there is another
 * (`save-open.tsx`). It is sent again by a press alone.
 */
import { type FormEvent, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import { inside } from "@/components/a2ui/panel-origin";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { coreClient } from "@/lib/core";
import { type Owner, ownerNow, principalSettled } from "@/lib/keeperbook/session/principal";
import { oweNode } from "@/lib/stores/a2ui/nodes-owed";
import { panelFollows } from "@/lib/stores/a2ui/panel-nodes";
import { nodesNamed } from "@/lib/stores/a2ui/panel-page";
import {
  askAgain,
  folderOf,
  type OpenSave,
  type SaveEnd,
  saveState,
  whyNotWritten,
} from "@/lib/stores/a2ui/saved-files";
import {
  apart,
  folderName,
  nameSafe,
  PANELS_FOLDER,
  plainLine,
  proposedName,
  shownName,
} from "@/lib/stores/a2ui/saved-names";
import {
  askedAtTheSave,
  askedPlace,
  type DrivePlace,
  originSentence,
  type PlaceQuestion,
  placeKey,
  readersSentence,
  rememberPlace,
  savePlaces,
  type WhyNoDrive,
  whyNoDrive,
} from "@/lib/stores/a2ui/saved-places";
import {
  exported,
  hasTyped,
  KEPT_SENTENCE,
  keepHere,
  logSaved,
  noLongerKept,
  whyNot,
} from "@/lib/stores/a2ui/saved-states";
import {
  followSave,
  keptInstead,
  letSaveBe,
  saveOnItsWay,
  watchSave,
} from "@/lib/stores/a2ui/saves-on-their-way";
import { a2uiApp, a2uiCall } from "@/lib/stores/a2ui-app";
import { cn } from "@/lib/utils";
import { graphSentence, NamedNodes, useNamedNodes } from "./named-nodes";
import { mayArrive, notKnown, onItsWay, SaveOpen } from "./save-open";
import { sayLate } from "./say";
import { filesOf, type PanelStates, rowKey } from "./use-panel-states";

/** The choice of no drive at all. */
const DEVICE = "device";

const LOOKING = "Looking for a place…";
const NOT_KEPT = "keeper could not keep it on this device.";

/** Clears any standing agent save ask once the person has saved to a drive, so a later ask may come again. */
function clearStandingAsk(surfaceId: string): void {
  if (a2uiApp().store.getState().surfaces[surfaceId]?.saveAsk == null) return;
  void a2uiCall("a2ui.save_ask_clear", { surface_id: surfaceId, not_now: false }).catch(
    (error: unknown) => logSaved("a2ui.save_ask_clear", error),
  );
}

/** The agent's suggested saved-state name, cleaned as one plain line inside keeper's quotation guard. */
function cleanAskName(raw: string | null): string | null {
  if (raw === null) return null;
  const line = inside(plainLine(raw, 60));
  if (line === null || nameSafe(line, 60, 224) === "") return null;
  return line;
}

const isSaved = ({ state, place }: Extract<SaveEnd, { kind: "saved" }>): string =>
  `“${apart(state.name)}” is saved on ${place.label}.`;

const SELECT_CLASS =
  "h-9 w-full rounded-md border border-input bg-background px-2 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring";

type Asked =
  | { readonly kind: "looking"; readonly what: string }
  | {
      readonly kind: "ask";
      readonly places: readonly DrivePlace[];
      readonly question: PlaceQuestion;
      /** The drive that was chosen, where the press found it changed. */
      readonly before?: string;
      /** What is known of the save before this one. */
      readonly earlier: string | null;
      /** Snapshot of the panel's components taken when this question was put; frozen while the form stands open. */
      readonly components: unknown;
    }
  /** One that was sent, and nobody knows whether it arrived. */
  | {
      readonly kind: "open";
      readonly open: OpenSave;
      readonly kept: boolean;
      /** Another file has its name there. */
      readonly taken: boolean;
      readonly why: string | null;
    }
  /** No drive takes it, and it could not be kept here either. */
  | { readonly kind: "failed"; readonly why: string };

function questionSentence({ why, none }: PlaceQuestion, before = "The drive"): string {
  switch (why) {
    case "first":
      return "This state goes to no drive before you save.";
    case "kept":
      return "The drive chosen last on this device stands here. You can choose another place.";
    case "readers_changed":
      return "Who reads the drive chosen last on this device has changed. Choose again where this state goes.";
    case "readers_differ":
      return `Who reads ${before} has changed meanwhile. This state was not saved. Choose again where it goes.`;
    case "not_own":
      return `${before} is no longer your own drive. This state was not saved. Choose again where it goes.`;
    case "graph_changed":
      return `Whether ${before} has a graph has changed meanwhile. This state was not saved. Choose again where it goes.`;
    case "gone": {
      const gone = none ? whyNoDrive(none) : `Nothing can be saved to ${before} right now.`;
      return `${gone} This state was not saved. Choose again where it goes.`;
    }
  }
}

export function SaveForm({
  surfaceId,
  title,
  states,
  onCancel,
  onSaved,
}: {
  surfaceId: string;
  title: string;
  states: PanelStates & { reload: () => Promise<PanelStates> };
  onCancel: () => void;
  /** The key of the new state's row, `null` where it has none yet, and what is said of it. */
  onSaved: (key: string | null, text: string) => void;
}) {
  const [asked, setAsked] = useState<Asked>(() => {
    const way = saveOnItsWay(surfaceId);
    const about = way !== null && "open" in way ? way.open : null;
    if (about !== null) return { kind: "looking", what: `Looking for “${apart(about.name)}”…` };
    return { kind: "looking", what: way === null ? LOOKING : "Saving…" };
  });
  const [chosen, setChosen] = useState("");
  const [begun] = useState(() => new Date());
  const [name, setName] = useState(() => proposedName(begun));
  /** Snapshot of the agent's suggested name at form open, frozen so an agent cannot swap it under a click. */
  const [initialAskName] = useState<string | null>(
    () => a2uiApp().store.getState().surfaces[surfaceId]?.saveAsk?.name ?? null,
  );
  const liveAsking = useStore(
    a2uiApp().store,
    ({ surfaces }) => surfaces[surfaceId]?.saveAsk != null,
  );
  const suggestedName = liveAsking ? cleanAskName(initialAskName) : null;
  const [folder, setFolder] = useState(() => shownName(folderName(title)));
  const [withTyped, setWithTyped] = useState(false);
  const [secluded, setSecluded] = useState(false);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  /** Drives looked up while the form is open: folder path and whether its node is archived; `null` if none. */
  const [looked, setLooked] = useState<
    Readonly<Record<string, { readonly path: string; readonly folderArchived: boolean } | null>>
  >({});
  /** Counts the questions, so that each new one gets the focus. */
  const [turn, setTurn] = useState(0);
  const typed = hasTyped(surfaceId);
  const origin = useStore(a2uiApp().store, ({ surfaces }) => surfaces[surfaceId]?.origin ?? null);
  const first = useRef<HTMLSelectElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const nameInput = useRef<HTMLInputElement>(null);
  const caretAtEnd = useRef(false);
  const id = useId();
  const { reload, panelId } = states;

  const alive = useRef(false);
  useLayoutEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  useLayoutEffect(() => {
    if (!caretAtEnd.current) return;
    caretAtEnd.current = false;
    const input = nameInput.current;
    if (input === null) return;
    input.focus();
    const end = name.length;
    input.setSelectionRange(end, end);
  }, [name]);
  const show = (next: Asked, choice = "") => {
    setAsked(next);
    setChosen(choice);
    setTurn((was) => was + 1);
  };

  /**
   * Keeps it here. `why`: a drive was wanted, and this is why it was not to be; the person chose this device
   * where there is none. `earlier` is what is known of the save before.
   */
  const keep = async (why: string | null, earlier: string | null, owner: Owner) => {
    if (!owner.still() || !alive.current) return;
    const { id: kept, withoutTyped, gaveWay } = await keepHere(surfaceId);
    if (!owner.still()) return;
    if (why === null) keptInstead(surfaceId);
    await reload();
    if (!owner.still()) return;
    const text = [
      why,
      `${KEPT_SENTENCE}${withoutTyped ? ", without what you typed last" : ""}.`,
      noLongerKept(gaveWay),
      earlier,
    ]
      .filter((part) => part !== null)
      .join(" ");
    if (alive.current) onSaved(`device:${kept}`, text);
    else sayLate(text);
  };

  const snapshot = () => a2uiApp().store.getState().surfaces[surfaceId]?.components ?? null;

  /** Asks where it goes; where no drive takes it there is no question. */
  const question = async (earlier: string | null, owner: Owner = ownerNow()) => {
    if (!owner.still() || !alive.current) return;
    show({ kind: "looking", what: LOOKING });
    let none: WhyNoDrive;
    if (owner.principal === null) {
      none = principalSettled() ? "not_connected" : "reading";
    } else {
      try {
        const { places, why } = await savePlaces(coreClient());
        if (!owner.still() || !alive.current) return;
        if (why === null) {
          const question = await askedPlace(places);
          if (!owner.still() || !alive.current) return;
          const { place } = question;
          show(
            { kind: "ask", places, question, earlier, components: snapshot() },
            place === null ? "" : placeKey(place),
          );
          return;
        }
        none = why;
      } catch (error: unknown) {
        if (!owner.still() || !alive.current) return;
        logSaved("a2ui.save_places", error);
        none = "unread";
      }
    }
    const why = whyNoDrive(none);
    try {
      await keep(why, earlier, owner);
    } catch (error: unknown) {
      if (!owner.still()) return;
      logSaved("a2ui.state_keep", error);
      const not = `${why} ${whyNot(error, "keeper could not keep this state on this device.")}`;
      if (alive.current) show({ kind: "failed", why: not });
      else sayLate(not);
    }
  };

  const archivedAt = (at: DrivePlace): boolean => {
    const key = placeKey(at);
    if (key in looked) return looked[key]?.folderArchived ?? false;
    return states.drives?.find((one) => placeKey(one.place) === key)?.folderArchived ?? false;
  };

  /** The panel's page and its nodes, once the file is sent: nobody waits for them, and the row says that they follow. */
  const follows = (end: Exclude<SaveEnd, { kind: "unknown" }>, owner: Owner) => {
    if (!owner.still()) return;
    const owesGraph = end.place.hasGraph && !archivedAt(end.place);
    const entry = end.kind === "saved" ? end.state.id : end.entry;
    if (entry !== null && owesGraph) {
      oweNode(entry, end.about, { principal: owner.principal });
    }
    if (end.kind !== "saved" || owner.principal === null) return;
    const { path } = end.state;
    const folder = path.slice(0, path.lastIndexOf("/"));
    const asked = owesGraph ? [end.state.id] : [];
    void panelFollows(coreClient(), end.place, folder, asked, undefined, owner).then(() =>
      owner.still() ? reload() : undefined,
    );
  };

  /** Says what became of a file that was sent. Entry guard protects `onSubmit`'s `"unknown"` branch after a switch. */
  const tell = async (end: SaveEnd, why: string | null, owner: Owner) => {
    if (!owner.still()) return;
    if (end.kind === "unknown") {
      if (alive.current) show({ ...end, kind: "open", kept: false, why });
      else sayLate(notKnown(end.open));
      return;
    }
    follows(end, owner);
    await reload();
    if (!owner.still()) return;
    const text = end.kind === "saved" ? isSaved(end) : onItsWay(end);
    if (alive.current) onSaved(end.kind === "saved" ? rowKey(end.state) : null, text);
    else sayLate(text);
  };

  /** Looks for `open` as the form comes up, and sends nothing: the person pressed for a question. */
  const lookFor = async (open: OpenSave, kept: boolean, owner: Owner) => {
    const end = await askAgain(filesOf(coreClient(), open.place), open, false);
    if (!kept && end.kind !== "unknown") clearStandingAsk(surfaceId);
    if (!owner.still()) return;
    if (end.kind === "unknown") {
      return alive.current ? show({ ...end, kind: "open", kept, why: null }) : undefined;
    }
    if (end.kind !== "saved") return tell(end, null, owner);
    letSaveBe(surfaceId);
    if (kept) follows(end, owner);
    // Where this device was their last word, they are about another state now.
    return kept
      ? alive.current
        ? question(isSaved(end), owner)
        : undefined
      : tell(end, null, owner);
  };

  /** `Send again`: only where the file may still go to its drive; else it is looked for alone. */
  const sendAgain = async (open: OpenSave, kept: boolean) => {
    const owner = ownerNow();
    const { label } = open.place;
    let why: string | null = null;
    try {
      const now = await askedAtTheSave(coreClient(), open.place);
      if (!owner.still()) return;
      if (!("same" in now)) {
        const { why: changed, none } = now.question;
        why =
          changed === "readers_differ"
            ? `Who reads ${label} has changed since, so keeper sent nothing there.`
            : changed === "not_own"
              ? `${label} is no longer your own drive, so keeper sent nothing there.`
              : changed === "graph_changed"
                ? `Whether ${label} has a graph has changed since, so keeper sent nothing there.`
                : `${none ? whyNoDrive(none) : `Nothing can be saved to ${label} right now.`} keeper sent nothing.`;
      }
    } catch (error: unknown) {
      if (!owner.still()) return;
      logSaved("a2ui.save_places", error);
      why = `${whyNoDrive("unread")} keeper sent nothing.`;
    }
    const save = askAgain(filesOf(coreClient(), open.place), open, why === null);
    followSave(surfaceId, save);
    const mine = watchSave(save);
    let end: SaveEnd;
    try {
      end = await save;
    } catch (error: unknown) {
      if (!owner.still()) return;
      logSaved("a2ui.save", error);
      // The drive's last word: nothing of it is on its way.
      letSaveBe(surfaceId);
      const not = `“${apart(open.name)}” was not saved. ${whyNotWritten(error)}`;
      if (alive.current) await question(not, owner);
      else sayLate(not);
      return;
    }
    // Record owed node under whoever initiated Send again before giving up on a principal switch.
    if (end.kind !== "unknown") {
      if (!kept) clearStandingAsk(surfaceId);
      if (end.place.hasGraph && !archivedAt(end.place)) {
        const entry = end.kind === "saved" ? end.state.id : end.entry;
        if (entry !== null) oweNode(entry, end.about, { principal: owner.principal });
      }
    }
    if (!owner.still() || !mine()) return;
    if (end.kind !== "unknown") return tell(end, null, owner);
    if (kept) keptInstead(surfaceId);
    if (alive.current) show({ ...end, kind: "open", kept, why });
    else sayLate(notKnown(open));
  };

  // Once as the form comes up: about the save before it, where that one did not come to its end.
  const began = useRef(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: once, whatever is drawn anew meanwhile
  useEffect(() => {
    if (began.current) return;
    began.current = true;
    const owner = ownerNow();
    void (async () => {
      const way = saveOnItsWay(surfaceId);
      if (way === null) return question(null, owner);
      if ("open" in way) return lookFor(way.open, way.kept, owner);
      const mine = watchSave(way.save);
      const end = await way.save.catch((error: unknown) => {
        // Told already, over the window, by the form that began it.
        logSaved("a2ui.save_before", error);
        return null;
      });
      if (!owner.still() || !mine()) return;
      if (end === null) return alive.current ? question(null, owner) : undefined;
      return tell(end, null, owner);
    })();
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each new question gets the focus once
  useEffect(() => {
    if (asked.kind !== "looking") (first.current ?? heading.current)?.focus();
  }, [turn]);

  const place =
    asked.kind === "ask" ? (asked.places.find((one) => placeKey(one) === chosen) ?? null) : null;
  const group = states.drives?.find((one) => place && placeKey(one.place) === chosen);
  const lookedHere = chosen in looked ? looked[chosen] : undefined;
  const known = (lookedHere !== undefined ? lookedHere?.path : group?.folder) ?? null;
  const folderArchived = place !== null && archivedAt(place);
  const graphPlace = place !== null && !folderArchived ? place : null;
  const named = useNamedNodes(asked.kind === "ask" ? asked.components : null, graphPlace);
  const toLook =
    place !== null &&
    states.drives !== null &&
    !(chosen in looked) &&
    (!group || (group.folder !== null && place.hasGraph));
  // A drive this device did not save to yet may hold a folder of this panel all the same, and a known folder's
  // node may have been archived since the list was last read.
  // biome-ignore lint/correctness/useExhaustiveDependencies: once for each drive that is chosen
  useEffect(() => {
    if (!toLook || place === null || panelId === null) return;
    let live = true;
    folderOf(filesOf(coreClient(), place), place, panelId, title).then(
      (found) => {
        if (live) {
          setLooked((was) => ({
            ...was,
            [chosen]:
              found === null ? null : { path: found.path, folderArchived: found.folderArchived },
          }));
        }
      },
      (error: unknown) => {
        // The save looks again, and does not go on where that fails.
        logSaved("a2ui.saved_files", error);
        if (live) {
          setLooked((was) => ({
            ...was,
            [chosen]:
              group === undefined || group.folder === null
                ? null
                : { path: group.folder, folderArchived: group.folderArchived },
          }));
        }
      },
    );
    return () => {
      live = false;
    };
  }, [toLook, chosen, panelId]);
  const changed = <T,>(set: (value: T) => void) => {
    return (value: T) => {
      set(value);
      setFailed(null);
    };
  };

  /** Saves to `to`; `null` where it is not what the person was shown any more, and nothing was sent. */
  const onDrive = async (
    to: DrivePlace,
    { places: shown, earlier }: Extract<Asked, { kind: "ask" }>,
    owner: Owner,
  ): Promise<SaveEnd | null> => {
    if (owner.principal === null || !owner.still()) return null;
    const at = new Date();
    const { text } = await exported(surfaceId, {
      place: to,
      typed: typed && withTyped,
      secluded,
    });
    if (!owner.still()) return null;
    const now = await askedAtTheSave(coreClient(), to);
    if (!owner.still()) return null;
    if (!("same" in now)) {
      const { places, question } = now;
      if (!alive.current) {
        sayLate(questionSentence(question, to.label));
        return null;
      }
      // With no drive left, the ones there were stay to be chosen: a press asks again.
      const asks = places.length > 0 ? places : shown;
      show({
        kind: "ask",
        places: asks,
        question,
        before: to.label,
        earlier,
        components: snapshot(),
      });
      return null;
    }
    const parsed = JSON.parse(text) as { panel_id: string; components?: unknown };
    const inFile = new Set(nodesNamed(parsed.components, now.same.domain));
    const save = await saveState(filesOf(coreClient(), now.same), {
      place: now.same,
      // Which panel it is, its own text says.
      panelId: panelId ?? parsed.panel_id,
      folder: known !== null ? { path: known } : { wanted: folder },
      name,
      at,
      text,
      about: named.map((one) => one.id).filter((nodeId) => inFile.has(nodeId)),
    });
    // Record owed node under whoever initiated the save before remembering the place.
    if (save.kind !== "unknown") {
      clearStandingAsk(surfaceId);
      if (now.same.hasGraph && !archivedAt(now.same)) {
        const entry = save.kind === "saved" ? save.state.id : save.entry;
        if (entry !== null) oweNode(entry, save.about, { principal: owner.principal });
      }
    }
    if (!owner.still()) return save;
    // It was sent: what fails from here on is no failure of the save.
    await rememberPlace(now.same).catch((error: unknown) => logSaved("a2ui.save_place", error));
    return save;
  };
  const onSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (saving || chosen === "" || asked.kind !== "ask") return;
    const owner = ownerNow();
    setSaving(true);
    setFailed(null);
    try {
      if (chosen === DEVICE) await keep(null, asked.earlier, owner);
      else if (place !== null) {
        const save = onDrive(place, asked, owner);
        followSave(surfaceId, save);
        const mine = watchSave(save);
        const end = await save;
        if (end !== null && mine()) await tell(end, null, owner);
      }
    } catch (error: unknown) {
      if (!owner.still()) return;
      logSaved("a2ui.save", error);
      const here = chosen === DEVICE ? NOT_KEPT : whyNotWritten(error);
      const not = `This state was not saved. ${whyNot(error, here)}`;
      if (alive.current) setFailed(not);
      else sayLate(not);
    } finally {
      setSaving(false);
    }
  };
  /** `Keep on this device`, where a drive did not take it or did not say. */
  const keepInstead = async (earlier: string | null) => {
    const owner = ownerNow();
    setSaving(true);
    setFailed(null);
    try {
      await keep(null, earlier, owner);
    } catch (error: unknown) {
      if (!owner.still()) return;
      logSaved("a2ui.state_keep", error);
      const not = `This state was not saved. ${whyNot(error, NOT_KEPT)}`;
      if (alive.current) setFailed(not);
      else sayLate(not);
    } finally {
      setSaving(false);
    }
  };

  if (asked.kind === "open") {
    return (
      <SaveOpen
        open={asked.open}
        kept={asked.kept}
        taken={asked.taken}
        why={asked.why}
        failed={failed}
        busy={saving}
        heading={heading}
        onSend={() => {
          setSaving(true);
          setFailed(null);
          void sendAgain(asked.open, asked.kept).finally(() => setSaving(false));
        }}
        onKeep={() => void keepInstead(mayArrive(asked.open))}
        onAnother={() => void question(mayArrive(asked.open))}
        onLetBe={() => {
          letSaveBe(surfaceId);
          void question(mayArrive(asked.open));
        }}
      />
    );
  }
  if (asked.kind !== "ask") {
    return (
      <div className="flex flex-col gap-3 p-3">
        <h3 ref={heading} tabIndex={-1} className="text-title outline-none">
          Save this state
        </h3>
        {asked.kind === "looking" ? (
          <p role="status" className="text-sm text-muted-foreground">
            {asked.what}
          </p>
        ) : (
          <p role="alert" className="text-sm">
            {asked.why}
          </p>
        )}
        <div>
          <Button type="button" variant="outline" size="sm" onClick={onCancel}>
            {asked.kind === "looking" ? "Cancel" : "Close"}
          </Button>
        </div>
      </div>
    );
  }
  const { places, question: asks, before, earlier } = asked;
  const anew = ["gone", "readers_differ", "not_own", "graph_changed"].includes(asks.why);
  const drawnBy = place === null ? null : originSentence(origin, place);
  const placeDescribedBy = [
    `${id}-question`,
    earlier !== null ? `${id}-earlier` : null,
    `${id}-readers`,
    drawnBy !== null ? `${id}-origin` : null,
    place !== null ? `${id}-graph` : null,
    named.length > 0 ? `${id}-nodes` : null,
  ]
    .filter((part): part is string => part !== null)
    .join(" ");
  return (
    <form
      className="flex min-h-0 flex-1 flex-col"
      aria-labelledby={`${id}-heading`}
      onSubmit={(event) => void onSubmit(event)}
    >
      <div className="flex min-h-0 flex-1 flex-col gap-3.5 overflow-y-auto p-3">
        <div className="flex flex-col gap-1">
          <h3 id={`${id}-heading`} className="text-title">
            Where should keeper save this state?
          </h3>
          <p
            key={anew ? turn : "asked"}
            id={`${id}-question`}
            role={anew ? "alert" : undefined}
            className={cn("text-sm", anew ? "font-medium" : "text-muted-foreground")}
          >
            {questionSentence(asks, before)}
          </p>
          {earlier !== null && (
            <p id={`${id}-earlier`} className="min-w-0 break-words text-sm text-muted-foreground">
              {earlier}
            </p>
          )}
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor={`${id}-place`}>Place</Label>
          <select
            ref={first}
            id={`${id}-place`}
            className={SELECT_CLASS}
            value={chosen}
            aria-describedby={placeDescribedBy}
            onChange={(event) => changed(setChosen)(event.target.value)}
          >
            {chosen === "" && (
              <option value="" disabled>
                Choose a place
              </option>
            )}
            {places.map((one) => (
              <option key={placeKey(one)} value={placeKey(one)}>
                {one.label}
              </option>
            ))}
            <option value={DEVICE}>This device only</option>
          </select>
          <div aria-live="polite" className="flex flex-col gap-1 text-sm text-muted-foreground">
            <p id={`${id}-readers`}>
              {place !== null
                ? readersSentence(place, secluded)
                : chosen === DEVICE
                  ? `It stays on this device alone, for up to 30 days${typed ? ", with what you typed" : ""}.`
                  : "keeper chooses no drive for you here."}
            </p>
            {drawnBy !== null && <p id={`${id}-origin`}>{drawnBy}</p>}
            {place !== null && (
              <p id={`${id}-graph`}>
                {graphSentence({ ...place, hasGraph: place.hasGraph && !folderArchived })}
              </p>
            )}
            <NamedNodes id={`${id}-nodes`} nodes={named} />
          </div>
        </div>
        {place !== null && (
          <>
            {known ? (
              <p className="min-w-0 break-words text-sm text-muted-foreground">
                In the folder <bdi className="font-mono text-xs text-foreground">{known}</bdi>.
              </p>
            ) : (
              <div className="flex flex-col gap-1.5">
                <Label htmlFor={`${id}-folder`}>Folder of this panel</Label>
                <Input
                  id={`${id}-folder`}
                  value={folder}
                  maxLength={80}
                  aria-describedby={`${id}-path`}
                  onChange={(event) => changed(setFolder)(event.target.value)}
                />
                <p
                  id={`${id}-path`}
                  className="min-w-0 break-all font-mono text-xs text-muted-foreground"
                >
                  {PANELS_FOLDER}/{folderName(folder)}
                </p>
              </div>
            )}
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${id}-name`}>State name</Label>
              <Input
                ref={nameInput}
                id={`${id}-name`}
                value={name}
                maxLength={60}
                onFocus={(event) => {
                  if (!caretAtEnd.current) event.target.select();
                }}
                onChange={(event) => changed(setName)(event.target.value)}
              />
              {suggestedName !== null && (
                <div className="flex flex-wrap items-center gap-2 text-meta text-muted-foreground">
                  <span className="min-w-0 overflow-hidden break-words">
                    The agent suggests “<bdi className="font-normal italic">{suggestedName}</bdi>”.
                  </span>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={saving || name === suggestedName}
                    onClick={() => {
                      caretAtEnd.current = true;
                      // Move focus off `Use this name` before React disables it on commit so Chromium/WebKit never blur to body.
                      nameInput.current?.focus();
                      changed(setName)(suggestedName);
                    }}
                  >
                    Use this name
                  </Button>
                </div>
              )}
            </div>
            {typed && (
              <div className="flex items-center gap-2">
                <Checkbox
                  id={`${id}-typed`}
                  checked={withTyped}
                  onCheckedChange={(on) => changed(setWithTyped)(on === true)}
                />
                <Label htmlFor={`${id}-typed`} className="cursor-pointer font-normal">
                  Include what I typed
                </Label>
              </div>
            )}
            <div className="flex items-start gap-2">
              <Checkbox
                id={`${id}-secluded`}
                className="mt-0.5"
                checked={secluded}
                aria-describedby={`${id}-mark`}
                onCheckedChange={(on) => changed(setSecluded)(on === true)}
              />
              <div className="flex min-w-0 flex-col gap-0.5">
                <Label htmlFor={`${id}-secluded`} className="cursor-pointer font-normal">
                  Keep from agents
                </Label>
                <p id={`${id}-mark`} className="text-meta text-muted-foreground">
                  Tags the file “private”. The file never changes, so the tag stays.
                </p>
              </div>
            </div>
          </>
        )}
      </div>
      <footer className="flex shrink-0 flex-col gap-2 border-t border-border p-3">
        {failed !== null && (
          <div role="alert" className="flex flex-wrap items-center gap-2 text-sm">
            <span className="min-w-0 flex-1 font-medium text-destructive">{failed}</span>
            {chosen !== DEVICE && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={saving}
                onClick={() => void keepInstead(earlier)}
              >
                Keep on this device
              </Button>
            )}
          </div>
        )}
        <div className="flex justify-end gap-2">
          <Button type="button" variant="outline" disabled={saving} onClick={onCancel}>
            Cancel
          </Button>
          <Button
            type="submit"
            disabled={saving || chosen === "" || (place !== null && name.trim() === "")}
            aria-busy={saving}
          >
            Save state
          </Button>
        </div>
      </footer>
    </form>
  );
}
