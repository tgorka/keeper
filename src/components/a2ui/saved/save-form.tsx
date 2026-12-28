/**
 * The question before a panel's state is saved (D-125): where, who reads it there, what it is called, whether
 * what the person typed goes with it, and whether agents are kept from it.
 *
 * Nothing leaves this device before the press. A drive others read is never proposed; it is chosen, and
 * chosen again when its readers changed. Where no drive takes a panel now, there is nothing to ask: the state
 * is kept on this device and the reason is said.
 */
import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { coreClient } from "@/lib/core";
import { driveSentence, saveState } from "@/lib/stores/a2ui/saved-files";
import { folderName, PANELS_FOLDER, proposedName, shownName } from "@/lib/stores/a2ui/saved-names";
import {
  askedPlace,
  type DrivePlace,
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
  whyNot,
} from "@/lib/stores/a2ui/saved-states";
import { filesOf, type PanelStates, rowKey } from "./use-panel-states";

/** The choice of no drive at all. */
const DEVICE = "device";

const SELECT_CLASS =
  "h-9 w-full rounded-md border border-input bg-background px-2 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring";

type Asked =
  | { readonly kind: "looking" }
  | {
      readonly kind: "ask";
      readonly places: readonly DrivePlace[];
      readonly question: PlaceQuestion;
    }
  /** No drive takes it, and it could not be kept here either. */
  | { readonly kind: "failed"; readonly why: string };

const QUESTION: Record<PlaceQuestion["why"], string> = {
  first: "Until you save, the panel stays on this device.",
  readers_changed:
    "Who reads the drive you saved to last has changed. Choose again where this state goes.",
  kept: "It goes where you saved the last one, unless you choose another place.",
};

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
  /** The key of the new state's row, and what is said of it. */
  onSaved: (key: string, text: string) => void;
}) {
  const [asked, setAsked] = useState<Asked>({ kind: "looking" });
  const [chosen, setChosen] = useState("");
  const [begun] = useState(() => new Date());
  const [name, setName] = useState(() => proposedName(begun));
  const [folder, setFolder] = useState(() => shownName(folderName(title)));
  const [withTyped, setWithTyped] = useState(false);
  const [secluded, setSecluded] = useState(false);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const typed = hasTyped(surfaceId);
  const first = useRef<HTMLSelectElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const id = useId();
  const reload = states.reload;

  /** Keeps it here, and says `why` where a drive was wanted. */
  const keep = async (why: string | null) => {
    const { id: kept, withoutTyped } = await keepHere(surfaceId);
    await reload();
    const text = [why, `${KEPT_SENTENCE}${withoutTyped ? ", without what you typed" : ""}.`].filter(
      (part) => part !== null,
    );
    onSaved(`device:${kept}`, text.join(" "));
  };

  // Asked once as the form comes up; where no drive takes it there is no question.
  const began = useRef(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: once, whatever is drawn anew meanwhile
  useEffect(() => {
    if (began.current) return;
    began.current = true;
    void (async () => {
      let none: WhyNoDrive;
      try {
        const { places, why } = await savePlaces(coreClient());
        if (why === null) {
          const question = await askedPlace(places);
          setChosen(question.place === null ? "" : placeKey(question.place));
          setAsked({ kind: "ask", places, question });
          return;
        }
        none = why;
      } catch (error: unknown) {
        logSaved("a2ui.save_places", error);
        none = "unread";
      }
      const why = whyNoDrive(none);
      try {
        await keep(why);
      } catch (error: unknown) {
        logSaved("a2ui.state_keep", error);
        const not = whyNot(error, "keeper could not keep this state on this device.");
        setAsked({ kind: "failed", why: `${why} ${not}` });
      }
    })();
  }, []);
  const kind = asked.kind;
  useEffect(() => {
    if (kind !== "looking") (first.current ?? heading.current)?.focus();
  }, [kind]);

  const place =
    asked.kind === "ask" ? (asked.places.find((one) => placeKey(one) === chosen) ?? null) : null;
  const known = states.drives?.find((group) => place && placeKey(group.place) === chosen)?.folder;
  const changed = <T,>(set: (value: T) => void) => {
    return (value: T) => {
      set(value);
      setFailed(null);
      pending.current = null;
    };
  };

  /** The text of this very save: a second try writes the same one, so a lost answer makes no second file. */
  const pending = useRef<{ text: string; at: Date } | null>(null);
  const onDrive = async (to: DrivePlace) => {
    pending.current ??= {
      at: new Date(),
      text: (await exported(surfaceId, { typed: typed && withTyped, secluded })).text,
    };
    const { text, at } = pending.current;
    // Which panel it is, its own text says.
    const panelId = states.panelId ?? (JSON.parse(text) as { panel_id: string }).panel_id;
    const saved = await saveState(filesOf(coreClient(), to), {
      place: to,
      panelId,
      folder: known ? { path: known } : { wanted: folder },
      name,
      at,
      text,
    });
    pending.current = null;
    await rememberPlace(to);
    await reload();
    const what = `“${saved.state.name}”`;
    onSaved(
      rowKey(saved.state),
      saved.there
        ? `${what} is saved on ${to.label}.`
        : saved.proposed
          ? `${what} waits for a yes on ${to.label}.`
          : `${what} goes to ${to.label} as soon as keeper reaches it.`,
    );
  };
  const onSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (saving || chosen === "") return;
    setSaving(true);
    setFailed(null);
    try {
      if (chosen === DEVICE) await keep(null);
      else if (place !== null) await onDrive(place);
    } catch (error: unknown) {
      logSaved("a2ui.save", error);
      const here = chosen === DEVICE ? "keeper could not keep this state." : driveSentence(error);
      setFailed(whyNot(error, here));
    } finally {
      setSaving(false);
    }
  };

  if (asked.kind !== "ask") {
    return (
      <div className="flex flex-col gap-3 p-3">
        <h3 ref={heading} tabIndex={-1} className="text-title outline-none">
          Save this state
        </h3>
        {asked.kind === "looking" ? (
          <p role="status" className="text-sm text-muted-foreground">
            Looking for a place…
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
  const { places, question } = asked;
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
          <p id={`${id}-question`} className="text-sm text-muted-foreground">
            {QUESTION[question.why]}
          </p>
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor={`${id}-place`}>Place</Label>
          <select
            ref={first}
            id={`${id}-place`}
            className={SELECT_CLASS}
            value={chosen}
            aria-describedby={`${id}-question ${id}-readers`}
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
          <p id={`${id}-readers`} aria-live="polite" className="text-sm text-muted-foreground">
            {place !== null
              ? readersSentence(place)
              : chosen === DEVICE
                ? "Nobody else can read it. It stays for 30 days, with what you typed."
                : "Drives that other people read are never chosen for you."}
          </p>
        </div>
        {place !== null && (
          <>
            {known ? (
              <p className="min-w-0 break-words text-sm text-muted-foreground">
                In the folder <span className="font-mono text-xs text-foreground">{known}</span>.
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
                id={`${id}-name`}
                value={name}
                maxLength={60}
                onFocus={(event) => event.target.select()}
                onChange={(event) => changed(setName)(event.target.value)}
              />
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
                onClick={() => {
                  setSaving(true);
                  void keep(null)
                    .catch((error: unknown) => {
                      logSaved("a2ui.state_keep", error);
                      setFailed(whyNot(error, "keeper could not keep this state."));
                    })
                    .finally(() => setSaving(false));
                }}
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
