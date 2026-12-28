/**
 * What the unfolded search finds of keeper itself (all-in-river E04-REQ-01, E04-REQ-06): the places of the one list by their names,
 * under `Places`, and behind `>` the palette's commands. The shell brings it (`JourneyCommandsShell.own`), for both ask keeper's own
 * stores: the page of the web carries none of it.
 *
 * What it draws with is handed in, for what the map and this both imported would leave the map's first chunk for one of its own.
 *
 * A row of `Places` leads where it does in the list. A command is found, offered and run as in the palette, by the same code.
 */
import {
  type ComponentType,
  type KeyboardEvent,
  type RefObject,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { offeredActions } from "@/lib/action-views";
import { iconFor } from "@/lib/contributions/icons";
import { logFailure } from "@/lib/failure";
import { type PaletteActionVm, paletteQuery } from "@/lib/ipc/client";
import { type ListedPlace, nameOf } from "@/lib/places/all-places";
import { useAllPlaces } from "@/lib/places/all-places-here";
import { folded } from "@/lib/places/command-name";
import { goThere } from "@/lib/places/go-there";
import { shownActionShortcut, useRiverFlagsOwnNumberChords } from "@/lib/room/river-state";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { roomsStore } from "@/lib/stores/rooms";
import type { PlaceIcon, PlaceVm } from "../places/contract";
import type { CommandMenuView } from "./command-menu";

export interface OwnInBarProps {
  /** What is in the field. */
  text: string;
  places: ReadonlyMap<string, PlaceVm>;
  /** Hears a key of the field first; whether it was one for what stands here. */
  keys: RefObject<((event: KeyboardEvent<HTMLInputElement>) => boolean) | null>;
  field(): HTMLInputElement | null;
  /** The bar is folded and empty again, and the focus is where it was before it was asked for. */
  onDone(): void;
  /** Down, past what stands here. */
  onAnswer(): void;
  /** Runs a command of the palette, by its id, as the palette does. */
  onCommand(id: string): void;
  Glyph: ComponentType<{ icon: PlaceIcon; className?: string }>;
  /** What draws the bar's own commands draws these. */
  Menu: ComponentType<{ commands: CommandMenuView }>;
}

export function OwnInBar(props: OwnInBarProps) {
  return props.text.trimStart().startsWith(">") ? <Commands {...props} /> : <Found {...props} />;
}

/** A keystroke waits this long for the next one, as in the palette. */
const DEBOUNCE_MS = 120;

function Commands({ text, keys, onDone, onCommand, Menu }: OwnInBarProps) {
  const needle = text.trim().slice(1).trim();
  const hidden = useHiddenViews();
  const flagsOwnChords = useRiverFlagsOwnNumberChords();
  const [found, setFound] = useState<{ of: string; actions: PaletteActionVm[] } | null>(null);
  const [highlight, setHighlight] = useState(0);
  useEffect(() => {
    let live = true;
    const asked = setTimeout(() => {
      paletteQuery(needle, "action", roomsStore.getState().selected !== null)
        .catch((raw: unknown) => {
          logFailure("journey.barCommands")(raw);
          return { actions: [] };
        })
        .then(({ actions }) => {
          if (!live) return;
          setFound({ of: needle, actions });
          setHighlight(0);
        });
    }, DEBOUNCE_MS);
    return () => {
      live = false;
      clearTimeout(asked);
    };
  }, [needle]);
  const actions = useMemo(() => offeredActions(found?.actions ?? [], hidden), [found, hidden]);
  const run = (id: string) => {
    onDone();
    onCommand(id);
  };
  /** Enter before the answer has come waits for it: what is marked is not what they wrote. */
  const waits = useRef(false);
  const answered = found?.of === needle;
  keys.current = (event) => {
    const { key } = event;
    if (key === "ArrowDown" || key === "ArrowUp") {
      const step = key === "ArrowDown" ? 1 : -1;
      const { length } = actions;
      if (length > 0) setHighlight((at) => (at + step + length) % length);
    } else if (key === "Enter" && !event.shiftKey) {
      if (!answered) waits.current = true;
      else if (actions[highlight] !== undefined) run(actions[highlight].id);
    } else return false;
    event.preventDefault();
    event.stopPropagation();
    return true;
  };
  useEffect(() => {
    if (!answered || !waits.current) return;
    waits.current = false;
    if (actions[0] !== undefined) run(actions[0].id);
  });
  useEffect(
    () => () => {
      keys.current = null;
    },
    [keys],
  );
  return (
    <Menu
      commands={{
        open: true,
        suggestions: actions.map(({ id, title, shortcut }) => ({
          id,
          label: title,
          hint: shownActionShortcut(id, shortcut, flagsOwnChords) ?? "",
          insert: "",
          complete: true,
        })),
        highlight,
        message:
          found !== null && actions.length === 0
            ? { tone: "hint", text: "No command is called that." }
            : null,
        accept: ({ id }) => run(id),
      }}
    />
  );
}

/** More would stand before what is found in the drives. */
const PLACES_FOUND = 4;

/** The places each of whose words begins as one of theirs; also by the name a thing's stone has beside its view's. */
export function placesFound(text: string, rows: readonly ListedPlace[]): ListedPlace[] {
  const words = folded(text).split(/\s+/).filter(Boolean);
  if (words.length === 0) return [];
  return rows
    .filter(({ title, stone }) => {
      const names = folded(`${title} ${stone ?? ""}`).split(/[\s-]+/);
      return words.every((word) => names.some((name) => name.startsWith(word)));
    })
    .slice(0, PLACES_FOUND);
}

function Found({ text, places, keys, field, onDone, onAnswer, Glyph }: OwnInBarProps) {
  const heading = useId();
  const all = useMemo(() => [...places.values()], [places]);
  const rows = placesFound(text, useAllPlaces(all));
  const list = useRef<HTMLUListElement>(null);
  const at = (index: number) =>
    list.current?.querySelectorAll<HTMLElement>("button")[index]?.focus();
  keys.current = (event) => {
    if (event.key !== "ArrowDown" || rows.length === 0) return false;
    event.preventDefault();
    event.stopPropagation();
    at(0);
    return true;
  };
  useEffect(
    () => () => {
      keys.current = null;
    },
    [keys],
  );
  if (rows.length === 0) return null;
  // One low line: what is found in the drives stands right under it.
  return (
    <section aria-labelledby={heading} className="journey-places-found">
      <h3 id={heading}>Places</h3>
      <ul ref={list}>
        {rows.map((row, index) => {
          const { key, title, icon, said } = row;
          const Icon = "view" in icon ? iconFor(icon.view) : null;
          return (
            <li key={key}>
              <button
                type="button"
                aria-label={nameOf(row)}
                title={nameOf(row)}
                onClick={(event) => {
                  onDone();
                  goThere(row, event.shiftKey);
                }}
                onKeyDown={(event) => {
                  const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
                  if (step !== undefined) at(Math.min(Math.max(index + step, 0), rows.length - 1));
                  else if (event.key === "ArrowUp") field()?.focus();
                  else if (event.key === "ArrowDown") onAnswer();
                  else {
                    // Escape is the bar's, and a letter the map has a use for is not meant.
                    if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey)
                      event.stopPropagation();
                    return;
                  }
                  event.preventDefault();
                  event.stopPropagation();
                }}
              >
                {Icon !== null ? (
                  <Icon aria-hidden />
                ) : (
                  "place" in icon && <Glyph icon={icon.place} />
                )}
                {title}
                {said?.tone === "warn" && <Glyph icon="warning" className="journey-places-warn" />}
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
