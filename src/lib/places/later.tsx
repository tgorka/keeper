/**
 * A feed, or a module's new action, whose code comes once the map has drawn: a chunk of its own, so
 * what opening the river loads keeps its size (`check:journey-chunks`, which names every one of these
 * and holds it to a line). Until it is there its place says that it is loading, never that it is empty,
 * and where it did not come, that, with a way to try again.
 */
import { type ComponentType, useCallback, useEffect, useState } from "react";
import { useStore } from "zustand";
import type { PlaceAct, PlaceVm } from "@/components/graph-journey/places/contract";
import { logFailure } from "@/lib/failure";
import { giveSettings } from "./module-settings";
import { drawnStore, giveCreate, publishPlace } from "./published";

/** What a place is called and drawn as, whatever it holds; `within`: what it says of some drives until it does. */
export type PlaceSign = Pick<PlaceVm, "id" | "title" | "icon" | "cloth" | "within">;

export const PEOPLE_SIGN = {
  id: "people",
  title: "People",
  icon: "person",
  cloth: "green",
} as const satisfies PlaceSign;

export const COMPANION_SIGN = {
  id: "companion",
  title: "Companion",
  icon: "agent",
  cloth: "jade",
} as const satisfies PlaceSign;

export const PINNED_COMPANION_SIGN = {
  id: "pinned-companion",
  title: "Pinned conversation",
  icon: "pin",
  cloth: "jade",
} as const satisfies PlaceSign;

export const RECORDINGS_SIGN = {
  id: "recordings",
  title: "Recordings",
  icon: "mic",
  cloth: "red",
} as const satisfies PlaceSign;

export const NOTIFICATIONS_SIGN = {
  id: "notifications",
  title: "Notifications",
  icon: "bell",
  cloth: "amber",
} as const satisfies PlaceSign;

export const ACTIVITY_SIGN = {
  id: "activity",
  title: "Activity",
  icon: "pulse",
  cloth: "plum",
} as const satisfies PlaceSign;

export const SYNC_SIGN = {
  id: "sync",
  title: "Sync",
  icon: "sync",
  cloth: "jade",
} as const satisfies PlaceSign;

export const JOBS_SIGN = {
  id: "jobs",
  title: "Jobs",
  icon: "job",
  cloth: "plum",
} as const satisfies PlaceSign;

export const WORKFLOWS_SIGN = {
  id: "workflows",
  title: "Workflows",
  icon: "motion",
  cloth: "plum",
} as const satisfies PlaceSign;

export const DEVICES_SIGN = {
  id: "devices",
  title: "Devices",
  icon: "computer",
  cloth: "blue",
  // Not every drive with its node is the person's own, and which are is known only by its code (D-86).
  within: () => null,
} as const satisfies PlaceSign;

export const TOKENS_SIGN = {
  id: "tokens",
  title: "Tokens",
  icon: "agent",
  cloth: "green",
} as const satisfies PlaceSign;

export const LOGS_SIGN = {
  id: "logs",
  title: "Logs",
  icon: "file",
  cloth: "amber",
  // As the devices: which drives are the person's own is known only by its code (D-94).
  within: () => null,
} as const satisfies PlaceSign;

export const CALENDAR_SIGN = {
  id: "calendar",
  title: "Calendar",
  icon: "clock",
  cloth: "plum",
} as const satisfies PlaceSign;

export const INBOX_SIGN = {
  id: "inbox",
  title: "Inbox",
  icon: "download",
  cloth: "amber",
} as const satisfies PlaceSign;

export const MEDIA_SIGN = {
  id: "media",
  title: "Media",
  icon: "play",
  cloth: "blue",
} as const satisfies PlaceSign;

export const VERSIONS_SIGN = {
  id: "versions",
  title: "Old versions",
  icon: "disk",
  cloth: "green",
} as const satisfies PlaceSign;

export const ROOMS_SIGN = {
  id: "rooms",
  title: "Rooms",
  icon: "mail",
  cloth: "blue",
} as const satisfies PlaceSign;

export const MESSAGES_SIGN = {
  id: "messages",
  title: "Messages",
  icon: "mail",
  cloth: "blue",
} as const satisfies PlaceSign;

export const DRAFTS_SIGN = {
  id: "drafts",
  title: "Drafts",
  icon: "mail",
  cloth: "amber",
} as const satisfies PlaceSign;

export const AGENT_SURFACES_SIGN = {
  id: "agent-surfaces",
  title: "Agent surfaces",
  icon: "agent",
  cloth: "amber",
} as const satisfies PlaceSign;

export const CHANGES_SIGN = {
  id: "changes",
  title: "Changes",
  // Somebody proposes: a tick would say that it is done.
  icon: "pencil",
  cloth: "jade",
} as const satisfies PlaceSign;

export const SETTINGS_SIGN = {
  id: "settings",
  title: "Settings",
  icon: "gear",
  cloth: "green",
} as const satisfies PlaceSign;

export const WINDOWS_SIGN = {
  id: "windows",
  title: "Windows",
  icon: "window",
  cloth: "plum",
} as const satisfies PlaceSign;

