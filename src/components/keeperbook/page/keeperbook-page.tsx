/**
 * An open Keeperbook page: its window with the header, the tools, the menus, the words and the pictures. The surface
 * (`../canvas`) draws the ink and reads the pointers; the session keeps the text. Design: DESIGN-keeperbook §1-5, 7, 8.
 */
import {
  type Ref,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { useStore } from "zustand";
import { useUnkeptFile } from "@/lib/close-edits";
import { workBegan } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import { newElementId } from "@/lib/keeperbook/format";
import { inHand } from "@/lib/keeperbook/in-hand";
import { inkColor } from "@/lib/keeperbook/page-style";
import { lampWords } from "@/lib/keeperbook/session/sentences";
import { TEMPLATES } from "@/lib/keeperbook/templates";
import type {
  PageView,
  ScreenBox,
  SurfaceGesture,
  SurfaceHandle,
  ToolId,
} from "@/lib/keeperbook/tools";
import {
  BOARD_WIDTH,
  type ImageElement,
  PAGE_WIDTH,
  type PageElement,
  type PageOp,
  type PageSession,
  type PageTemplate,
  type TextElement,
} from "@/lib/keeperbook/types";
import { createPageTools, toolStateOf } from "@/lib/keeperbook/ui/page-tools";
import { isPhone } from "@/lib/stores/platform";
import { cn } from "@/lib/utils";
import type { FileFrame, FileRoom } from "@/lib/viewers/file-frame";
import type { ViewerProps } from "@/lib/viewers/types";
import { PageSurface } from "../canvas/page-surface";
import type { PeerSign } from "../canvas/peer-mark";
import { isIdleTouch } from "../canvas/pointer-input";
import { WetInkHolesContext } from "../canvas/wet-ink-context";
import { ChromeButton } from "./chrome-button";
import { ChromePopover } from "./chrome-popover";
import { ContentsPanel } from "./contents-panel";
import { FloatingBar } from "./floating-bar";
import { useFileStand, useSaid } from "./guest";
import { barControls, moreControls } from "./guest-controls";
import { PageHistory } from "./history";
import { Icon } from "./icons";
import { LeaveDialog } from "./leave-dialog";
import { LinksPanel, openAddress } from "./links-panel";
import { PageLookProvider, pageColor, usePaperTheme } from "./look";
import { type MoreActs, MorePanel } from "./more-panel";
import { type Clear, NoticeStrip } from "./notice-strip";
import {
  boxOf,
  growthFor,
  moved,
  type PageBox,
  placeAt,
  reachesPast,
  resized,
  topOf,
} from "./page-geometry";
import { headerRoom, PageHeader, type PageMenu } from "./page-header";
import { PaperPanel } from "./paper-panel";
import { PEN_ONLY, PEN_SETTINGS, PenPanel } from "./pen-panel";
import { headerName, type Person, peopleOf } from "./people";
import { PeoplePanel } from "./people-panel";
import { PeoplePlaces } from "./people-places";
import { PersonSign } from "./person-mark";
import {
  isPicture,
  openPicture,
  PendingPicture,
  PICTURE_TYPES,
  Picture,
  type PictureTrouble,
  pictureBox,
  TroubleBox,
} from "./pictures";
import { Rail, type RailPlace, railHeight, TOOL_NAMES } from "./rail";
import { RenamePanel } from "./rename-panel";
import {
  continuedTitle,
  type Notice,
  type NoticeAction,
  pageNotice,
  saveLabel,
  TO_A_WRITER,
  UNREAD_NOTICE,
} from "./save-state";
import { TextBox } from "./text-boxes";
import { type EditedBox, TextEditor } from "./text-editor";
import { EraserPanel, MarkerPanel, ROOM_HINT, RoomPanel } from "./tool-panels";
import { useCalmLabel } from "./use-calm-label";
import { useFold } from "./use-fold";
import { useHandSeen } from "./use-hand-seen";
import { useHoles } from "./use-holes";
import { useLeaving } from "./use-leaving";
import { PressingProvider, usePress } from "./use-press";
import { useQuietWriting } from "./use-quiet-writing";
import { usePageDoc, useSessionState } from "./use-session";
import { useWhose } from "./use-whose";
import { linksIn } from "./words";
import { percentOf, ZoomStrip, zoomBy } from "./zoom-strip";

export interface NextPage {
  readonly template: PageTemplate;
  /** `{title} · {n}` when the new page goes on from this one; `null` for a page of its own. */
  readonly title: string | null;
}

export interface PageHandle {
  /** Takes back the innermost open thing, as Escape does. `false`: nothing is open, so the page itself may close. */
  back(): boolean;
  /** Goes to another page once this one knows that everything on it is kept; asks the person where it is not. */
  leave(go: () => void): Promise<void>;
}

export interface KeeperbookPageProps {
  readonly session: PageSession;
  /** The notebook the page lies in, `null` for a page elsewhere in a drive. */
  readonly notebookName: string | null;
  /** Whose pens and habits these are, on this device. */
  readonly account?: string;
  /** Back to the shelf. Absent where the surface around the page has the way out. */
  onClose?(): void;
  /** `onClose` leads to the river map, and not to the shelf. */
  readonly fromRiver?: boolean;
  /** Makes another page in this one's notebook. Absent where nobody may write in that, or the page lies in none. */
  onNewPage?(next: NextPage): void | Promise<void>;
  /** It is only shown: it has no tools, no paper to choose and no name to give. One that may only be read has them, disabled. */
  readonly reading?: boolean;
  /**
   * Renames the page and its file if it is still called `over`, right before each is written; else answers its newer name.
   * Without it only the page's own title changes. Rejects with a `ShelfFailure`.
   */
  onRename?(title: string, over: string): Promise<string | null>;
  /** Keeps this page with all unsent work as a new one. Without it that is not offered. */
  onSaveCopy?(): Promise<void>;
  /** The page is a guest there: the frame has the heading and the bar, and the page says what is to stand in them. */
  readonly fileFrame?: FileFrame;
  /** Told what a host must ask before it lets the page go ({@link ViewerProps.onHolds}). */
  readonly onHolds?: ViewerProps["onHolds"];
  readonly className?: string;
  readonly ref?: Ref<PageHandle>;
}

/** What zoom takes beside a bar that lies at the foot: itself, and what is left free around both. */
const ZOOM_WIDTH = 184;
/** The most a phone's screen loses at both sides to its notch and its corners. */
const NOTCHES = 124;
/** What a lying bar takes of the foot, with the home indicator under it. */
const FOOT_BAR = 98;
/** How much higher a notice stands where zoom is above the bar. */
const ZOOM_ROW = 56;
const TOAST_MS = 2100;
/** Nearer to an edge than this, writing would go under a notice there. */
const NOTICE_REACH = 180;
const TEXT_WIDTH = 480;
const LEAST_TEXT_WIDTH = 240;
/** Tools that open their settings when they are pressed again. */
const WITH_SETTINGS: ReadonlySet<ToolId> = new Set(["pen", "marker", "eraser", "room"]);
const HINTS: Partial<Record<ToolId, string>> = {
  lasso: "Draw around items or tap one.",
  text: "Tap where you want to type.",
  pointer: "Point without leaving a mark.",
  room: ROOM_HINT,
};
const SHORTCUTS: Readonly<Record<string, ToolId>> = {
  p: "pen",
  h: "marker",
  e: "eraser",
  l: "lasso",
  t: "text",
  i: "picture",
  r: "room",
};
/** Between these a page is shown so small that its margin is narrower than the bar (a tablet held upright). */
const PHONE_BELOW = 600;
const MARGIN_FROM = 960;
const RAIL_MENUS: ReadonlySet<PageMenu> = new Set(["pen", "marker", "eraser", "room"]);
const MENU_TITLES: Readonly<Record<PageMenu, string>> = {
  rename: "Rename page",
  people: "People",
  paper: "Paper",
  more: "More",
  contents: "Page contents",
  links: "Links",
  pen: PEN_SETTINGS,
  marker: TOOL_NAMES.marker,
  eraser: TOOL_NAMES.eraser,
  room: TOOL_NAMES.room,
};

const rowsWords = (rows: number) => {
  const count = Math.abs(rows);
  return `${rows > 0 ? "Added" : "Removed"} ${count === 1 ? "1 row" : `${count} rows`}.`;
};

const isTyping = (target: EventTarget | null) =>
  target instanceof HTMLElement &&
  (target.isContentEditable ||
    target.closest('input, textarea, select, [contenteditable="true"], [role="textbox"]') !== null);

interface Pending {
  readonly key: string;
  readonly box: PageBox;
}

const sessionKeys = new WeakMap<PageSession, string>();

/** Another session is another page: nothing of the one before may stay open over it. */
export function KeeperbookPage(props: KeeperbookPageProps) {
  let key = sessionKeys.get(props.session);
  if (key === undefined) {
    key = newElementId();
    sessionKeys.set(props.session, key);
  }
  return <OpenPage key={key} {...props} />;
}

/** Who only looks around does nothing that could be lost. */
const makesSomething = (gesture: SurfaceGesture | null): boolean =>
  gesture !== null && gesture !== "pan" && gesture !== "zoom";

function OpenPage(props: KeeperbookPageProps) {
  const { session, notebookName, account = "device", onClose, className, ref } = props;
  const { reading = false } = props;
  const { model } = session;
  const { fileFrame } = props;
  const stand = useFileStand(fileFrame);
  const framed = stand !== null;
  const onStone = stand?.room === "stone";
  /** The writing bar's place outside of the page. */
  const rock = stand?.tools ?? null;
  const doc = usePageDoc(model);
  const state = useSessionState(session);
  const save = useCalmLabel(saveLabel(state));
  // Whoever hosts the page offers it where its notebook may be written in; here it goes at once with the right itself.
  const onNewPage = reading || state.notice === "role_lost" ? undefined : props.onNewPage;
  const { look, toggle: toggleTheme } = usePaperTheme();
  const [tools] = useState(() => createPageTools(account));
  useEffect(() => tools.getState().follow(account), [tools, account]);
  const held = useStore(tools);
  const { tool, preferences, fingerDraws } = held;
  const toolState = useMemo(() => toolStateOf(held), [held]);
  /** A copy is being made: what was written meanwhile would be in neither page for sure. */
  const [copying, setCopying] = useState(false);
  const writable = state.writable && !copying;

  const [root, setRoot] = useState<HTMLElement | null>(null);
  const surface = useRef<SurfaceHandle>(null);
  const filePicker = useRef<HTMLInputElement>(null);
  const menuAnchor = useRef<HTMLElement | null>(null);

  const isMine = useWhose(root, rock, framed);
  useQuietWriting(root, writable);

  const [phone] = useState(isPhone);
  const zoomIsAbove = useRef(false);
  const [width, setWidth] = useState(1280);
  /** `null` until the page was measured. */
  const [height, setHeight] = useState<number | null>(null);
  const [view, setView] = useState<PageView | null>(null);
  const [menu, setMenu] = useState<PageMenu | null>(null);
  const [board, setBoard] = useState<"open" | "folded" | null>(null);
  const [selection, setSelection] = useState<readonly string[]>([]);
  const [selectionBox, setSelectionBox] = useState<ScreenBox | null>(null);
  const [toast, setToast] = useState<{ readonly words: string; readonly key: number } | null>(null);
  const [spoken, setSpoken] = useState("");

  const room = headerRoom(width);
  // A switch that was there stays: it does not go from under the finger that switched it off.
  const [penOnlyAtFirst] = useState(preferences.penOnly);
  const hands = useHandSeen() || preferences.penOnly || penOnlyAtFirst;
  const railSide = preferences.leftHanded ? "right" : "left";
  const otherSide = preferences.leftHanded ? "left" : "right";
  const { pressed, onDown } = usePress();
  const fold = useFold(preferences.hideWhileWriting && board === null);

  const say = useCallback((words: string) => {
    // The same words twice in a row are still told twice.
    setSpoken((before) => (before === words ? `${words}\u00a0` : words));
  }, []);
  const tell = useCallback((words: string) => setToast({ words, key: Date.now() }), []);
  useEffect(() => {
    if (toast === null) return;
    const timer = setTimeout(() => setToast(null), TOAST_MS);
    return () => clearTimeout(timer);
  }, [toast]);

  useLayoutEffect(() => {
    if (root === null) return;
    const measure = () => {
      setWidth(root.clientWidth || 1280);
      setHeight(root.clientHeight || 800);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(root);
    return () => observer.disconnect();
  }, [root]);

  // --- history ---------------------------------------------------------------------------------------------------

  const history = useRef<PageHistory | null>(null);
  if (history.current === null) history.current = new PageHistory(model);
  const steps = history.current;
  useEffect(() => steps.follow(), [steps]);

  const commitText = useRef<(() => void) | null>(null);
  const { asked, stay, goAnyway, busyWith, isBusy, putDown, leave, canLeave } = useLeaving(
    session,
    () => commitText.current?.(),
  );
  /** What the hand does now, if it does anything. */
  const gestureNow = useRef<SurfaceGesture | null>(null);
  useEffect(
    () =>
      inHand(
        () => {
          surface.current?.finishGesture();
          return putDown();
        },
        () =>
          makesSomething(gestureNow.current) || isBusy() ? [{ key: model, kind: "page" }] : [],
      ),
    [putDown, isBusy, model],
  );
  /** Counts what the person did by hand; what ends later may ask whether they have gone on. */
  const doings = useRef(0);
  const undo = useCallback(
    (back: boolean) => {
      commitText.current?.();
      surface.current?.select([]);
      const could = back ? model.canUndo : model.canRedo;
      if (!could) return;
      if (!(back ? steps.undo() : steps.redo())) tell("Couldn’t undo that change.");
    },
    [model, steps, tell],
  );

  // --- words -----------------------------------------------------------------------------------------------------

  const [edited, setEdited] = useState<(EditedBox & { readonly key: number }) | null>(null);
  // The hint of the Text tool has done its work, and would lie over the box.
  useEffect(() => {
    if (edited !== null) setToast((now) => (now?.words === HINTS.text ? null : now));
  }, [edited]);
  const [heights] = useState(() => new Map<string, number>());
  const onHeight = useCallback(
    (id: string, height: number | null) => {
      if (height === null) heights.delete(id);
      else heights.set(id, height);
    },
    [heights],
  );
  const touch = useCallback((id: string | null) => session.touch(id), [session]);

  const openBox = useCallback(
    (id: string, at: EditedBox["at"]) => {
      const element = model.doc.elements.get(id);
      if (!writable || element?.type !== "text") return;
      commitText.current?.();
      surface.current?.select([]);
      tools.getState().choose("text");
      setEdited({ element, isNew: false, at, key: Date.now() });
    },
    [model, writable, tools],
  );

  const placeText = useCallback(
    (at: { readonly x: number; readonly y: number }) => {
      if (!writable) return;
      commitText.current?.();
      const { doc: page } = model;
      const free = page.meta.width - Math.max(0, at.x);
      const w = Math.min(TEXT_WIDTH, Math.max(LEAST_TEXT_WIDTH, Math.floor(free)));
      const { preferences: kept } = tools.getState();
      const element: TextElement = {
        type: "text",
        id: newElementId(),
        rev: 1,
        x: Math.round(Math.max(0, Math.min(page.meta.width - w, at.x))),
        ...placeAt(page, Math.round(Math.max(0, at.y - 20))),
        w,
        ink: kept.pens[kept.pen].ink,
        size: "body",
        html: "",
      };
      setEdited({ element, isNew: true, at: null, key: Date.now() });
    },
    [model, tools, writable],
  );

  useEffect(() => {
    if (!writable) commitText.current?.();
  }, [writable]);

  // --- pictures --------------------------------------------------------------------------------------------------

  const [pending, setPending] = useState<readonly Pending[]>([]);
  const [opened, setOpened] = useState<ReadonlyMap<string, string>>(new Map());
  const [troubles, setTroubles] = useState<ReadonlyMap<string, PictureTrouble>>(new Map());
  const openedUrls = useRef<string[]>([]);
  /** The page is on the screen: work that ends later belongs to nobody. */
  const here = useRef(false);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
      for (const url of openedUrls.current.splice(0)) URL.revokeObjectURL(url);
    };
  }, []);
  const onTrouble = useCallback((id: string, trouble: PictureTrouble | null) => {
    setTroubles((before) => {
      if (trouble === null && !before.has(id)) return before;
      const next = new Map(before);
      if (trouble === null) next.delete(id);
      else next.set(id, trouble);
      return next;
    });
  }, []);

  /** `at` in client coordinates, or `null` for the middle of what is on the screen. Answers whether the picture is on the page. */
  const addPicture = useCallback(
    async (file: File, at: { readonly x: number; readonly y: number } | null): Promise<boolean> => {
      if (!writable) return false;
      commitText.current?.();
      const area = root?.getBoundingClientRect();
      const from = at ?? {
        x: (area?.x ?? 0) + (area?.width ?? 0) / 2,
        y: (area?.y ?? 0) + (area?.height ?? 0) / 2,
      };
      const middle = surface.current?.toPage(from.x, from.y) ?? { x: PAGE_WIDTH / 2, y: 300 };
      // The place is remembered by its row: others may make room above it before the picture is there.
      const row = placeAt(model.doc, middle.y);
      const boxNow = (size: { readonly width: number; readonly height: number }) => {
        const { doc: page } = model;
        const known = page.bands.some((band) => band.id === row.band);
        const y = known ? topOf(page, row) : middle.y;
        return pictureBox(size, { x: middle.x, y }, page.meta.width);
      };
      const before = doings.current;
      if (!isPicture(file)) {
        tell("Couldn’t open this picture.");
        return false;
      }
      let picture: Awaited<ReturnType<typeof openPicture>>;
      try {
        picture = await openPicture(file);
      } catch (error) {
        logFailure("keeperbook.picture.open")(error);
        if (here.current) tell("Couldn’t open this picture.");
        return false;
      }
      if (!here.current) {
        URL.revokeObjectURL(picture.url);
        return false;
      }
      openedUrls.current.push(picture.url);
      const key = newElementId();
      setPending((all) => [...all, { key, box: boxNow(picture) }]);
      try {
        const src = await session.addImage(file, file.name);
        if (!here.current) return false;
        const box = boxNow(picture);
        const element: ImageElement = {
          type: "image",
          id: newElementId(),
          rev: 1,
          x: box.x,
          ...placeAt(model.doc, box.y),
          w: box.w,
          h: box.h,
          src,
          alt: "",
        };
        setOpened((all) => new Map(all).set(src, picture.url));
        const added = session.state.writable
          ? model.apply([
              { kind: "add", elements: [element] },
              ...growthFor(model.doc, box.y + box.h),
            ])
          : [];
        if (added.length === 0) {
          tell("Couldn’t add this picture.");
          return false;
        }
        touch(element.id);
        // Somebody who went on writing keeps the pen; the picture waits to be chosen.
        if (doings.current !== before || commitText.current !== null) return true;
        tools.getState().choose("lasso");
        surface.current?.select([element.id]);
        return true;
      } catch (error) {
        logFailure("keeperbook.picture.add")(error);
        if (here.current) tell("Couldn’t add this picture.");
        return false;
      } finally {
        if (here.current) setPending((all) => all.filter((one) => one.key !== key));
      }
    },
    [model, session, root, tools, touch, tell, writable],
  );

  /** Pictures, and copies from another page, that are on their way here. */
  const [coming, setComing] = useState(0);
  const onComing = useCallback(
    (all: Promise<boolean>) => {
      setComing((n) => n + 1);
      const ended = () => {
        if (here.current) setComing((n) => n - 1);
      };
      busyWith(all, (came) => came).then(ended, ended);
    },
    [busyWith],
  );

  /** What only this window has: ink its device refused to keep, a picture that is not stored yet. */
  const unkept = state.notice === "device_failed" || coming > 0;
  useUnkeptFile(unkept, model, "page");
  const { onHolds } = props;
  useEffect(() => onHolds?.({ canLeave, unkept }), [onHolds, canLeave, unkept]);
  useEffect(() => () => onHolds?.(null), [onHolds]);

  // On the window and first: the river and other views read pasted files there too.
  useEffect(() => {
    const onPaste = (event: ClipboardEvent) => {
      const { target } = event;
      if (!isMine(target)) return;
      const [file] = event.clipboardData?.files ?? [];
      if (file === undefined) return;
      // Office programs send a picture of the words with the words: somebody who types wants the words.
      if (isTyping(target) && event.clipboardData?.getData("text/plain")) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      onComing(addPicture(file, null));
    };
    window.addEventListener("paste", onPaste, true);
    return () => window.removeEventListener("paste", onPaste, true);
  }, [isMine, addPicture, onComing]);

  // --- menus and tools -------------------------------------------------------------------------------------------

  const openMenu = useCallback((next: PageMenu, button: HTMLElement | null) => {
    commitText.current?.();
    if (button !== null) menuAnchor.current = button;
    setMenu((present) => (present === next ? null : next));
  }, []);
  const closeMenu = useCallback(() => setMenu(null), []);

  const switchPenOnly = useCallback(
    (on: boolean) => {
      tools.getState().setPenOnly(on);
      tell(on ? `${PEN_ONLY} on` : `${PEN_ONLY} off`);
    },
    [tools, tell],
  );

  const switchFingerDraws = useCallback(
    (on: boolean) => {
      tools.getState().setFingerDraws(on);
      tell(on ? "Finger drawing on" : "Finger drawing off");
    },
    [tools, tell],
  );

  const chooseTool = useCallback(
    (next: ToolId, button: HTMLElement | null) => {
      doings.current += 1;
      if (next === "picture") {
        closeMenu();
        filePicker.current?.click();
        return;
      }
      if (next === tools.getState().tool && WITH_SETTINGS.has(next)) {
        openMenu(next as PageMenu, button);
        return;
      }
      commitText.current?.();
      closeMenu();
      surface.current?.select([]);
      tools.getState().choose(next);
      const hint = HINTS[next];
      if (hint === undefined) say(TOOL_NAMES[next]);
      else tell(hint);
    },
    [tools, closeMenu, openMenu, say, tell],
  );

  const choosePen = useCallback(
    (slot: number) => {
      doings.current += 1;
      commitText.current?.();
      closeMenu();
      surface.current?.select([]);
      tools.getState().choosePen(slot);
      say(`Pen ${slot + 1}`);
    },
    [tools, closeMenu, say],
  );

  const setPaper = (template: PageTemplate) => {
    closeMenu();
    const { meta } = model.doc;
    if (template === meta.template) return;
    const wide =
      template === "board" || (meta.width > PAGE_WIDTH && reachesPast(model.doc, PAGE_WIDTH));
    const next = wide ? BOARD_WIDTH : PAGE_WIDTH;
    surface.current?.select([]);
    model.apply({ kind: "meta", meta: { template, width: next } });
    if (wide && template !== "board") tell("Kept the board wide to show all your work.");
  };

  // A page that became wider or narrower is shown whole once.
  const shownWidth = useRef(doc.meta.width);
  useEffect(() => {
    if (shownWidth.current === doc.meta.width) return;
    shownWidth.current = doc.meta.width;
    surface.current?.fitWidth();
  }, [doc.meta.width]);

  /** The room the board was asked for in. */
  const cameFrom = useRef<FileRoom | null>(null);
  const enterBoard = () => {
    closeMenu();
    // A board is shown to others: it takes the window if it can have it.
    if (stand?.rooms.includes("full")) {
      cameFrom.current = stand.room;
      fileFrame?.requestRoom("full");
    }
    setBoard("open");
  };
  const leaveBoard = useCallback(() => {
    const { tool: present, before, choose } = tools.getState();
    if (present === "pointer") choose(before);
    setBoard(null);
    if (cameFrom.current === "stone") fileFrame?.requestRoom("stone");
    cameFrom.current = null;
  }, [tools, fileFrame]);

  const [noticeAtTop, setNoticeAtTop] = useState(false);
  const strip = useRef<HTMLDivElement>(null);
  /** Something is written at this height of the window: a notice that is near goes to the other edge. */
  const clearNotice = useCallback(
    (clientY: number) => {
      if (root === null) return;
      const y = clientY - root.getBoundingClientRect().y;
      const least =
        NOTICE_REACH +
        (zoomIsAbove.current ? ZOOM_ROW : 0) +
        Math.max(0, (strip.current?.offsetHeight ?? 0) - 52);
      const low = y > root.clientHeight - least;
      const high = y < least;
      if (low && high) setNoticeAtTop(y > root.clientHeight / 2);
      else if (low || high) setNoticeAtTop(low);
    },
    [root],
  );
  const onGesture = useCallback(
    (gesture: SurfaceGesture | null) => {
      if (gesture !== null) {
        if (makesSomething(gesture)) workBegan();
        doings.current += 1;
        closeMenu();
      }
      // The tools fold when something was done, not under it.
      if (gesture === null && makesSomething(gestureNow.current)) {
        setBoard((present) => (present === "open" ? "folded" : present));
      }
      gestureNow.current = gesture;
    },
    [closeMenu],
  );
  // The surface tells where a new box is put; a box that is there already is opened here.
  const openTapped = useCallback(
    (id: string, at: { readonly x: number; readonly y: number }) => {
      clearNotice(at.y);
      openBox(id, at);
    },
    [clearNotice, openBox],
  );

  const changeRows = useCallback(
    (rows: number) => {
      const done = surface.current?.changeRows(rows) ?? 0;
      if (done === 0 && rows < 0) tell("Only empty rows can be removed.");
    },
    [tell],
  );

  // --- people ----------------------------------------------------------------------------------------------------

  const signs = useRef<ReadonlyMap<string, PeerSign>>(new Map());
  const people = useMemo(() => {
    const now = peopleOf(state.peers, signs.current);
    signs.current = now.signs;
    return now.people;
  }, [state.peers]);
  const present = useRef(people);
  useEffect(() => {
    const before = present.current;
    present.current = people;
    const joined = people.filter((one) => !before.some((old) => old.actorId === one.actorId));
    const left = before.filter((old) => !people.some((one) => one.actorId === old.actorId));
    const words = [
      ...joined.map((one) => `${one.name} joined.`),
      ...left.map((one) => `${one.name} left.`),
    ];
    if (words.length > 0) say(words.join(" "));
  }, [people, say]);
  const known = useMemo(
    () =>
      new Set(
        people
          .filter((one) => one.elementId !== null && doc.elements.has(one.elementId))
          .map((one) => one.actorId),
      ),
    [people, doc],
  );
  const goTo = (person: Person) => {
    if (person.elementId !== null) surface.current?.scrollToElement(person.elementId);
  };

  // --- what the page says ----------------------------------------------------------------------------------------

  const [dismissed, setDismissed] = useState<Notice["kind"] | null>(null);
  const [busy, setBusy] = useState<ReadonlySet<NoticeAction>>(new Set());
  const { save: saveState } = state;
  const hereWords = saveState === "offline" ? lampWords(state) : null;
  // What the session has to tell comes first; the page's own waits behind it.
  const said = pageNotice(state);
  const told =
    (reading && said !== null && TO_A_WRITER.has(said.kind) ? null : said) ??
    (doc.unread.size > 0 ? UNREAD_NOTICE : null);
  // Put away until something else is told: passing the same mark again is told again.
  if (dismissed !== null && dismissed !== told?.kind) setDismissed(null);

  const found = told === null || dismissed === told.kind ? null : told;
  const can = (action: NoticeAction) =>
    action === "copy"
      ? props.onSaveCopy !== undefined
      : (action !== "new_page" && action !== "continue") || onNewPage !== undefined;
  const notice =
    found === null || found.actions.every(can)
      ? found
      : { ...found, actions: found.actions.filter(can) };

  useEffect(() => {
    if (hereWords !== null) say(hereWords);
  }, [hereWords, say]);

  /** Runs what a button promises; when it fails, the page says so and stays as it is. */
  const attempt = async (work: () => void | Promise<void>) => {
    commitText.current?.();
    try {
      await work();
    } catch (error) {
      logFailure("keeperbook.page")(error);
      tell("That did not work. Your page is still open here.");
    }
  };
  const goOn = (title: (page: string) => string | null) =>
    leave(async () => {
      // Read now: the page may have another name or paper than when this was asked for.
      const { meta } = model.doc;
      await onNewPage?.({ template: meta.template, title: title(meta.title) });
    });
  const copy = async () => {
    commitText.current?.();
    setCopying(true);
    try {
      await props.onSaveCopy?.();
    } finally {
      if (here.current) setCopying(false);
    }
  };
  /** `shown`: the notice the button stood in, which may not be the newest any more. */
  const act = (action: NoticeAction, shown: Notice["kind"]) => {
    if (action === "keep" || action === "close") {
      setDismissed(shown);
      return;
    }
    setBusy((all) => new Set(all).add(action));
    void attempt(() => {
      if (action === "copy") return copy();
      if (action === "retry") return session.retry();
      return goOn(continuedTitle);
    }).then(() =>
      setBusy((all) => {
        const next = new Set(all);
        next.delete(action);
        return next;
      }),
    );
  };

  /** A notice that was there when the pen came down. */
  const stays = useRef<Notice["kind"] | null>(null);
  if (!fold.writing) stays.current = notice?.kind ?? null;
  // A fault in sight stays in sight; everything else waits until the pen is up.
  const shownNotice =
    !fold.writing || (notice?.tone === "fault" && stays.current === notice.kind) ? notice : null;
  // A notice whose button is held down keeps that button and what it means; what the strip says is the newest.
  const buttonsOf = useRef<Notice | null>(null);
  const heldStrip = pressed !== null && strip.current?.contains(pressed) === true;
  if (!heldStrip) buttonsOf.current = shownNotice;
  const buttons = buttonsOf.current;

  // --- keys ------------------------------------------------------------------------------------------------------

  const back = useCallback((): boolean => {
    if (surface.current?.cancelGesture()) return true;
    if (menu !== null) closeMenu();
    else if (commitText.current !== null) commitText.current();
    else if (selection.length > 0) surface.current?.select([]);
    else if (board !== null) leaveBoard();
    else return false;
    return true;
  }, [menu, selection, board, closeMenu, leaveBoard]);

  const close = useCallback(() => {
    if (onClose !== undefined) void leave(onClose);
  }, [onClose, leave]);
  useImperativeHandle(
    ref,
    () => ({
      back: () => {
        // The hand beside the pen can cause Android's Back: what is being written stays, and nothing else happens.
        if (surface.current?.penIsDown()) return true;
        if (back()) return true;
        if (onClose === undefined) return false;
        // The page goes by itself, once it knows that everything is kept.
        close();
        return true;
      },
      leave,
    }),
    [back, close, leave, onClose],
  );

  const button = useCallback(
    (id: string): HTMLElement | null =>
      [root, rock]
        .map((place) => place?.querySelector<HTMLElement>(`[data-tool="${id}"]`))
        .find((one) => one != null) ?? null,
    [root, rock],
  );
  /** `true` when the key was for the page. */
  const onKey = (event: KeyboardEvent): boolean => {
    if (event.isComposing || event.defaultPrevented) return false;
    if (event.key === "Escape") {
      if (!back()) {
        // Not the page's to close: the surface around it takes the key.
        if (onClose === undefined) return false;
        close();
      }
      return true;
    }
    if (isTyping(event.target)) return false;
    fold.reveal();
    const key = event.key.toLowerCase();
    if (event.ctrlKey || event.metaKey) {
      if (event.altKey || (key !== "z" && key !== "y")) return false;
      undo(key === "z" && !event.shiftKey);
      return true;
    }
    if (event.altKey || menu !== null) return false;
    if ((key === "delete" || key === "backspace") && selection.length > 0) {
      if (writable) surface.current?.deleteSelection();
      return true;
    }
    if (key === "+" || key === "=" || key === "-") {
      zoomBy(surface.current, view, key === "-");
      return true;
    }
    if (key === "0") {
      surface.current?.fitWidth();
      return true;
    }
    if (!writable) return false;
    if (key === "1" || key === "2" || key === "3") {
      choosePen(Number(key) - 1);
      return true;
    }
    if (key === "enter" && tool === "text" && event.target instanceof HTMLElement) {
      if (event.target.closest("button") !== null || view === null) return false;
      placeText({ x: view.x + 100 / view.scale, y: view.y + 140 / view.scale });
      return true;
    }
    const next = SHORTCUTS[key];
    if (next === undefined || event.repeat) return false;
    chooseTool(next, button(next));
    return true;
  };
  const latestKey = useRef(onKey);
  latestKey.current = onKey;
  useEffect(() => {
    // On the window and first: the surface and the shell around the page have keys of their own, and an undo that
    // went past the page would take back one letter of a word.
    const onKeyDown = (event: KeyboardEvent) => {
      const { target } = event;
      const inMenu =
        event.key === "Escape" &&
        target instanceof Element &&
        target.closest("[data-keeperbook-chrome]") !== null;
      if (!isMine(target) && !inMenu) return;
      if (latestKey.current(event)) event.preventDefault();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [isMine]);

  /** In a frame the paper comes once it is known what the writing bar leaves of it: a size that changed would move the page. */
  const ready = !framed || height !== null;
  const focusPage = () =>
    root?.querySelector<HTMLElement>('[aria-label="Writing area"]')?.focus({ preventScroll: true });
  // The keys of the page work from the first moment. On the map somebody may have gone on to something else while it opened.
  // biome-ignore lint/correctness/useExhaustiveDependencies: once, when the page is there
  useEffect(() => {
    if (root === null || !ready) return;
    const { activeElement: on } = document;
    const free = on === null || on.contains(root) || on.closest("[inert]") !== null;
    if (root.contains(on) || (framed && !free)) return;
    focusPage();
  }, [root, ready]);
  // What had the focus may have gone with the other room, and the frame gives it to what is around the page then.
  // biome-ignore lint/correctness/useExhaustiveDependencies: only another room asks this
  useEffect(() => {
    if (stand !== null && root !== null && document.activeElement?.contains(root)) focusPage();
  }, [stand?.room, stand?.tools]);

  // With the board the bars go and come, and the button that had the focus with them: the next key would be nobody's.
  const showed = useRef(board);
  // biome-ignore lint/correctness/useExhaustiveDependencies: when the board comes or goes
  useEffect(() => {
    if (showed.current === board) return;
    showed.current = board;
    const { activeElement: on } = document;
    if (on === null || on.contains(root)) focusPage();
  }, [board]);

  /** `null` when it is done, else the newer name somebody gave it. Whoever writes the file compares, and only then writes. */
  const rename = async (title: string, over: string): Promise<string | null> => {
    if (props.onRename !== undefined) return await props.onRename(title, over);
    const now = model.doc.meta.title;
    if (now !== title && now !== over) return now;
    if (now !== title) model.apply({ kind: "meta", meta: { title } });
    return null;
  };

  // --- the list of the page --------------------------------------------------------------------------------------

  const [linksOf, setLinksOf] = useState<string | null>(null);
  const addresses = useMemo(() => {
    const element = linksOf === null ? undefined : doc.elements.get(linksOf);
    return element?.type === "text" ? linksIn(element.html) : [];
  }, [linksOf, doc]);
  const showLinks = (id: string, button: HTMLElement | null) => {
    setLinksOf(id);
    openMenu("links", button);
  };

  const elementsOf = (ids: readonly string[]): PageElement[] =>
    ids.flatMap((id) => model.doc.elements.get(id) ?? []);
  const replace = (elements: readonly PageElement[]) => {
    if (elements.length === 0) return;
    let bottom = 0;
    for (const element of elements) {
      const box = boxOf(model.doc, element, heights);
      bottom = Math.max(bottom, box.y + box.h);
    }
    const ops: PageOp[] = [{ kind: "replace", elements }, ...growthFor(model.doc, bottom)];
    model.apply(ops);
    touch(elements[0].id);
  };

  const texts: TextElement[] = [];
  const images: ImageElement[] = [];
  for (const element of doc.elements.values()) {
    if (element.type === "text") texts.push(element);
    else if (element.type === "image") images.push(element);
  }
  const editing = edited !== null;
  const single = selection.length === 1 ? doc.elements.get(selection[0]) : undefined;
  const hidden = fold.folded;
  const boardOn = board !== null;
  // A menu whose button went away hangs from the one that took its place, or from More; in a frame these are the frame's.
  useLayoutEffect(() => {
    if (menu === null || menuAnchor.current?.isConnected) return;
    const more = root?.querySelector<HTMLElement>('[data-menu="more"]');
    menuAnchor.current = button(menu) ?? more ?? root;
  });

  const moreActs: MoreActs = {
    onBoard: enterBoard,
    onNewPage:
      onNewPage &&
      (() => {
        closeMenu();
        void attempt(() => goOn(() => null));
      }),
    onTheme: () => {
      closeMenu();
      toggleTheme();
    },
    onFingerDraws: (on) => {
      closeMenu();
      switchFingerDraws(on);
    },
    onPenOnly: (on) => {
      closeMenu();
      switchPenOnly(on);
    },
    onPrefer: (change) => {
      tools.getState().prefer(change);
      closeMenu();
    },
  };

  // --- in a frame ------------------------------------------------------------------------------------------------

  /** The way off the board is on the bar, for whoever only reads too. */
  const hasRail = !reading || boardOn;
  const railNeeds = railHeight({ penOnly: preferences.penOnly, hands });
  const railPlace: RailPlace =
    rock !== null ? "rock" : phone || (onStone && (height ?? 0) < railNeeds) ? "along" : "page";
  const header = !boardOn && !framed;
  /** On the stone zoom is in the frame's bar, so that the whole small sheet can be written on. */
  const zoomStrip = !boardOn && !onStone;
  /** A phone held upright has no room for zoom beside the lying bar. */
  const barAtFoot = hasRail && railPlace === "along";
  const zoomAbove = zoomStrip && barAtFoot && width < railNeeds + ZOOM_WIDTH + NOTCHES;
  zoomIsAbove.current = zoomAbove;
  const clear: Clear = {
    header,
    zoom: zoomStrip && (zoomAbove ? "above" : "foot"),
    rail: railPlace === "rock" || !hasRail ? null : railPlace === "along" ? "bottom" : railSide,
  };
  const clearTop = header ? 64 : 12;
  const clearFoot = barAtFoot && !onStone ? FOOT_BAR : 0;
  /**
   * A bar that finds no place on the rock takes one of the small sheet instead of lying over it, and so it does on a tablet
   * held upright and at a phone's foot. In a wider window the page's own margin is wider than the bar.
   */
  const upright = width >= PHONE_BELOW && width < MARGIN_FROM;
  const beside = (onStone || upright || phone) && !boardOn ? clear.rail : null;

  // Another room shows the same middle of the page; whoever was at its top is at its top again.
  const roomNow = stand?.room;
  const wasAtTop = useRef<{ readonly fit: number } | null>(null);
  const latestView = useRef(view);
  latestView.current = view;
  // biome-ignore lint/correctness/useExhaustiveDependencies: only another room asks this
  useLayoutEffect(() => {
    const now = latestView.current;
    wasAtTop.current = now !== null && now.y <= 0 ? { fit: now.fit } : null;
  }, [roomNow]);
  useEffect(() => {
    const before = wasAtTop.current;
    if (before === null || view === null || view.fit === before.fit) return;
    wasAtTop.current = null;
    if (view.y > 0) surface.current?.scrollBy(0, Number.MIN_SAFE_INTEGER);
  }, [view]);

  useSaid(fileFrame, {
    canLeave,
    busy: fold.writing,
    // Nothing but the page on the wall: the way out is the board's own.
    bare: boardOn,
    state: save,
    people: people.map((person) => {
      const { ink } = person.sign;
      return {
        id: person.actorId,
        name: headerName(person),
        ink: { light: inkColor(ink, "light"), dark: inkColor(ink, "dark") },
        sign: <PersonSign sign={person.sign} colour="currentColor" />,
      };
    }),
    onPeople: (anchor) => openMenu("people", anchor),
    title: {
      text: doc.meta.title,
      rename: writable ? (anchor) => openMenu("rename", anchor) : undefined,
    },
    tools: hasRail ? { edge: railSide, label: "Writing tools" } : null,
    controls: [
      ...barControls({
        reading,
        writable,
        canUndo: model.canUndo,
        canRedo: model.canRedo,
        percent: zoomStrip ? null : percentOf(view),
        paper: TEMPLATES[doc.meta.template].name,
        menu,
        onUndo: undo,
        onZoom: (out) => zoomBy(surface.current, view, out),
        onFit: () => surface.current?.fitWidth(),
        onMenu: openMenu,
      }),
      ...moreControls({
        dark: look.dark,
        reading,
        writable,
        fingerDraws,
        hands,
        preferences,
        onMenu: openMenu,
        ...moreActs,
      }),
    ],
  });

  const menuProps = { anchor: menuAnchor, onClose: closeMenu };
  const holes = useHoles(hidden, [
    menu,
    board,
    room,
    railSide,
    railPlace,
    selectionBox,
    editing,
    shownNotice?.kind,
    noticeAtTop,
  ]);

  const rail = hasRail && (
    <Rail
      tool={tool}
      preferences={preferences}
      side={railSide}
      place={railPlace}
      aside={zoomStrip && barAtFoot && !zoomAbove}
      header={header}
      night={onStone}
      hidden={hidden}
      writable={writable}
      board={board}
      canUndo={writable && model.canUndo}
      canRedo={writable && model.canRedo}
      onTool={chooseTool}
      onPen={choosePen}
      hands={hands}
      onPenOnly={switchPenOnly}
      onUndo={() => undo(true)}
      onRedo={() => undo(false)}
      onLeaveBoard={leaveBoard}
      onUnfold={() => setBoard("open")}
    />
  );

  return (
    <PageLookProvider value={look}>
      <PressingProvider value={pressed !== null}>
        {/* biome-ignore lint/a11y/noStaticElementInteractions: drops anywhere on the page end here */}
        <div
          ref={setRoot}
          data-keeperbook-page=""
          className={cn(
            "relative isolate size-full min-w-0 flex-1 select-none overflow-clip bg-(--kb-desk) text-foreground",
            className,
          )}
          style={look.style}
          onFocusCapture={(event) => {
            if (event.target.closest("[data-keeperbook-chrome]") !== null) fold.reveal();
          }}
          onPointerDownCapture={(event) => {
            // Also from a menu, which is drawn elsewhere.
            onDown(event.target);
            const { target } = event;
            if (!(target instanceof Element)) return;
            if (!editing || !root?.contains(target)) return;
            const onPaper = target.closest('[aria-label="Writing area"]') !== null;
            // The palm beside a pen that writes words.
            if (preferences.penOnly && onPaper && isIdleTouch(event.pointerType, target)) return;
            const own = target.closest(
              '[data-text-bar], [data-keeperbook-stays], [role="textbox"]',
            );
            if (own === null) commitText.current?.();
          }}
          onPointerMove={(event) => {
            if (event.pointerType !== "mouse" || event.buttons !== 0 || !hidden || root === null)
              return;
            const area = root.getBoundingClientRect();
            const fromRail = barAtFoot
              ? area.bottom - event.clientY
              : railSide === "left"
                ? event.clientX - area.x
                : area.right - event.clientX;
            if ((header && event.clientY - area.y < 52) || fromRail < 68) fold.reveal();
          }}
          onDragOver={(event) => {
            // An address dropped here would lead the window away. Words may be dropped where one writes.
            if (event.dataTransfer.types.includes("Files") || !isTyping(event.target)) {
              event.preventDefault();
            }
          }}
          onDrop={(event) => {
            const file = event.dataTransfer.files[0];
            if (file === undefined && isTyping(event.target)) return;
            event.preventDefault();
            event.stopPropagation();
            if (file !== undefined)
              onComing(addPicture(file, { x: event.clientX, y: event.clientY }));
          }}
        >
          {header && (
            <PageHeader
              room={room}
              hidden={hidden}
              title={doc.meta.title}
              notebookName={notebookName}
              paper={TEMPLATES[doc.meta.template].name}
              dark={look.dark}
              writable={writable}
              canUndo={writable && model.canUndo}
              canRedo={writable && model.canRedo}
              save={save}
              people={people}
              menu={menu}
              onShelf={onClose === undefined ? undefined : close}
              fromRiver={props.fromRiver}
              onMenu={openMenu}
              onUndo={() => undo(true)}
              onRedo={() => undo(false)}
              onTheme={toggleTheme}
            />
          )}
          {rock === null ? rail : rail && createPortal(rail, rock)}
          <div
            className={cn(
              "absolute inset-0",
              header && "top-[calc(52px+var(--safe-top))]",
              beside === "bottom" &&
                (onStone ? "bottom-[60px]" : "bottom-[calc(60px+var(--safe-bottom))]"),
              beside === "left" && "left-[76px]",
              beside === "right" && "right-[76px]",
            )}
          >
            <WetInkHolesContext value={holes}>
              {ready && (
                <PageSurface
                  ref={surface}
                  model={model}
                  writable={writable}
                  tools={toolState}
                  isMine={isMine}
                  peers={state.peers}
                  railSide={railSide}
                  onWriting={fold.onWriting}
                  onPenSeen={() => tools.getState().setFingerDraws(false)}
                  onSelection={(ids) => {
                    setSelection(ids);
                    if (ids.length > 0) {
                      say(ids.length === 1 ? "1 item selected." : `${ids.length} items selected.`);
                    }
                  }}
                  onSelectionBounds={setSelectionBox}
                  onSelectionLost={() => tell("This selection changed. Select it again.")}
                  onSay={tell}
                  onNib={({ y }) => clearNotice(y)}
                  onGesture={onGesture}
                  onRoom={(rows) => say(rowsWords(rows))}
                  onView={setView}
                  onTouch={touch}
                  onComing={onComing}
                  onPlaceText={placeText}
                  front={
                    <>
                      {menu === "people" && (
                        <PeoplePlaces people={people} doc={doc} view={view} width={width} />
                      )}
                      {[...troubles.values()].map((trouble) => {
                        const element = doc.elements.get(trouble.id);
                        if (element?.type !== "image") return null;
                        return (
                          <TroubleBox
                            key={trouble.id}
                            box={boxOf(doc, element, heights)}
                            scale={view?.scale ?? 1}
                            alt={element.alt}
                            trouble={trouble}
                          />
                        );
                      })}
                      {edited !== null && root !== null && (
                        <TextEditor
                          key={edited.key}
                          box={edited}
                          model={model}
                          history={steps}
                          view={view}
                          chrome={root}
                          clearTop={clearTop}
                          clearFoot={clearFoot}
                          commit={commitText}
                          onTouch={touch}
                          onId={(id) =>
                            setEdited((now) => now && { ...now, element: { ...now.element, id } })
                          }
                          onHeight={onHeight}
                          onDone={() => {
                            const focused = document.activeElement;
                            const own =
                              focused?.closest('[data-text-bar], [role="textbox"]') ?? null;
                            setEdited(null);
                            // The keys go on to the page, unless somebody went elsewhere.
                            if (own !== null) focusPage();
                          }}
                        />
                      )}
                    </>
                  }
                >
                  {images.map((element) => (
                    <Picture
                      key={`${element.id} ${element.src}`}
                      element={element}
                      top={topOf(doc, element)}
                      session={session}
                      opened={opened.get(element.src)}
                      asking={state.save}
                      onTrouble={onTrouble}
                    />
                  ))}
                  {pending.map(({ key, box }) => (
                    <PendingPicture key={key} box={box} />
                  ))}
                  {texts.map((element) =>
                    element.id === edited?.element.id ? null : (
                      <TextBox
                        key={element.id}
                        element={element}
                        top={topOf(doc, element)}
                        opens={tool === "text" && writable}
                        onOpen={openTapped}
                        onHeight={onHeight}
                      />
                    ),
                  )}
                </PageSurface>
              )}
            </WetInkHolesContext>
          </div>
          {zoomStrip && (
            <ZoomStrip
              view={view}
              hidden={hidden}
              side={otherSide}
              bar={!barAtFoot ? null : zoomAbove ? "above" : "beside"}
              onZoom={(out) => zoomBy(surface.current, view, out)}
              onFit={() => surface.current?.fitWidth()}
            />
          )}
          {boardOn && people.length > 0 && (
            <ul
              aria-label="People"
              data-keeperbook-chrome=""
              className={cn(
                "pointer-events-none absolute top-[calc(12px+var(--safe-top))] z-10 flex max-w-[calc(100%-100px)] flex-wrap gap-x-4 rounded-xl border border-border bg-card px-3 py-[5px] font-medium text-display leading-normal tracking-normal",
                otherSide === "right"
                  ? "right-[calc(12px+var(--safe-right))]"
                  : "left-[calc(12px+var(--safe-left))]",
              )}
            >
              {people.map((person) => (
                <li
                  key={person.actorId}
                  className="flex items-center gap-1.5"
                  style={{ color: pageColor(person.sign.ink) }}
                >
                  <PersonSign sign={person.sign} />
                  {person.short}
                </li>
              ))}
            </ul>
          )}

          {selectionBox !== null && selection.length > 0 && !editing && writable && (
            <FloatingBar
              label="Selection"
              target={selectionBox}
              clearTop={clearTop}
              clearFoot={clearFoot}
            >
              {single?.type === "text" && linksIn(single.html).length > 0 && (
                <ChromeButton
                  label="Links"
                  aria-haspopup="dialog"
                  aria-expanded={menu === "links"}
                  onClick={(event) => showLinks(single.id, event.currentTarget)}
                >
                  Links
                </ChromeButton>
              )}
              {single?.type === "text" && (
                <ChromeButton label="Edit text" onClick={() => openBox(single.id, null)}>
                  Edit text
                </ChromeButton>
              )}
              <ChromeButton label="Duplicate" onClick={() => surface.current?.duplicateSelection()}>
                Duplicate
              </ChromeButton>
              <ChromeButton label="Delete" onClick={() => surface.current?.deleteSelection()}>
                Delete
              </ChromeButton>
              <ChromeButton label="Close" onClick={() => surface.current?.select([])}>
                <Icon name="close" />
              </ChromeButton>
            </FloatingBar>
          )}

          {buttons !== null && (
            <NoticeStrip
              ref={strip}
              tone={shownNotice?.tone ?? null}
              words={shownNotice?.words ?? save.words}
              actions={buttons.actions}
              writing={fold.writing}
              atTop={noticeAtTop}
              clear={clear}
              busy={busy}
              onAction={(action) => act(action, buttons.kind)}
            />
          )}

          <div
            role="status"
            className={cn(
              "pointer-events-none absolute inset-x-0 z-30 flex justify-center",
              // The small sheet has its notices and the selection's buttons at its foot.
              onStone
                ? "top-3"
                : zoomAbove
                  ? "bottom-[calc(132px+var(--safe-bottom))]"
                  : barAtFoot
                    ? "bottom-[calc(76px+var(--safe-bottom))]"
                    : "bottom-[calc(20px+var(--safe-bottom))]",
            )}
          >
            {toast !== null && (
              <span
                key={toast.key}
                className="max-w-[55%] rounded-sm bg-foreground px-4 py-2.5 text-background text-sm"
              >
                {toast.words}
              </span>
            )}
          </div>
          <div role="status" className="sr-only">
            {spoken}
          </div>
          <input
            ref={filePicker}
            type="file"
            accept={PICTURE_TYPES.join(",")}
            aria-label="Picture"
            tabIndex={-1}
            hidden
            onChange={(event) => {
              const file = event.target.files?.[0];
              event.target.value = "";
              if (file !== undefined) onComing(addPicture(file, null));
            }}
          />

          {asked !== null && (
            <LeaveDialog
              why={asked.why}
              onStay={stay}
              onLeave={() => {
                const go = goAnyway();
                if (go !== null) void attempt(go);
              }}
            />
          )}

          {menu !== null && (
            <ChromePopover
              key={menu}
              title={MENU_TITLES[menu]}
              beside={
                RAIL_MENUS.has(menu) ? (railPlace === "along" ? "top" : otherSide) : undefined
              }
              fromStart={framed && menu === "rename"}
              icon={menu === "pen" ? "pen" : undefined}
              {...menuProps}
            >
              {menu === "pen" && (
                <PenPanel
                  preferences={preferences}
                  onPen={(slot) => {
                    tools.getState().choosePen(slot);
                    say(`Pen ${slot + 1}`);
                  }}
                  onEdit={tools.getState().editPen}
                  onPrefer={tools.getState().prefer}
                  onPenOnly={hands ? switchPenOnly : undefined}
                  finger={{ on: fingerDraws, onChange: switchFingerDraws }}
                />
              )}
              {menu === "marker" && <MarkerPanel />}
              {menu === "eraser" && (
                <EraserPanel
                  mode={preferences.eraser}
                  onMode={(eraser) => {
                    tools.getState().prefer({ eraser });
                    closeMenu();
                  }}
                />
              )}
              {menu === "room" && <RoomPanel onRows={changeRows} />}
              {menu === "paper" && <PaperPanel template={doc.meta.template} onChoose={setPaper} />}
              {menu === "people" && <PeoplePanel people={people} known={known} onGoTo={goTo} />}
              {menu === "rename" && (
                <RenamePanel
                  title={doc.meta.title}
                  present={() => model.doc.meta.title}
                  onDone={closeMenu}
                  // Its answer is the newer name somebody else gave it: then this one was not taken.
                  onRename={(title, over) =>
                    busyWith(rename(title, over), (newer) => newer === null)
                  }
                />
              )}
              {menu === "more" && (
                <MorePanel
                  room={room}
                  dark={look.dark}
                  writable={writable}
                  canRedo={writable && model.canRedo}
                  fingerDraws={fingerDraws}
                  hands={hands}
                  preferences={preferences}
                  onPeople={() => openMenu("people", null)}
                  onContents={() => openMenu("contents", null)}
                  onRedo={() => {
                    closeMenu();
                    undo(false);
                  }}
                  {...moreActs}
                />
              )}
              {menu === "links" && (
                <LinksPanel
                  addresses={addresses}
                  onOpen={(address) => {
                    closeMenu();
                    const open = async () => {
                      const refusal = await openAddress(address);
                      if (refusal !== null && here.current) tell(refusal);
                    };
                    // A keeper address leads to another view, and away from this page.
                    void (/^keeper:/i.test(address) ? leave(open) : open());
                  }}
                />
              )}
              {menu === "contents" && (
                <ContentsPanel
                  doc={doc}
                  model={model}
                  onLost={() => {
                    surface.current?.select([]);
                    tell("This selection changed. Select it again.");
                  }}
                  onLinks={(id) => showLinks(id, null)}
                  writable={writable}
                  onSelect={(item) => {
                    surface.current?.select(item.ids);
                    surface.current?.scrollToElement(item.ids[0]);
                  }}
                  onMove={(ids, dx, dy) =>
                    replace(moved(model.doc, elementsOf(ids), heights, dx, dy))
                  }
                  onResize={(ids, larger) =>
                    replace(resized(model.doc, elementsOf(ids), heights, larger ? 1.1 : 1 / 1.1))
                  }
                  onDuplicate={(ids) => {
                    surface.current?.select(ids);
                    surface.current?.duplicateSelection();
                  }}
                  onDelete={(ids) => model.apply({ kind: "remove", ids })}
                  onDescribe={(id, words, over) => {
                    const now = model.doc.elements.get(id);
                    if (now?.type !== "image" || now.alt === words) return null;
                    if (now.alt !== over) return now.alt;
                    replace([{ ...now, alt: words }]);
                    return null;
                  }}
                  onEdit={(id) => {
                    closeMenu();
                    openBox(id, null);
                  }}
                  onRows={changeRows}
                />
              )}
            </ChromePopover>
          )}
        </div>
      </PressingProvider>
    </PageLookProvider>
  );
}
