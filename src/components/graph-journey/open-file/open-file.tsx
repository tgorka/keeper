/**
 * The frame of an open file (D-115): one box around one viewer, in one of two rooms. On the `stone` it
 * lies on the face of the big stone, with the map alive around it; in the `full` room it covers the view.
 * Going between them changes the box alone. The viewer and everything under it stay the same elements.
 *
 * It is the door as well: whatever leads off the file asks here first (`FileDoor`), and the viewer
 * answers (`canLeave` in `src/lib/viewers/file-frame.ts`).
 */
import "./open-file.css";
import { MessageCirclePlus } from "lucide-react";
import {
  type ComponentProps,
  lazy,
  type ReactNode,
  type RefObject,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { flushSync } from "react-dom";
import { useStore } from "zustand";
import { underDialog } from "@/lib/chord";
import { coreClient } from "@/lib/core";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { entryKey, knownLeaf, noteKey } from "@/lib/leaf-key";
import { parseKeeperLink } from "@/lib/links/keeper-link";
import { giveFocusBack } from "@/lib/places/question-focus";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { isTypingField } from "@/lib/typing";
import { cn } from "@/lib/utils";
import type { FilePlace, FileRoom } from "@/lib/viewers/file-frame";
import { MayChange } from "@/lib/viewers/may-change";
import { ASK_ABOUT_FILE } from "../ask-gate";
import type { JourneyActionOutcome } from "../journey-action-dialog";
import { journeyFocusOf, openFileWindow } from "../new-window";
import { isAskAboutKey, isAskAboutRepeat } from "../places/keys";
import type { LinkState } from "../places/links";
import { usePressed } from "../pressed";
import type { JourneyShell } from "../shell-port";
import type { TalkState } from "../talk/talk-host";
import type { RiverFocus, RiverTick } from "../use-river";
import { FileBar, type FrameFileControl } from "./file-bar";
import { followEntry } from "./follow-entry";
import { createFrameStore } from "./frame-store";
import { noteEditorOf } from "./note-editor";
import { openMade } from "./open-made";
import type { FileDoor, FileLeaveOptions, OpenFileState, OpenLeaf } from "./use-open-file";

/** Where a shell brings no workspace of its own, as in a test. */
const LazyFileWorkspace = lazy(() =>
  import("@/components/workspace/file-workspace").then((mod) => ({ default: mod.FileWorkspace })),
);

/** How long a viewer may think before the person is shown what it asks them. */
const SHOW_ASKING_MS = 80;
/** What tools that stand upright take of the rock, with the gap to the sheet. */
const RAIL = 60;
const HOME = '[data-place="river"] [data-stone-button], [data-place-stone] [data-focus-home]';

/**
 * The river's dark ground in either theme: keeper's night tokens, and the river's own over them. A viewer
 * that speaks to the frame has a paper of its own and keeps keeper's theme on it.
 */
const RIVER = "dark journey-file-river";

const logFile = logFailure("journey.openFile");

const isLeaveDialogTarget = (target: EventTarget | null): boolean =>
  target instanceof Element &&
  target.closest('[role="alertdialog"], [role="dialog"], [aria-modal="true"], dialog[open]') !==
    null;

export interface OpenFileProps {
  file: OpenFileState;
  leaf: OpenLeaf;
  /** It stands before the person: no other answer does, and no bar unfolds over it. */
  shown: boolean;
  shell: JourneyShell;
  map: RefObject<HTMLElement | null>;
  /** The conversation on the map. */
  talk: TalkState | null;
  detached: boolean;
  /** A file can have a window of its own here. */
  windows: boolean;
  offFile(): boolean;
  backToConnections?: boolean;
  onJump(node: GraphRiverNodeVm, depth: number): void;
  onGo(to: RiverFocus): void;
  onLink(link: string): Promise<LinkState>;
  /** Another each time the graph moved, or may have. */
  tick?: RiverTick;
  onOpen(node: GraphRiverNodeVm, path: readonly GraphRiverNodeVm[], mode: "inside"): void;
  onMutated(outcome: JourneyActionOutcome): void;
  refuse(sentence: string | null): void;
  /** Optional River frame action to start a new conversation about this open file. */
  onAskAboutFile?(options?: { keyboard?: boolean }): void;
  askHint?: string;
  linuxAskShortcuts?: boolean;
}

/** Another file is another viewer: nothing of the one before goes into it. */
export function OpenFile(props: OpenFileProps) {
  const { node, place } = props.leaf;
  return <Frame key={`${place.drive.server} ${place.drive.domain} ${node.id}`} {...props} />;
}

function Frame(props: OpenFileProps) {
  const { file, leaf, shell, map, talk, windows } = props;
  const latest = useRef(props);
  latest.current = props;
  const box = useRef<HTMLElement>(null);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // ── The way out ──

  /**
   * The way pressed last, while the viewer is asked; `stays`: the file itself stays open. `not`: told when
   * nobody went that way.
   */
  const way = useRef<{
    go: () => void;
    stays: boolean;
    not?: () => void;
    codeOnly: boolean;
    onModalFocus?: (open: boolean) => void;
  } | null>(null);
  const ask = useRef<(go: () => void) => void>((go) => go());
  const [asking, setAsking] = useState(false);
  /** How often the person was asked. */
  const asks = useRef(1);
  /** What had the focus when they were. */
  const askedFrom = useRef<Element | null>(null);
  /** They stay, and the focus is not back yet. */
  const staying = useRef(false);
  const editVersionRef = useRef(0);
  const askTakenRef = useRef(false);
  /** The file goes, and nobody is asked any more. */
  const pass = useCallback((go: () => void) => {
    const { file } = latest.current;
    file.door.current = null;
    // `go` still finds the file open: it is what Back leads to from where they go.
    file.open(null);
    go();
  }, []);
  /** Off the file to where it was opened from, the focus on what it was opened by. */
  const closed = useCallback(() => {
    const { leaf, offFile, map } = latest.current;
    const stepped = leaf.step && offFile();
    requestAnimationFrame(() => {
      // A press gives a button no focus in a webview: what had it then may be another file's row.
      const own =
        leaf.row === null
          ? null
          : map.current?.querySelector<HTMLElement>(
              `[data-place="river"] [data-row="${CSS.escape(leaf.row)}"]`,
            );
      const row = own ?? (leaf.returnTo?.isConnected ? leaf.returnTo : null);
      if (row !== null) row.focus();
      // The walk brings a row that was scrolled away back into the list by itself.
      else if (!stepped) {
        const current = map.current?.querySelector<HTMLElement>('[aria-current="true"]');
        (current ?? map.current?.querySelector<HTMLElement>(HOME))?.focus();
      }
    });
  }, []);

  // Under a pen nothing moves: what changed meanwhile is taken up when it is lifted.
  const down = useRef(false);
  const stale = useRef(false);
  /** Another file that is to take this one's place. */
  const waits = useRef<(() => void) | null>(null);
  /** What the map learnt of this one. */
  const learnt = useRef<(() => void) | null>(null);
  const [, again] = useReducer((n: number) => n + 1, 0);
  /**
   * Told whenever the person was asked and the file is not left; `from`: where they were when the question stood, for what they had
   * pressed may be gone by then, as the entry of a menu, or the frame was not asked itself.
   */
  const stayed = useCallback((from: Element | null = null) => {
    staying.current = true;
    if (askedFrom.current?.isConnected !== true) askedFrom.current = from;
    // At once: the next key is theirs already, and the map has nothing to give the focus back for.
    flushSync(() => {
      setAsking(false);
      again();
    });
  }, []);

  const [store] = useState(() => {
    const openFile = (at: FilePlace) =>
      openMade({
        at,
        nodeOfEntry: async (domain, entry) =>
          (await latest.current.shell.nodeOfEntry?.(domain, entry)) ?? null,
        onLink: (link) => latest.current.onLink(link),
        onOpen: (node, path) => {
          const go = () => {
            latest.current.file.door.current = null;
            latest.current.onOpen(node, path, "inside");
          };
          if (!down.current && store.said().busy !== true) return go();
          // Not from under a pen. It is written on meanwhile, so it is asked once more when the pen is up.
          waits.current = go;
          again();
        },
        refuse: (sentence) => latest.current.refuse(sentence),
        gone: () => !mounted.current,
      });
    return createFrameStore({
      requestRoom: (room) => latest.current.file.want(room),
      openFile: (at) => void openFile(at).catch(logFile),
      ask: (go) => ask.current(go),
      stays: stayed,
      markEdited: () => {
        editVersionRef.current += 1;
      },
      ...(props.detached && props.shell.closeWindow !== undefined
        ? { closeWindow: () => void latest.current.shell.closeWindow?.().catch(logFile) }
        : {}),
    });
  });
  const modalWatch = useRef<(() => void) | null>(null);
  useEffect(
    () => () => {
      modalWatch.current?.();
      modalWatch.current = null;
    },
    [],
  );
  const attachModalWatch = useCallback(
    (onModalFocus: ((open: boolean) => void) | undefined) => {
      modalWatch.current?.();
      modalWatch.current = null;
      if (onModalFocus === undefined) return;
      let notified = false;
      const notifyOpen = () => {
        if (notified) return;
        notified = true;
        onModalFocus(true);
      };
      if (store.said().leavePrompt === true || isLeaveDialogTarget(document.activeElement)) {
        notifyOpen();
      }
      const offStore = store.subscribe(() => {
        if (store.said().leavePrompt === true) notifyOpen();
      });
      const onFocusIn = (event: FocusEvent) => {
        if (isLeaveDialogTarget(event.target)) notifyOpen();
      };
      document.addEventListener("focusin", onFocusIn, true);
      modalWatch.current = () => {
        offStore();
        document.removeEventListener("focusin", onFocusIn, true);
        if (notified) {
          notified = false;
          onModalFocus(false);
        }
      };
    },
    [store],
  );
  const leave = useCallback(
    (go: () => void, not?: () => void, stays = false, options?: FileLeaveOptions) => {
      const codeOnly = options?.codeOnlyLog === true;
      const onModalFocus = options?.onModalFocus;
      const before = way.current;
      way.current = { go, stays, not, codeOnly, onModalFocus };
      attachModalWatch(onModalFocus);
      if (before !== null) {
        before.not?.();
        // It asks about this way now, and has the keyboard again.
        asks.current += 1;
        again();
        return;
      }
      askedFrom.current = document.activeElement;
      const late = setTimeout(() => setAsking(true), SHOW_ASKING_MS);
      store
        .mayLeave()
        .catch((error: unknown) => {
          if (codeOnly || way.current?.codeOnly === true) {
            const err = new Error("file_leave_failed");
            err.stack = undefined;
            logFile(err);
          } else {
            logFile(error);
          }
          latest.current.refuse("This file could not be left just now. Try again.");
          return false;
        })
        .then((may) => {
          modalWatch.current?.();
          modalWatch.current = null;
          clearTimeout(late);
          const taken = way.current;
          way.current = null;
          if (mounted.current) setAsking(false);
          if (!mounted.current || !may || taken === null) {
            taken?.not?.();
            if (mounted.current) stayed();
            return;
          }
          askedFrom.current = null;
          if (taken.stays) taken.go();
          else pass(taken.go);
        });
    },
    [store, pass, stayed, attachModalWatch],
  );
  ask.current = (go) => leave(go, undefined, true);
  const back = useCallback(() => {
    const { room, want } = latest.current.file;
    if (room === "full" && store.host.stand().rooms.includes("stone")) want("stone");
    else leave(closed);
  }, [store, leave, closed]);

  // ── Whose a key is ──

  /** The pointer was in the viewer last, and nobody has gone on to something else by the keyboard. */
  const pointing = useRef(false);
  /** The key or paste that came through the viewer, from a popover of its own as well. */
  const through = useRef<Event | null>(null);
  useEffect(() => {
    const elsewhere = ({ target }: FocusEvent) => {
      if (target instanceof Node && !box.current?.contains(target)) pointing.current = false;
    };
    document.addEventListener("focusin", elsewhere);
    return () => document.removeEventListener("focusin", elsewhere);
  }, []);
  const door = useMemo<FileDoor>(() => {
    const holds = (target: EventTarget | null) =>
      target instanceof Node && box.current?.contains(target) === true;
    return {
      leave,
      ask: (go, stays, options) => leave(go, stays, true, options),
      closeApproved: pass,
      editVersion: () => editVersionRef.current,
      penDown: () => down.current || store.said().busy === true,
      asking: () => way.current !== null,
      back,
      holds,
      owns: (event) => through.current === event || holds(event.target) || pointing.current,
    };
  }, [leave, pass, back, store]);
  useLayoutEffect(() => {
    const held = latest.current.file.door;
    held.current = door;
    return () => {
      if (held.current === door) held.current = null;
    };
  }, [door]);
  const passThrough = (event: { nativeEvent: Event }) => {
    through.current = event.nativeEvent;
  };
  useEffect(() => {
    let lastState = store.said().state?.words;
    let wasBusy = store.said().busy === true;
    return store.subscribe(() => {
      // A page of Keeperbook never says that it is unsaved: a stroke that begins is an edit.
      const isBusy = store.said().busy === true;
      if (isBusy && !wasBusy) editVersionRef.current += 1;
      wasBusy = isBusy;
      const nextState = store.said().state?.words;
      if (nextState !== lastState) {
        lastState = nextState;
        // Only mark dirty transitions as intervening edits; Discard / Save settling to clean
        // after leave approval must not invalidate the approved transition.
        if (nextState === "Unsaved" || nextState === "Not saved") {
          editVersionRef.current += 1;
        }
      }
    });
  }, [store]);
  // Nor of what is pasted or dropped, which is kept only after a while. It takes a paste on the window before anybody
  // in the page hears of it, and this listener was there first.
  useEffect(() => {
    const given = (event: Event) => {
      if (door.owns(event)) editVersionRef.current += 1;
    };
    for (const name of ["paste", "drop"]) window.addEventListener(name, given, true);
    return () => {
      for (const name of ["paste", "drop"]) window.removeEventListener(name, given, true);
    };
  }, [door]);
  const { onAskAboutFile, askHint, linuxAskShortcuts = false } = props;
  useEffect(() => {
    if (onAskAboutFile === undefined || !linuxAskShortcuts) return;
    const release = (event: KeyboardEvent) => {
      if (event.code === "KeyA" || event.code === "AltLeft" || event.code === "AltRight") {
        askTakenRef.current = false;
      }
    };
    const clear = () => {
      askTakenRef.current = false;
    };
    window.addEventListener("keyup", release, true);
    window.addEventListener("blur", clear);
    return () => {
      window.removeEventListener("keyup", release, true);
      window.removeEventListener("blur", clear);
    };
  }, [onAskAboutFile, linuxAskShortcuts]);

  // ── What the map learns of a file it had no node for ──

  /** Written beside what it was opened as, with the entry it is by now. */
  const learn = useCallback((part: Partial<OpenLeaf>) => {
    const now = latest.current;
    const entryId = leafDraftsStore.getState().openLeaf?.entryId ?? now.leaf.entryId;
    const leaf = { ...now.leaf, entryId, ...part };
    // Two things may be learnt before the next is drawn.
    latest.current = { ...now, leaf };
    now.file.learn(leaf);
  }, []);
  // A save may make it again as another entry, which is the one that Back leads to.
  const entryNow = useStore(leafDraftsStore, ({ openLeaf }) =>
    openLeaf?.place.id === leaf.place.id ? openLeaf.entryId : undefined,
  );
  useEffect(() => {
    const { leaf } = latest.current;
    if (leaf.bare && entryNow !== undefined && entryNow !== leaf.entryId)
      learn({ entryId: entryNow });
  }, [entryNow, learn]);
  const isBare = knownLeaf(leaf) === null;
  const lookForNode = useRef<() => void>(() => {});
  useEffect(() => {
    const { leaf, shell } = latest.current;
    const { place, note } = leaf;
    const { drive } = place;
    // A note whose vault is no folder of a drive here comes to no map.
    if (!isBare || drive.domain === "") return;
    const entry = followEntry({
      drive,
      entryId: async () => {
        const known = () =>
          (leafDraftsStore.getState().openLeaf ?? latest.current.leaf).entryId ?? null;
        const entry = note === undefined ? null : await shell.notes?.entryOf(note);
        if (entry == null) return known();
        if (entry !== known() && mounted.current) learn({ entryId: entry });
        return entry;
      },
      nodeOfEntry: async (domain, entry) =>
        (await latest.current.shell.nodeOfEntry?.(domain, entry)) ?? null,
      onLink: (link) => latest.current.onLink(link),
      onNode: ({ node, path }, id) => {
        const found = { node: { ...node, id }, place: { drive, id }, path };
        learnt.current = () => learn({ row: node.id, found });
        again();
      },
    });
    lookForNode.current = entry.look;
    entry.look();
    // Its body has come, or a title renamed it: only then can the drive be asked for it.
    const off =
      note &&
      shell.notes?.onFile(note, ({ path, link }) => {
        const { node } = latest.current.leaf;
        if (mounted.current) learn({ node: { ...node, link }, note: { ...note, path } });
        entry.look();
      });
    return () => {
      lookForNode.current = () => {};
      off?.();
      entry.stop();
    };
  }, [isBare, learn]);
  const { tick } = props;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the tick itself says that the graph moved.
  useEffect(() => lookForNode.current(), [tick]);

  // ── The box ──

  const onlyFull = useSyncExternalStore(store.subscribe, () => store.said().onlyFull === true);
  const speaks = useSyncExternalStore(store.subscribe, store.speaks);
  const bare = useSyncExternalStore(store.subscribe, () => store.said().bare === true);
  const tools = useSyncExternalStore(store.subscribe, () => store.said().tools ?? null);
  const modal = useSyncExternalStore(store.subscribe, () => store.said().modal === true);
  const busy = useSyncExternalStore(store.subscribe, () => store.said().busy === true);
  const prompts = useSyncExternalStore(store.subscribe, () => store.said().leavePrompt === true);
  const { want, setModal, setHidden } = file;
  useLayoutEffect(() => {
    // Again whenever it is put before the person anew, which starts on the stone.
    if (onlyFull && file.room === "stone") want("full");
  }, [onlyFull, file.room, want]);
  useLayoutEffect(() => setModal(modal), [modal, setModal]);
  // A question comes out from under whatever covers the file, whoever put it.
  const hidden = !props.shown && !asking && !prompts;
  useLayoutEffect(() => setHidden(hidden), [hidden, setHidden]);

  const placed = useRef({ room: file.room, face: file.face });
  if (down.current || busy) {
    stale.current ||= placed.current.room !== file.room || placed.current.face !== file.face;
  } else {
    stale.current = false;
    placed.current = { room: file.room, face: file.face };
  }
  useEffect(() => {
    const lifted = () => {
      if (!down.current) return;
      down.current = false;
      if (stale.current || waits.current !== null || learnt.current !== null) again();
    };
    window.addEventListener("pointerup", lifted, true);
    window.addEventListener("pointercancel", lifted, true);
    return () => {
      window.removeEventListener("pointerup", lifted, true);
      window.removeEventListener("pointercancel", lifted, true);
    };
  }, []);
  useEffect(() => {
    if (learnt.current === null || down.current || busy) return;
    learnt.current();
    learnt.current = null;
  });
  useEffect(() => {
    if (waits.current === null || down.current || busy) return;
    const go = waits.current;
    waits.current = null;
    leave(go);
  });
  const { room, face } = placed.current;
  const onStone = room === "stone" && face !== null;
  const rooms = useMemo<FileRoom[]>(
    () => (file.face !== null && !onlyFull ? ["stone", "full"] : ["full"]),
    [file.face, onlyFull],
  );
  const bar = onStone || speaks;
  const frameControls = useMemo<readonly FrameFileControl[]>(() => {
    if (onAskAboutFile === undefined) return [];
    return [
      {
        id: "ask-about-file",
        label: ASK_ABOUT_FILE,
        icon: <MessageCirclePlus className="size-4" aria-hidden />,
        hint: askHint,
        keys: linuxAskShortcuts ? "Alt+A" : undefined,
        spare: true,
        group: "frame-ask",
        run: () => onAskAboutFile({ keyboard: false }),
        runWithMeta: (_button, meta) => onAskAboutFile(meta),
      },
    ];
  }, [onAskAboutFile, askHint, linuxAskShortcuts]);

  // The map begins under whatever the view says above it.
  const [origin, setOrigin] = useState({ left: 0, top: 0 });
  useLayoutEffect(() => {
    const body = map.current?.closest<HTMLElement>(".journey-body");
    if (body == null) return;
    const { offsetLeft: left, offsetTop: top } = body;
    setOrigin((was) => (was.left === left && was.top === top ? was : { left, top }));
  });

  // The list under it keeps its scroll, its filter and its row, and is out of reach. The river's stone
  // may be another element by now: a drive came to it, or an answer went.
  useLayoutEffect(() => {
    if (!onStone || hidden) return;
    const list = map.current?.querySelector('[data-place="river"]');
    list?.setAttribute("inert", "");
    return () => list?.removeAttribute("inert");
  });

  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const [views, setViews] = useState<HTMLElement | null>(null);
  const rim =
    face === null
      ? 0
      : tools?.edge === "right"
        ? face.rock.left + face.rock.width - face.face.left - face.face.width
        : face.face.left - face.rock.left;
  const flat = tools?.edge === "top" || tools?.edge === "bottom";
  const hasSlot = onStone && tools !== null && (flat || rim >= RAIL);
  useLayoutEffect(() => {
    store.put({ room, rooms, bar, views: bar ? views : null, tools: hasSlot ? slot : null });
  }, [store, room, rooms, bar, views, hasSlot, slot]);
  // At every drawing: a view in full screen covers the map and this with it.
  useLayoutEffect(() => {
    store.put({ asks: box.current?.closest("[inert]") === null ? asks.current : 0 });
  });

  // What was pressed to change the room went with it: the focus stays in the file.
  const was = useRef(room);
  useLayoutEffect(() => {
    if (was.current === room) return;
    was.current = room;
    const { activeElement } = document;
    if (activeElement === null || activeElement === document.body) {
      box.current?.querySelector<HTMLElement>(".journey-viewer")?.focus({ preventScroll: true });
    }
  }, [room]);

  // Under an answer it is out of reach, and what the map gives the focus to as the answer goes lies under
  // the file again: whoever comes back goes on where they were in it.
  const lastIn = useRef<HTMLElement | null>(null);
  const { shown } = props;
  const wasShown = useRef(shown);
  useEffect(() => {
    if (wasShown.current === shown) return;
    wasShown.current = shown;
    if (!shown) return;
    // Once the map has given it, and the browser has taken it from what is inert.
    const frame = requestAnimationFrame(() => {
      const active = document.activeElement;
      if (active !== null && active !== document.body && active.closest("[inert]") === null) return;
      const back = box.current?.contains(lastIn.current)
        ? lastIn.current
        : box.current?.querySelector<HTMLElement>(".journey-viewer");
      back?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [shown]);
  // Whoever was asked and stays goes on where they were: in the field they were writing in, else in the file, or in what covers it
  // again. The search bar folds as the question takes the focus from it, and the file is seen for a moment. Nobody moved, so an Ask
  // that waits goes on too.
  useLayoutEffect(() => {
    if (!staying.current || asking || prompts) return;
    const { activeElement } = document;
    const taken =
      activeElement !== null &&
      activeElement !== document.body &&
      activeElement.closest("[inert]") === null;
    const inFile = box.current?.contains(lastIn.current)
      ? lastIn.current
      : box.current?.querySelector<HTMLElement>(".journey-viewer");
    const from = askedFrom.current?.isConnected ? askedFrom.current : null;
    const to = hidden || isTypingField(from) ? from : inFile;
    if (!taken && to instanceof HTMLElement && to !== document.body) {
      // Once it is drawn without what covers it.
      if (to.closest("[inert]") !== null) return;
      giveFocusBack(() => to.focus({ preventScroll: true }));
    }
    staying.current = false;
    askedFrom.current = null;
  });

  // ── What the viewer does through its host ──

  const known = knownLeaf(leaf);
  /** Deleted: its step goes from the walk once the file is closed. */
  const gone = useRef<JourneyActionOutcome | null>(null);
  const onGone = useCallback(() => pass(closed), [pass, closed]);
  const onTitle = useCallback(
    (title: string) => {
      const { node } = latest.current.leaf;
      if (node.title !== title) learn({ node: { ...node, title } });
    },
    [learn],
  );
  const { note } = leaf;
  const editor = note === undefined || shell.notes === undefined ? null : noteEditorOf(shell.notes);
  const Note = usePressed(editor, true, { refuse: props.refuse });
  const theNote = note !== undefined && editor !== null && (
    <NoteSheet label={leaf.node.title}>
      {Note !== null && (
        <Note
          vaultId={note.vaultId}
          noteId={note.noteId}
          notices={leaf.notices}
          frame={store.host.viewer}
          onTitle={onTitle}
          onGone={onGone}
        />
      )}
    </NoteSheet>
  );
  /** What its conversation is kept by: the best there is of it, and never where it lies. */
  const keptAs =
    known?.node.link ??
    (leaf.entryId === undefined ? leaf.node.id : entryKey(leaf.place.drive.domain, leaf.entryId));
  /** The names it may have been kept by while the map had no node for it, as the entry and the note it is. */
  const keptBefore = useCallback(async (): Promise<string[]> => {
    const { leaf, shell } = latest.current;
    const { drive } = leaf.place;
    const node = knownLeaf(leaf)?.place.id;
    const target = { server: drive.server, domain: drive.domain };
    const locator =
      node === undefined
        ? null
        : (await coreClient().call("graph.view_node", { target, node })).locator;
    const entryId = locator?.entry_id ?? leaf.entryId;
    const path = locator?.path ?? parseKeeperLink(leaf.node.link)?.path;
    const note =
      leaf.note ??
      (path === undefined ? null : await shell.notes?.noteAt(drive.domain, path)) ??
      null;
    return [
      ...(entryId === undefined ? [] : [entryKey(drive.domain, entryId)]),
      ...(note === null ? [] : [noteKey(note)]),
    ];
  }, []);
  // A note whose vault is in no drive here has no address that a conversation could be about. It keeps its
  // host for as long as it is open, or its editor would be another one.
  const [hosted] = useState(leaf.node.link !== "");
  const viewer = (hooks: WorkspaceHooks) => (
    <MayChange value={shell.changes !== false}>
      <Suspense fallback={null}>
        <shell.LeafViewer
          domain={leaf.place.drive}
          node={leaf.node}
          path={(known ?? leaf).path}
          entry={leaf.bare && { id: leaf.entryId ?? "", node: known?.node ?? null }}
          embedded
          frame={store.host}
          playsMedia={shell.playsMedia}
          onAskAboutFile={onAskAboutFile}
          askHint={askHint}
          linuxAskShortcuts={linuxAskShortcuts}
          {...hooks}
          {...(onStone && talk?.open
            ? { onPutCommentsInChat: talk.put, commentDestinationLabel: "Put in the chat" }
            : {})}
          onOpenInWindow={
            windows && known !== null
              ? () => {
                  pass(closed);
                  void openFileWindow(known.node, shell.openWindow ?? null);
                }
              : undefined
          }
          onMutated={(outcome) => {
            if (outcome.kind === "deleted" && !outcome.proposed) gone.current = outcome;
            else props.onMutated(outcome);
          }}
          onClose={() => {
            pass(closed);
            if (gone.current !== null) props.onMutated(gone.current);
          }}
          onJump={(node, depth) => pass(() => props.onJump(node, depth))}
          onKeeperLink={(link) => {
            coreClient()
              .call("link.resolve", { link })
              .then((resolved) => {
                const target =
                  resolved.kind === "node" &&
                  resolved.domain !== undefined &&
                  resolved.node !== undefined
                    ? { domain: resolved.domain, node: resolved.node }
                    : journeyFocusOf(resolved);
                if (target !== null && mounted.current) pass(() => props.onGo(target));
              })
              .catch(logFile);
          }}
        />
      </Suspense>
    </MayChange>
  );
  const Host = shell.FileWorkspace;
  return (
    <section
      ref={box}
      aria-label="Open file"
      className="journey-file-box"
      data-file-box=""
      data-room={onStone ? "stone" : "full"}
      data-hidden={hidden ? "" : undefined}
      inert={hidden}
      style={
        onStone
          ? {
              left: origin.left + face.face.left,
              top: origin.top + face.face.top,
              width: face.face.width,
              height: face.face.height,
            }
          : undefined
      }
      onFocusCapture={(event) => {
        // A question goes again, and whoever stays is back where they were before it.
        if (event.target.closest('[role="alertdialog"]') === null) lastIn.current = event.target;
      }}
      onInputCapture={() => {
        editVersionRef.current += 1;
      }}
      onKeyDownCapture={passThrough}
      onPasteCapture={passThrough}
      onPointerDownCapture={(event) => {
        pointing.current = true;
        const at = event.target instanceof Element ? event.target : null;
        if (at?.closest(".journey-file-sheet, .journey-file-tools") != null) down.current = true;
      }}
      onPointerMove={() => {
        pointing.current = true;
      }}
      onPointerLeave={() => {
        pointing.current = false;
      }}
      onKeyDown={(event) => {
        if (event.defaultPrevented || event.nativeEvent.isComposing) return;
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          back();
          return;
        }
        if (
          props.shown &&
          !hidden &&
          !modal &&
          !asking &&
          !down.current &&
          !busy &&
          onAskAboutFile !== undefined &&
          door.owns(event.nativeEvent) &&
          document.visibilityState === "visible" &&
          document.hasFocus() &&
          !underDialog() &&
          document.querySelector("dialog[open]") === null &&
          document.querySelector('[role="menu"]') === null &&
          box.current?.closest('[inert], [data-covered], [aria-hidden="true"]') === null
        ) {
          if (askTakenRef.current && isAskAboutRepeat(event.nativeEvent, linuxAskShortcuts)) {
            event.preventDefault();
            event.stopPropagation();
            return;
          }
          if (isAskAboutKey(event.nativeEvent, linuxAskShortcuts)) {
            askTakenRef.current = true;
            event.preventDefault();
            event.stopPropagation();
            onAskAboutFile({ keyboard: true });
          }
        }
      }}
    >
      {bar && (onStone || !bare) && (
        <FileBar
          store={store}
          room={onStone ? "stone" : "full"}
          rooms={rooms}
          width={face?.face.width ?? 0}
          isDown={() => down.current}
          title={leaf.node.title}
          back={
            onStone
              ? leaf.over === null
                ? props.backToConnections
                  ? "Back to connections"
                  : "Back to list"
                : "Back to results"
              : rooms.includes("stone")
                ? "Back to the stone"
                : "Back to river"
          }
          onBack={back}
          onRoom={want}
          onViews={setViews}
          frameControls={frameControls}
          className={onStone ? RIVER : undefined}
        />
      )}
      {hasSlot && (
        // A bare box for whatever the viewer draws into it, not a group of a form.
        // biome-ignore lint/a11y/useSemanticElements: see above
        <div
          ref={setSlot}
          className={cn("journey-file-tools", RIVER)}
          data-edge={tools.edge}
          role="group"
          aria-label={tools.label}
        />
      )}
      <div className={cn("journey-file-sheet", onStone && !speaks && RIVER)}>
        <Suspense fallback={null}>
          {Host === undefined || !hosted ? (
            <LazyFileWorkspace label={leaf.node.title}>{theNote || viewer({})}</LazyFileWorkspace>
          ) : (
            <Host
              label={leaf.node.title}
              fileLink={leaf.node.link}
              openAs={leaf.node.id}
              keptAs={keptAs}
              keptBefore={keptBefore}
              domain={leaf.place.drive}
              alone={onStone}
              openCompanion={shell.commands?.openCompanion}
              readPinnedCompanion={shell.commands?.pinnedCompanion}
              onCloseFile={() => leave(closed)}
            >
              {theNote ? () => theNote : viewer}
            </Host>
          )}
        </Suspense>
      </div>
    </section>
  );
}

/** It has the focus and the keys from the start: what is typed before the editor has come is not the map's. */
function NoteSheet({ label, children }: { label: string; children: ReactNode }) {
  const box = useRef<HTMLElement>(null);
  useEffect(() => box.current?.focus({ preventScroll: true }), []);
  return (
    <section
      ref={box}
      tabIndex={-1}
      aria-label={label}
      className="journey-viewer journey-viewer-embedded"
    >
      <Suspense fallback={null}>{children}</Suspense>
    </section>
  );
}

type WorkspaceHooks = Parameters<
  ComponentProps<NonNullable<JourneyShell["FileWorkspace"]>>["children"]
>[0];
