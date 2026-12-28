/**
 * The bar over an open file: the way back, whether it is kept, what can be done, then its title with who
 * else is in it. Two calm lines on the stone, one in the full room. Everything in it is said by the file's
 * host and its viewer (`frame-store.ts`); the bar itself knows the way back, the room and More.
 */
import { ArrowLeft, Maximize2, Minimize2, MoreHorizontal } from "lucide-react";
import {
  type KeyboardEvent,
  useEffect,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { Lamp } from "@/components/ui/lamp";
import { cn } from "@/lib/utils";
import type { FileControl, FilePerson, FileRoom } from "@/lib/viewers/file-frame";
import type { RiverMenuEntry, RiverMenuState } from "../context-menu";
import { RiverContextMenu } from "../river-menu";
import { fitControls, isPress, shownPress, TITLE_ROOM } from "./fit-controls";
import type { FrameStore } from "./frame-store";

export interface FrameFileControl extends FileControl {
  /** Optional activation handler preserving keyboard vs pointer origin (story 3.4). */
  runWithMeta?(button: HTMLElement, meta: { keyboard: boolean }): void;
}

export interface FileBarProps {
  store: FrameStore;
  room: FileRoom;
  rooms: readonly FileRoom[];
  /** How wide it is on the stone, in pixels. */
  width: number;
  /** What the file is called until its host says more. */
  title: string;
  /** Where the way back leads. */
  back: string;
  /** Whether a pointer is down in the file: the bar stays as it is until it is up. */
  isDown(): boolean;
  onBack(): void;
  onRoom(room: FileRoom): void;
  /** Where the views of a text go. */
  onViews(slot: HTMLElement | null): void;
  /** Optional frame-supplied controls (e.g. "Ask about this file") fitted alongside viewer controls. */
  frameControls?: readonly FrameFileControl[];
  className?: string;
}

/** A press in the bar leaves the caret where it is, in the text. */
const keepCaret = (event: { preventDefault(): void }) => event.preventDefault();

function BarControl({
  control,
  onPress,
}: {
  control: FrameFileControl;
  onPress?(id: string, pointer: number): void;
}) {
  const { label, icon, text, hint, strong, disabled, pressed, opens, keys, run, runWithMeta } =
    control;
  const word = text ?? (icon === undefined ? label : undefined);
  return (
    <button
      type="button"
      className="journey-file-control"
      data-strong={strong ? "" : undefined}
      aria-label={label}
      title={hint ?? label}
      aria-pressed={opens === undefined ? pressed : undefined}
      aria-expanded={opens === undefined ? undefined : pressed === true}
      aria-haspopup={opens}
      aria-keyshortcuts={keys}
      disabled={disabled}
      onPointerDown={onPress && (({ pointerId }) => onPress(control.id, pointerId))}
      onMouseDown={keepCaret}
      onClick={(event) => {
        if (runWithMeta !== undefined) {
          runWithMeta(event.currentTarget, { keyboard: event.detail === 0 });
        } else {
          run(event.currentTarget);
        }
      }}
    >
      {icon}
      {word !== undefined && <span>{word}</span>}
    </button>
  );
}

function entriesOf(
  controls: readonly FrameFileControl[],
  more: () => HTMLElement,
): RiverMenuEntry[] {
  const out: RiverMenuEntry[] = [];
  controls.forEach((control, at) => {
    const { id, label, icon, keys, disabled, pressed, opens, hint, group, run, runWithMeta } =
      control;
    if (at > 0 && group !== controls[at - 1].group)
      out.push({ kind: "separator", id: `${id}-sep` });
    const frameAsk = id === "ask-about-file";
    out.push({
      kind: "item",
      id,
      label,
      icon,
      ...(frameAsk ? { title: hint } : { hint }),
      disabled,
      shortcut: keys === undefined ? undefined : shownPress(keys),
      keyShortcuts: frameAsk ? keys : undefined,
      // What opens something is no switch: the menu goes, and that comes from More.
      ...(opens === undefined && pressed !== undefined ? { checked: pressed, stays: true } : {}),
      onSelect: (meta) => {
        if (runWithMeta !== undefined) {
          runWithMeta(more(), { keyboard: meta?.keyboard === true });
        } else {
          run(more());
        }
      },
    });
  });
  return out;
}

/** What the way back, the state and the frame's own controls take of the one line in the full room. */
const FIRST_LINE = 460;
const NOBODY: readonly FilePerson[] = [];
/** What gives way before the title is cut: the badge, and then the controls that may go too. */
const WAYS = 2;
/** How long after the finger is up its click may still come. */
const CLICK_COMES_MS = 300;

const joined = (...parts: RiverMenuEntry[][]): RiverMenuEntry[] =>
  parts
    .filter((part) => part.length > 0)
    .flatMap((part, at) => (at === 0 ? part : [{ kind: "separator", id: `part-${at}` }, ...part]));

export function FileBar(props: FileBarProps) {
  const {
    store,
    room,
    rooms,
    width,
    title,
    back,
    isDown,
    onBack,
    onRoom,
    onViews,
    frameControls = [],
  } = props;
  const said = useSyncExternalStore(store.subscribe, store.said);
  const [menu, setMenu] = useState<RiverMenuState | null>(null);
  const moreRef = useRef<HTMLButtonElement>(null);
  const { state, onPeople, host, viewer } = said;
  const allControls = frameControls.length > 0 ? [...viewer, ...frameControls] : viewer;
  const { rename } = said.title ?? {};
  const firsts = host.filter(({ at }) => at !== "more");
  const ref = useRef<HTMLElement>(null);
  const [whole, setWhole] = useState(1024);
  useEffect(() => {
    const el = ref.current;
    if (room !== "full" || el === null || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => setWhole(el.offsetWidth));
    observer.observe(el);
    return () => observer.disconnect();
  }, [room]);
  // Under a pen nobody comes or goes in the bar and nothing in it moves: it settles when the pen is up.
  const still = said.busy === true || isDown();
  const now = {
    people: said.people ?? NOBODY,
    name: said.title?.text ?? title,
    left: room === "stone" ? width : whole - FIRST_LINE,
  };
  const settled = useRef({ ...now, ways: 0 });
  const { people, name, left } = still ? settled.current : now;
  const space = left - TITLE_ROOM - (people.length > 0 ? 90 : 0);
  const content = [
    room,
    name,
    said.badge,
    ...people.map((person) => person.name),
    // The two lines are one in the full room.
    ...(room === "full" ? [state?.words, ...firsts.map(({ id }) => id)] : []),
    ...allControls.map(({ id, text }) => `${id} ${text}`),
    "in the bar",
    ...fitControls(allControls, space).bar.map(({ id }) => id),
  ].join("\n");
  /**
   * How wide it has to be for the title to be whole, with everything there and then without the badge, once either was too
   * narrow. What gives way follows from the width alone, so nothing it changes can call it back.
   */
  const [needs, setNeeds] = useState<{ content: string; widths: readonly number[] }>({
    content,
    widths: [],
  });
  const widths = needs.content === content ? needs.widths : [];
  const enough = Array.from({ length: WAYS }, (_, way) => left >= (widths[way] ?? 0)).indexOf(true);
  const ways = still ? settled.current.ways : enough < 0 ? WAYS : enough;
  if (!still) settled.current = { ...now, ways };
  const titleRef = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => {
    const el = titleRef.current;
    const short = el === null ? 0 : el.scrollWidth - el.clientWidth;
    if (!still && short > 0 && ways < WAYS)
      setNeeds({ content, widths: [...widths.slice(0, ways), left + short] });
  });
  const [, again] = useReducer((n: number) => n + 1, 0);
  useEffect(() => {
    if (!still) return;
    window.addEventListener("pointerup", again, true);
    window.addEventListener("pointercancel", again, true);
    return () => {
      window.removeEventListener("pointerup", again, true);
      window.removeEventListener("pointercancel", again, true);
    };
  }, [still]);
  // The text comes later than the bar, and with it its views and who else is in it. The frame's own
  // controls stand behind all that, beside More: there nothing pushes them from under a finger. The one
  // that is pressed stays in the bar until the press is over, though it has no room there any more.
  const pressed = useRef<{ id: string; pointer: number } | null>(null);
  const fitted = fitControls(allControls, space, ways === WAYS);
  const stays = ({ id }: FileControl) => pressed.current?.id === id;
  const bar = fitted.bar.filter(({ id }) => frameControls.every((one) => one.id !== id));
  const frames = frameControls.filter((one) => fitted.bar.includes(one) || stays(one));
  const more = fitted.more.filter((one) => !stays(one));
  const endPress = useRef<(() => void) | null>(null);
  useEffect(() => () => endPress.current?.(), []);
  const press = (id: string, pointer: number) => {
    endPress.current?.();
    pressed.current = { id, pointer };
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stop = () => {
      clearTimeout(timer);
      for (const name of ["pointerup", "pointercancel"]) removeEventListener(name, up, true);
      removeEventListener("blur", over);
      endPress.current = null;
      pressed.current = null;
    };
    const over = () => {
      stop();
      again();
    };
    // The click comes after the finger is up, on a touch screen a little later.
    const up = (event: Event) => {
      if ((event as PointerEvent).pointerId === pointer) timer = setTimeout(over, CLICK_COMES_MS);
    };
    for (const name of ["pointerup", "pointercancel"]) addEventListener(name, up, true);
    addEventListener("blur", over);
    endPress.current = stop;
  };
  /** The viewer hears its own keys; with the focus up here they are heard for it. */
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.defaultPrevented) return;
    const meant = [...viewer, ...host].find(({ keys }) => keys && isPress(event.nativeEvent, keys));
    if (meant === undefined) return;
    event.preventDefault();
    event.stopPropagation();
    if (!meant.disabled) meant.run(moreRef.current ?? event.currentTarget);
  };
  const openMore = () => {
    const button = moreRef.current;
    if (button === null || menu !== null) {
      setMenu(null);
      return;
    }
    const { right, bottom } = button.getBoundingClientRect();
    const at = () => moreRef.current ?? button;
    setMenu({
      trigger: button,
      x: right,
      y: bottom + 6,
      end: true,
      label: `${name} actions`,
      entries: joined(
        entriesOf(more, at),
        entriesOf(
          host
            .filter((one) => one.at === "more")
            // A viewer that knows the title of what it draws renames it itself.
            .map((one) => (one.id === "rename" && rename ? { ...one, run: rename } : one)),
          at,
        ),
      ),
    });
  };
  const who = people.map((person) => person.name).join(", ");
  const Who = onPeople === undefined ? "span" : "button";
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the keys of its buttons, heard on any of them.
    <header
      ref={ref}
      className={cn("journey-file-bar", props.className)}
      data-room={room}
      inert={said.modal === true}
      onKeyDown={onKeyDown}
    >
      <div className="journey-file-line">
        <button type="button" className="journey-file-back" onClick={onBack}>
          <ArrowLeft className="size-4" aria-hidden />
          <span>{back}</span>
        </button>
        <span className="journey-file-state" role="status">
          {state != null && (
            <>
              <Lamp state={state.lamp} label={null} />
              <span>{state.words}</span>
            </>
          )}
        </span>
        {firsts.map((control) => (
          <BarControl key={control.id} control={control} />
        ))}
        {rooms.length > 1 && (
          <button
            type="button"
            className="journey-file-control journey-file-room"
            aria-label={room === "stone" ? "Full screen" : "Back to the stone"}
            title={room === "stone" ? "Full screen" : "Back to the stone"}
            onMouseDown={keepCaret}
            onClick={() => onRoom(room === "stone" ? "full" : "stone")}
          >
            {room === "stone" ? (
              <Maximize2 className="size-4" aria-hidden />
            ) : (
              <Minimize2 className="size-4" aria-hidden />
            )}
          </button>
        )}
      </div>
      <div className="journey-file-line">
        <h3 ref={titleRef} className="journey-file-title" title={said.fileName ?? name}>
          {name}
        </h3>
        {said.badge != null && ways === 0 && (
          <span className="journey-file-badge">{said.badge}</span>
        )}
        <span className="journey-file-between" />
        {bar.map((control) => (
          <BarControl key={control.id} control={control} />
        ))}
        <span ref={onViews} className="journey-file-views" />
        {people.length > 0 && (
          <Who
            {...(onPeople === undefined
              ? {}
              : {
                  type: "button" as const,
                  onClick: (event: { currentTarget: HTMLElement }) => onPeople(event.currentTarget),
                })}
            className="journey-file-people"
            title={who}
          >
            <span className="sr-only">In this file: {who}</span>
            <span aria-hidden className="journey-file-person">
              {people[0].sign ?? (
                <span
                  className="journey-file-dot"
                  style={{
                    background: room === "stone" ? people[0].ink.dark : people[0].ink.light,
                  }}
                />
              )}
              {/* Their first name: the whole one is said, and on the tooltip. */}
              <span className="truncate">{people[0].name.trim().split(/\s+/)[0]}</span>
              {people.length > 1 && <span>+{people.length - 1}</span>}
            </span>
          </Who>
        )}
        {frames.map((control) => (
          <BarControl key={control.id} control={control} onPress={press} />
        ))}
        <button
          ref={moreRef}
          type="button"
          className="journey-file-control"
          aria-label="More"
          title="More"
          aria-haspopup="menu"
          aria-expanded={menu !== null}
          onMouseDown={keepCaret}
          onClick={openMore}
        >
          <MoreHorizontal className="size-4" aria-hidden />
        </button>
      </div>
      <RiverContextMenu menu={menu} onClose={() => setMenu(null)} />
    </header>
  );
}
