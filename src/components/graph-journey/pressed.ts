/**
 * What only a press opens is loaded by that press (RJ/AD-13; `check:journey-chunks`): a feature's
 * stone, the inspector, the dialog that creates, renames and deletes, the note about a relationship,
 * a menu, the stone a search is answered on, what groups a topic's list, what makes a topic, which
 * variants a file has, what unfolds an overview, and what opens a web page or another thing outside keeper. Nobody who only walks the river waits for them, and nothing loads them ahead of
 * the press.
 *
 * Not `React.lazy`: what opens such a part has the rest of the view to answer to. The view renders
 * again when the part has come, so its effects can place the focus in it and the map can see how much
 * the inspector covers; and while it is on its way it can be taken back.
 */
import { type ComponentType, useEffect, useRef, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import { ASK_HANDOFF_NAME } from "./ask-gate";
import { heard, pressedNow } from "./heard";
import { isTyping } from "./layout";
import type { Opened } from "./places/contract";
import type { JourneyShell, NodeOpenProps } from "./shell-port";

/** A part of the view in a chunk of its own, loaded once and kept for as long as the window is open. */
export interface PressedPart<T> {
  /** The part, or `null` until it was loaded. */
  get(): T | null;
  subscribe(changed: () => void): () => void;
  /** Loads it, once however often it is asked. Rejects when it did not come; then it may be asked again. */
  load(): Promise<void>;
  /** What it is called in the sentence that says it did not come. */
  name: string;
  /** When true, failures log only a fixed allowlisted error code (never raw import errors or paths). */
  readonly codeOnly?: boolean;
}

export function pressedPart<T>(
  name: string,
  ask: () => Promise<T>,
  options?: { codeOnly?: boolean },
): PressedPart<T> {
  let part: T | null = null;
  let coming: Promise<void> | null = null;
  const heard = new Set<() => void>();
  return {
    name,
    ...(options?.codeOnly ? { codeOnly: true } : {}),
    get: () => part,
    subscribe(changed) {
      heard.add(changed);
      return () => heard.delete(changed);
    },
    load() {
      if (part !== null) return Promise.resolve();
      coming ??= ask()
        .then((came) => {
          part = came;
          for (const one of heard) one();
        })
        .finally(() => {
          coming = null;
        });
      return coming;
    },
  };
}

export const CONNECTIONS = pressedPart("the connections", () =>
  import("./connections").then((module) => module.Connections),
);

export const WATER_INSPECTOR = pressedPart("the inspector", () =>
  import("./water-inspector").then((module) => module.WaterInspector),
);
/** The same of what is saved and is no node: a kept search, a feature (MW/AD-3). */
export const SAVED_INSPECTOR = pressedPart("the inspector", () =>
  import("./places/saved-inspector").then((module) => module.SavedInspector),
);
export const ACTION_DIALOG = pressedPart("the dialog", () =>
  import("./journey-action-dialog").then((module) => module.JourneyActionDialog),
);
export const LEAVE_OUT = pressedPart("this dialog", () =>
  import("./leave-out-dialog").then((module) => module.LeaveOutDialog),
);
export const RULES_DIALOG = pressedPart("this dialog", () =>
  import("./rules-dialog").then((module) => module.RulesDialog),
);
export const BUNDLE_DIALOG = pressedPart("this dialog", () =>
  import("./bundle-dialog").then((module) => module.BundleDialog),
);
export const PROMOTE_DIALOG = pressedPart("the promotion panel", () =>
  import("./promote-dialog").then((module) => module.PromoteDialog),
);
export const CONVERSATION_CHAT_DIALOG = pressedPart("the conversation", () =>
  import("./conversation-chat-dialog").then((module) => module.ConversationChatDialog),
);
export const NODE_COMPANION_ENTRIES = pressedPart("conversation actions", () =>
  import("./node-companion-entries").then((module) => module.nodeCompanionEntries),
);
export const ASK_HANDOFF = pressedPart(ASK_HANDOFF_NAME, () => import("./ask-handoff"), {
  codeOnly: true,
});
/** The frame of an open file, in either of its rooms (D-115). */
export const OPEN_FILE = pressedPart("this file", () =>
  import("./open-file/open-file").then((module) => module.OpenFile),
);
/** What opens a file that was made this moment, once the map has it. */
export const OPEN_MADE = pressedPart("this file", () =>
  import("./open-file/open-made").then((module) => module.openMade),
);
/** What opens a file the map has no node for, over its folder's stone or the one they stand on. */
export const FOLLOW_FILE = pressedPart("this file", () =>
  import("./open-file/follow-file").then((module) => module.followFile),
);
export const RELATION_NOTE = pressedPart("the note on this relationship", () =>
  import("./places/relation").then((module) => module.RelationNote),
);
export const FOLDER_TEXTS_PANEL = pressedPart("the proposed texts", () =>
  import("./folder-texts-panel").then((module) => module.FolderTextsPanel),
);
export const REPLACE_FLAG = pressedPart("the flags", () =>
  import("./places/replace-flag").then((module) => module.ReplaceFlag),
);

/** A feature's own stone, its neighbours on the bank, and its strip on its folder's stone. */
export const FEATURE_STONE = pressedPart("this feature", () => import("./places/place-stone"));

/** The menu of whatever on the map was pressed for one. */
export const RIVER_MENU = pressedPart("the menu", () =>
  import("./map-menu").then((module) => module.MapMenu),
);

/** What Back and Forward unfold into, and the kept history: it comes by itself, once the map stands. */
export const WAYS_BACK = pressedPart("the lists", () => import("./places/ways-back"));

/** The stone a search is answered on, and what can be done there: the first question loads it. */
export const SEARCH_ANSWER = pressedPart("the answer", () => import("./search-stone"));

/** The chips a stone is filtered with: its magnifier loads them. */
export const FACE_FILTER = pressedPart("the filters", () => import("./face-filter"));

/** A topic's list by module: the first topic somebody goes to loads it. */
export const TOPIC_LIST = pressedPart("this topic's groups", () =>
  import("./topic-list").then((module) => module.TopicList),
);

/** What a menu says of topics, and what those acts ask (D-71). */
export const TOPIC_ENTRIES = pressedPart("the topics", () =>
  import("./topic-entries").then((module) => module.topicEntries),
);
/** What a menu says of a file's variants, and which there are (D-90). */
export const VARIANT_ENTRIES = pressedPart("the variants", () => import("./variant-entries"));
export const TOPIC_DIALOG = pressedPart("this dialog", () =>
  import("./topic-dialog").then((module) => module.TopicDialog),
);

/** An opened stone's overview, with what unfolds it: the first stone that has one loads it. */
export const STONE_OVERVIEW = pressedPart("the whole overview", () =>
  import("./stone-overview").then((module) => module.StoneOverview),
);

/** What opens what a node stands for outside keeper, by its locator's kind (D-83). */
export const SOURCE_OPENER = pressedPart("it", () =>
  import("@/lib/sources/open-source").then((module) => module.openSource),
);

/** What opens `opened`, as keeper's shell brings it for its module (D-77). */
export const openerOf = (
  shell: JourneyShell | undefined,
  opened: Opened | null,
): PressedPart<ComponentType<NodeOpenProps>> =>
  pressedPart(`“${opened?.title ?? ""}”`, async () => {
    if (shell?.nodeOpen === undefined || opened === null) throw new Error("nothing opens it here");
    return shell.nodeOpen(opened.module);
  });

/** The list of all places, as keeper's shell brings it; `null` where it brings none. */
export const placesListOf = (shell: JourneyShell | undefined) =>
  shell?.placesList === undefined ? null : pressedPart("the places", shell.placesList);

const logPart = logFailure("journey.pressedPart");

type Refuse = (sentence: string | null) => void;

/** The parts whose failure the person was told: the sentence goes when they press again. */
const told = new Set<PressedPart<unknown>>();

async function ask(part: PressedPart<unknown>, refuse: Refuse, awaited = () => true) {
  if (told.delete(part)) refuse(null);
  try {
    await part.load();
    return true;
  } catch (raw) {
    logPart(
      part.codeOnly ? Object.assign(new Error("part_load_failed"), { stack: undefined }) : raw,
    );
    if (awaited()) {
      told.add(part);
      refuse(`keeper could not open ${part.name}. Try again.`);
    }
    return false;
  }
}

/**
 * For a press that goes somewhere: whether `part` is here for where it leads. Where they stand stays
 * as it is until then, and when it does not come they are told and stay there.
 */
export async function came(part: PressedPart<unknown>, refuse: Refuse): Promise<boolean> {
  if (part.get() !== null) return true;
  const answered = heard(pressedNow());
  return ask(part, refuse).finally(answered);
}

export interface Waiting {
  /**
   * Take the press back: what was opened is closed again. Without it there is nothing to take back:
   * the part comes to where the person is already.
   */
  close?(): void;
  /** The part did not come, in a sentence for the person; `null` once they press again. */
  refuse: Refuse;
  /**
   * What takes the press back as Escape does. Without it, nothing: the inspector is there beside what
   * else is done. `"press"`: another press, or going on to write somewhere, which a dialog would come
   * over. An element: the same, and focus on anything but it, the name a note stands at.
   */
  until?: "press" | HTMLElement;
}

const INERT_SUBSCRIBE = () => () => {};
const INERT_GET = () => null;

/**
 * `part`, once it is here; the first time `open` asks for it, that is a moment later. Until then
 * Escape takes the press back, and one taken back opens nothing when the part comes. A part that does
 * not come closes what was opened and says so, and the next press asks again. Passing `null` keeps
 * the hook inert with zero subscriptions.
 */
export function usePressed<T>(
  part: PressedPart<T> | null,
  open: boolean,
  waiting: Waiting,
): T | null {
  const here = useSyncExternalStore(part?.subscribe ?? INERT_SUBSCRIBE, part?.get ?? INERT_GET);
  const latest = useRef(waiting);
  latest.current = waiting;
  const waits = part !== null && open && here === null;
  const { until } = waiting;
  useEffect(() => {
    if (part === null || !waits) return;
    const answered = heard(pressedNow());
    const wait = new AbortController();
    wait.signal.addEventListener("abort", answered);
    const options = { capture: true, signal: wait.signal };
    const awaited = () => !wait.signal.aborted;
    void ask(part, (sentence) => latest.current.refuse(sentence), awaited).then((here) => {
      if (!here && awaited()) latest.current.close?.();
    });
    if (latest.current.close === undefined) return () => wait.abort();
    window.addEventListener(
      "keydown",
      (event) => {
        // In a field Escape is that field's.
        if (event.key !== "Escape" || isTyping(event.target)) return;
        event.preventDefault();
        event.stopPropagation();
        latest.current.close?.();
      },
      options,
    );
    if (until !== undefined) {
      const at = until === "press" ? null : until;
      const inside = (target: EventTarget | null) => target instanceof Node && at?.contains(target);
      window.addEventListener(
        "pointerdown",
        ({ target }) => {
          if (!inside(target)) latest.current.close?.();
        },
        options,
      );
      window.addEventListener(
        "focusin",
        ({ target }) => {
          // The view may put the focus on a stone by itself, for a menu that is gone.
          if (!inside(target) && (at !== null || isTyping(target))) latest.current.close?.();
        },
        options,
      );
    }
    return () => wait.abort();
  }, [part, waits, until]);
  return here;
}
