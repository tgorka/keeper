/**
 * Test-only: a frame as `lib/viewers/file-frame.ts` promises one, until the River's own is there. A bar that draws what the page
 * says, a sheet whose size alone changes between the rooms, and a place on the rock for the writing bar.
 */
import { type ReactNode, useLayoutEffect, useState, useSyncExternalStore } from "react";
import type {
  FileControl,
  FileFrame,
  FilePlace,
  FileRoom,
  FileSaid,
  FileStand,
} from "@/lib/viewers/file-frame";

export class StandIn implements FileFrame {
  said: FileSaid | null = null;
  /** How often something was said. */
  times = 0;
  readonly opened: FilePlace[] = [];
  private now: FileStand;
  private readonly listeners = new Set<() => void>();
  private place: HTMLElement | null = null;
  private wanted: FileRoom | null = null;

  constructor(
    room: FileRoom = "stone",
    /** Whether the rock has room beside the sheet. */
    private readonly rim = true,
    rooms: readonly FileRoom[] = ["stone", "full"],
  ) {
    this.now = { room, rooms, tools: null };
  }

  stand = () => this.now;
  subscribe = (changed: () => void) => {
    this.listeners.add(changed);
    return () => void this.listeners.delete(changed);
  };
  requestRoom(room: FileRoom): void {
    if (!this.now.rooms.includes(room)) return;
    // Nothing moves under a pen: it waits for the lift.
    if (this.said?.busy === true) this.wanted = room;
    else this.become({ room });
  }
  say(said: FileSaid | null): void {
    this.said = said;
    this.times += 1;
    const room = said?.busy === true ? null : this.wanted;
    if (room !== null) this.wanted = null;
    this.become(room === null ? {} : { room });
  }
  openFile(at: FilePlace): void {
    this.opened.push(at);
  }
  /** The place on the rock is there, or went. */
  give(place: HTMLElement | null): void {
    this.place = place;
    this.become({});
  }
  control = (id: string): FileControl | undefined =>
    this.said?.controls?.find((one) => one.id === id);

  private become(change: Partial<FileStand>): void {
    const { room, rooms } = { ...this.now, ...change };
    const wanted = this.rim && room === "stone" && this.said?.tools != null;
    const tools = wanted ? this.place : null;
    const { now } = this;
    if (room !== now.room || rooms !== now.rooms || tools !== now.tools) {
      this.now = { room, rooms, tools };
    }
    for (const listener of [...this.listeners]) listener();
  }
}

/** What the stand-in looks like is its user's; it only puts things where the contract has them. */
export function StandInFrame({
  frame,
  look = {},
  children,
}: {
  readonly frame: StandIn;
  readonly look?: Partial<Record<"bar" | "sheet" | "left" | "right" | "button", string>>;
  readonly children: ReactNode;
}) {
  const { room, tools } = useSyncExternalStore(frame.subscribe, frame.stand);
  const said = useSyncExternalStore(frame.subscribe, () => frame.said);
  const [more, setMore] = useState(false);
  const [place, setPlace] = useState<HTMLElement | null>(null);
  useLayoutEffect(() => {
    frame.give(place);
    return () => frame.give(null);
  }, [frame, place]);
  const press = (one: FileControl, button: HTMLElement) => {
    // A switch stays in its menu; what opens something hangs it from More.
    if (one.pressed === undefined) setMore(false);
    one.run(button);
  };
  const control = (one: FileControl) => (
    <button
      key={one.id}
      type="button"
      aria-label={one.label}
      aria-pressed={one.pressed}
      disabled={one.disabled}
      data-group={one.group}
      className={look.button}
      onClick={(event) => press(one, event.currentTarget)}
    >
      {one.icon}
      {one.text}
    </button>
  );
  return (
    <div data-room={room}>
      <div className={look.bar} role="toolbar" aria-label="File">
        <button
          type="button"
          className={look.button}
          data-title=""
          onClick={(event) => said?.title?.rename?.(event.currentTarget)}
        >
          {said?.title?.text}
        </button>
        {said?.state != null && <span data-lamp={said.state.lamp}>{said.state.words}</span>}
        {said?.controls?.filter(({ at }) => at !== "more").map(control)}
        {(said?.people?.length ?? 0) > 0 && (
          <button
            type="button"
            aria-label="People"
            className={look.button}
            onClick={(event) => said?.onPeople?.(event.currentTarget)}
          >
            {said?.people?.map(({ id, name, ink, sign }) => (
              <span key={id} style={{ color: room === "stone" ? ink.dark : ink.light }}>
                {sign}
                {name}
              </span>
            ))}
          </button>
        )}
        <button
          type="button"
          aria-label="More"
          className={look.button}
          onClick={() => setMore((open) => !open)}
        >
          …
        </button>
        {more && (
          <ul aria-label="More">
            {said?.controls
              ?.filter(({ at }) => at === "more")
              .map((one) => (
                <li key={one.id}>
                  <button
                    type="button"
                    aria-pressed={one.pressed}
                    onClick={(event) => {
                      const bar = event.currentTarget.closest('[role="toolbar"]');
                      const button = bar?.querySelector<HTMLElement>('[aria-label="More"]');
                      press(one, button ?? event.currentTarget);
                    }}
                  >
                    {one.label}
                  </button>
                  {one.hint}
                </li>
              ))}
          </ul>
        )}
      </div>
      <div
        ref={setPlace}
        data-rim=""
        className={said?.tools?.edge === "right" ? look.right : look.left}
        style={{ display: tools === null ? "none" : undefined }}
      />
      <div data-sheet="" className={look.sheet}>
        {children}
      </div>
    </div>
  );
}
