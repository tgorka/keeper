import { useRef } from "react";
import { Lamp } from "@/components/ui/lamp";
import { cn } from "@/lib/utils";
import { ChromeButton } from "./chrome-button";
import { Icon } from "./icons";
import { pageColor } from "./look";
import { headerName, type Person } from "./people";
import { PersonSign } from "./person-mark";
import { useRoving } from "./roving";
import type { SaveLabel } from "./save-state";

export type PageMenu =
  | "rename"
  | "people"
  | "paper"
  | "more"
  | "pen"
  | "marker"
  | "eraser"
  | "room"
  | "contents"
  | "links";

/** How much the header has room for; measured on the page's own window, which may be half a screen. */
export type HeaderRoom = "wide" | "narrow" | "slim" | "tiny";

export function headerRoom(width: number): HeaderRoom {
  if (width >= 960) return "wide";
  if (width >= 700) return "narrow";
  return width >= 440 ? "slim" : "tiny";
}

export interface PageHeaderProps {
  readonly room: HeaderRoom;
  readonly hidden: boolean;
  readonly title: string;
  readonly notebookName: string | null;
  readonly paper: string;
  readonly dark: boolean;
  readonly writable: boolean;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  readonly save: SaveLabel;
  readonly people: readonly Person[];
  readonly menu: PageMenu | null;
  onShelf?(): void;
  /** `onShelf` leads to the river map. */
  readonly fromRiver?: boolean;
  onMenu(menu: PageMenu, button: HTMLElement): void;
  onUndo(): void;
  onRedo(): void;
  onTheme(): void;
}

const SHOWN_NAMES = 2;

export function PageHeader(props: PageHeaderProps) {
  const { room, hidden, title, notebookName, paper, people, save, menu } = props;
  const ref = useRef<HTMLDivElement>(null);
  const onKeyDown = useRoving(ref);
  const more = people.length - SHOWN_NAMES;
  const shownNames = [
    ...people.slice(0, SHOWN_NAMES).map(headerName),
    ...(more > 0 ? [`+${more}`] : []),
  ].join(", ");
  const named = room === "wide" && people.length > 0;
  const spacious = room === "wide" || room === "narrow";
  const opens = (which: PageMenu) => ({
    "data-menu": which,
    "aria-haspopup": "dialog" as const,
    "aria-expanded": menu === which,
    onClick: (event: React.MouseEvent<HTMLButtonElement>) =>
      props.onMenu(which, event.currentTarget),
  });
  return (
    <div
      ref={ref}
      data-keeperbook-chrome=""
      role="toolbar"
      aria-label="Page"
      onKeyDown={onKeyDown}
      className={cn(
        "absolute inset-x-0 top-0 z-10 flex h-[calc(52px+var(--safe-top))] items-center border-border border-b bg-card pt-(--safe-top) pr-[calc(12px+var(--safe-right))] pl-[calc(12px+var(--safe-left))] text-sm",
        "[&>*]:transition-opacity [&>*]:duration-[120ms] [&>*]:ease-out motion-reduce:[&>*]:transition-none",
        hidden && "pointer-events-none border-transparent bg-(--kb-paper) [&>*]:opacity-0!",
      )}
    >
      {props.onShelf !== undefined && (
        <ChromeButton
          label={props.fromRiver ? "Back to the river" : "Shelf"}
          className="shrink-0"
          onClick={props.onShelf}
        >
          <Icon name={props.fromRiver ? "back" : "shelf"} />
          {props.fromRiver && "River"}
        </ChromeButton>
      )}
      {room === "wide" && notebookName !== null && (
        <span className="max-w-60 shrink truncate pl-2 text-muted-foreground">
          {notebookName}
          <span className="pl-2">/</span>
        </span>
      )}
      <ChromeButton
        label={`Rename page, ${title}`}
        className={cn("shrink px-2", room !== "wide" && "shrink-[2]")}
        disabled={!props.writable}
        {...opens("rename")}
      >
        <span className="truncate text-title">{title}</span>
        <Icon name="down" />
      </ChromeButton>
      <div className="grow" />
      <ChromeButton label="Undo" disabled={!props.canUndo} onClick={props.onUndo}>
        <Icon name="undo" />
      </ChromeButton>
      {room !== "tiny" && (
        <ChromeButton label="Redo" disabled={!props.canRedo} onClick={props.onRedo}>
          <Icon name="redo" />
        </ChromeButton>
      )}
      <div className="grow" />
      <span
        className={cn(
          "flex min-w-0 items-center text-meta text-muted-foreground",
          spacious ? "px-3" : "px-1",
        )}
        title={save.words}
      >
        <Lamp state={save.lamp} label={null} />
        <span className={spacious ? "truncate pl-[7px]" : "sr-only"}>{save.words}</span>
      </span>
      {(room === "wide" || room === "narrow") && (
        // One button whoever is here: its menu hangs from it while people come and go.
        <ChromeButton
          label={named ? `People, ${shownNames}` : "People"}
          aria-description={people.map((person) => person.name).join(", ") || undefined}
          className={named ? "gap-3" : undefined}
          {...opens("people")}
        >
          {named ? (
            <>
              {people.slice(0, SHOWN_NAMES).map((person) => (
                <span
                  key={person.actorId}
                  className="inline-flex items-center gap-1.5 font-medium"
                  style={{ color: pageColor(person.sign.ink) }}
                >
                  <PersonSign sign={person.sign} />
                  {headerName(person)}{" "}
                </span>
              ))}
              {more > 0 && <span className="font-medium">+{more}</span>}
            </>
          ) : (
            <Icon name="people" />
          )}
        </ChromeButton>
      )}
      <div
        aria-hidden="true"
        className={cn("h-5 w-px shrink-0 bg-border", room === "wide" ? "mx-2" : "mx-1")}
      />
      <ChromeButton label={`Paper, ${paper}`} disabled={!props.writable} {...opens("paper")}>
        <Icon name="paper" />
        {spacious && <span>{paper}</span>}
      </ChromeButton>
      {room !== "tiny" && (
        <ChromeButton label={props.dark ? "Light paper" : "Dark paper"} onClick={props.onTheme}>
          <Icon name={props.dark ? "sun" : "moon"} />
        </ChromeButton>
      )}
      <ChromeButton label="More" {...opens("more")}>
        <Icon name="more" />
      </ChromeButton>
    </div>
  );
}