const bare = (sign: PlaceSign): Omit<PlaceVm, "reading"> => ({
  ...sign,
  folders: [],
  face: { acts: [], rows: [], links: [], empty: `Loading ${sign.title}.` },
  ties: [],
});

/** The place while nobody knows yet what it holds. */
export const loadingPlace = (sign: PlaceSign): PlaceVm => ({
  ...bare(sign),
  reading: { tone: "quiet", text: "Loading", unknown: "yet" },
});

/** The place whose code did not come. */
export const unloadedPlace = (sign: PlaceSign, again: () => null): PlaceVm => ({
  ...bare(sign),
  reading: { tone: "warn", text: "Not loaded", icon: "warning" },
  face: {
    acts: [{ id: "again", label: "Try again", icon: "sync", run: again }],
    rows: [],
    links: [],
    empty: `${sign.title} could not be loaded.`,
  },
});

/**
 * The feed `load` brings, asked for once the map has drawn and not before. `useWanted` is a hook that
 * says whether this device has the feature at all: until then nothing is asked for and nothing said.
 * It hears what the feed is given, as a module's its nodes: one without any may have nothing to say; and
 * whether the map has drawn, for one that has to ask somebody first. A `quiet` one says nothing while it
 * loads: only its own code knows whether there is anything to say.
 */
export function laterFeed<P extends object = object>(
  sign: PlaceSign,
  load: () => Promise<{ default: ComponentType<P> }>,
  useWanted: (given: P, drawn: boolean) => boolean = () => true,
  quiet = false,
): ComponentType<P> {
  return laterCode(
    sign.id,
    load,
    (now, again) => {
      if (now === null || (quiet && now === "loading")) publishPlace(sign.id, null);
      else
        publishPlace(sign.id, now === "failed" ? unloadedPlace(sign, again) : loadingPlace(sign));
    },
    useWanted,
  );
}

/**
 * What `module` makes new on its node, as {@link laterFeed} brings a feed. Its view may be there long
 * before: until then the act stands on the stone and is off.
 */
export function laterCreate<P extends object = object>(
  module: string,
  act: Pick<PlaceAct, "id" | "label" | "icon">,
  load: () => Promise<{ default: ComponentType<P> }>,
): ComponentType<P> {
  const nothing = () => null;
  return laterCode(`${module}.create`, load, (now, again) => {
    if (now === null) giveCreate(module, null);
    else if (now === "loading") {
      giveCreate(module, {
        act: { ...act, main: true, off: "keeper is still loading this.", run: nothing },
        why: null,
        asks: null,
      });
    } else {
      giveCreate(module, {
        act: { id: act.id, label: "Try again", icon: "sync", main: true, run: again },
        why: `${act.label} could not be loaded.`,
        asks: null,
      });
    }
  });
}

/** The settings of `module`: mounted by the press that opens them, so their code comes with it. */
export function laterSettings<P extends object = object>(
  module: string,
  load: () => Promise<{ default: ComponentType<P> }>,
): ComponentType<P> {
  return laterCode(`${module}.settings`, load, (now) => {
    if (now === "failed") giveSettings(module, "failed");
  });
}

/** Code that comes later, and who is told while it is not there; `null` as it goes with the map. */
export function laterCode<P extends object>(
  id: string,
  load: () => Promise<{ default: ComponentType<P> }>,
  say: (now: "loading" | "failed" | null, again: () => null) => void,
  useWanted: (given: P, drawn: boolean) => boolean = () => true,
): ComponentType<P> {
  // A feed that came once is there at once when the map is opened again; a load
  // already in flight is shared rather than started twice concurrently.
  let held: ComponentType<P> | null = null;
  let pending: Promise<ComponentType<P>> | null = null;
  const once = (): Promise<ComponentType<P>> => {
    if (held !== null) return Promise.resolve(held);
    if (pending === null) {
      pending = load().then(
        (module) => {
          held = module.default;
          pending = null;
          return held;
        },
        (raw: unknown) => {
          pending = null;
          throw raw;
        },
      );
    }
    return pending;
  };
  return function LaterFeed(props: P) {
    const drawn = useStore(drawnStore, (s) => s.drawn);
    const wanted = useWanted(props, drawn);
    const [Feed, setFeed] = useState<ComponentType<P> | null>(() => held);
    const [failed, setFailed] = useState(false);

    const tryAgain = useCallback(() => {
      setFailed(false);
      return null;
    }, []);

    useEffect(() => {
      if (Feed !== null) return;
      if (!wanted) {
        say(null, tryAgain);
        return;
      }
      say(failed ? "failed" : "loading", tryAgain);
      if (failed || !drawn) return;
      let here = true;
      // After the frame the map is in: its first drawing waits for none of this.
      const timer = setTimeout(() => {
        once().then(
          (loaded) => {
            if (here) setFeed(() => loaded);
          },
          (raw: unknown) => {
            logFailure(`places.${id}.load`)(raw);
            if (here) setFailed(true);
          },
        );
      });
      return () => {
        here = false;
        clearTimeout(timer);
      };
    }, [Feed, failed, drawn, wanted, tryAgain]);
    useEffect(() => () => say(null, tryAgain), [tryAgain]);

    return Feed === null ? null : <Feed {...props} />;
  };
}
