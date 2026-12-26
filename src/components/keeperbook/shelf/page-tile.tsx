import { Copy, Ellipsis, Pencil, Trash2 } from "lucide-react";
import {
  type ComponentType,
  type KeyboardEvent,
  memo,
  type ReactNode,
  useEffect,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Lamp } from "@/components/ui/lamp";
import { useLongPress } from "@/hooks/use-long-press";
import type { PaperTheme } from "@/lib/keeperbook/page-style";
import type { PageEntry, Shelf } from "@/lib/keeperbook/shelf";
import { TEMPLATES } from "@/lib/keeperbook/templates";
import type { DrawThumbnail } from "@/lib/keeperbook/thumbnail";
import type { PageTemplate } from "@/lib/keeperbook/types";
import { mayDo, ofPage } from "@/lib/notes/one/note";
import { cn } from "@/lib/utils";
import { useThumbnail } from "./use-thumbnail";
import { CONFLICT_COPY, PAGE_NOT_HERE, PAGE_OFFLINE, PAGE_STATES } from "./words";

export interface PageTileProps {
  readonly shelf: Shelf;
  readonly page: PageEntry;
  readonly theme: PaperTheme;
  readonly draw: DrawThumbnail;
  /** The drive's server is out of reach: what waits here is not on its way. */
  readonly offline: boolean;
  /** The one tile of the grid that Tab reaches; arrows move on from it. */
  readonly tabStop: boolean;
  readonly onOpen: (page: PageEntry) => void;
  readonly onRename: (page: PageEntry) => void;
  readonly onTrash: (page: PageEntry) => void;
  readonly onFocusTile: (page: PageEntry) => void;
}

/** Carries the page's id on the button of its tile. */
export const TILE_ATTRIBUTE = "data-page-tile";

// The dialog an act opens takes the focus: a closing menu must not take it back.
const keepFocus = (event: Event) => event.preventDefault();

type ActProps = Pick<PageTileProps, "page" | "onRename" | "onTrash">;

/** The same acts in the menu of the button and in the one of a right click or a long press. */
function Acts({
  page,
  onRename,
  onTrash,
  Item,
  Separator,
}: ActProps & {
  readonly Item: ComponentType<{
    onSelect: () => void;
    variant?: "destructive";
    className: string;
    children: ReactNode;
  }>;
  readonly Separator: ComponentType;
}) {
  return (
    <>
      <Item className="min-h-11" onSelect={() => onRename(page)}>
        <Pencil aria-hidden="true" />
        Rename page
      </Item>
      <Separator />
      <Item className="min-h-11" variant="destructive" onSelect={() => onTrash(page)}>
        <Trash2 aria-hidden="true" />
        Move to trash
      </Item>
    </>
  );
}

const MoreMenu = memo(function MoreMenu({
  page,
  tabStop,
  onRename,
  onTrash,
  onFocusTile,
}: ActProps & Pick<PageTileProps, "tabStop" | "onFocusTile">) {
  return (
    // As high as the picture, so that the button stands beside the title.
    <div className="pointer-events-none absolute inset-x-0 top-0 aspect-3/2">
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            variant="ghost"
            size="icon"
            tabIndex={tabStop ? 0 : -1}
            aria-label={`More for ${page.title}`}
            onFocus={() => onFocusTile(page)}
            className="pointer-events-auto absolute top-full right-0 size-11 rounded-sm text-muted-foreground"
          >
            <Ellipsis aria-hidden="true" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-auto" onCloseAutoFocus={keepFocus}>
          <Acts
            page={page}
            onRename={onRename}
            onTrash={onTrash}
            Item={DropdownMenuItem}
            Separator={DropdownMenuSeparator}
          />
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
});

/** Redraws alone when its picture comes: a shelf that scrolls must not redraw whole tiles. */
const TilePicture = memo(function TilePicture({
  shelf,
  page,
  theme,
  draw,
  onPaper,
}: Pick<PageTileProps, "shelf" | "page" | "theme" | "draw"> & {
  readonly onPaper: (template: PageTemplate) => void;
}) {
  const frame = useRef<HTMLSpanElement>(null);
  const { url, thumbnail, missing } = useThumbnail(frame, shelf, page, theme, draw);
  const template = thumbnail?.template;
  useEffect(() => {
    if (template !== undefined) {
      onPaper(template);
    }
  }, [template, onPaper]);
  return (
    <span
      ref={frame}
      className="relative block aspect-3/2 w-full overflow-hidden rounded-sm border bg-background group-hover/tile:border-muted-foreground group-focus-visible/tile:border-ring"
    >
      {url !== null && (
        <img src={url} alt="" draggable={false} className="size-full object-cover object-top" />
      )}
      {missing && url === null && (
        <span className="absolute inset-0 flex items-center justify-center gap-1.5 p-3 text-center text-meta text-muted-foreground">
          <Lamp state="idle" label={null} />
          {PAGE_NOT_HERE}
        </span>
      )}
    </span>
  );
});

export const PageTile = memo(function PageTile({
  shelf,
  page,
  theme,
  draw,
  offline,
  tabStop,
  onOpen,
  onRename,
  onTrash,
  onFocusTile,
}: PageTileProps) {
  const longPress = useLongPress();
  /** Known once the page was read for its picture. */
  const [paper, setPaper] = useState<PageTemplate | null>(null);
  const isHereAlone = page.state === "unsaved" || page.state === "offline";
  const state = offline && isHereAlone ? PAGE_OFFLINE : PAGE_STATES[page.state];
  const writable = mayDo(ofPage(page)).has("rename");
  const place = [page.notebook?.name, paper === null ? undefined : TEMPLATES[paper].name]
    .filter((part) => part !== undefined)
    .join(" · ");

  const open = (
    <button
      type="button"
      {...{ [TILE_ATTRIBUTE]: page.id }}
      tabIndex={tabStop ? 0 : -1}
      onClick={() => onOpen(page)}
      onFocus={() => onFocusTile(page)}
      className="group/tile flex w-full min-w-0 flex-col rounded-sm text-left outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
    >
      <TilePicture shelf={shelf} page={page} theme={theme} draw={draw} onPaper={setPaper} />{" "}
      <span
        title={page.title}
        className={cn("mt-2 block w-full truncate text-title", writable && "pr-11")}
      >
        {page.title}
      </span>{" "}
      <span className="mt-[3px] block w-full text-meta text-muted-foreground">
        <span className={cn("block min-h-[1.4em] truncate", writable && "pr-11")}>{place}</span>{" "}
        {state !== undefined && (
          <span className="mt-1 flex items-center gap-1.5">
            <Lamp state={state.lamp} label={null} />
            {state.words}{" "}
          </span>
        )}
        {page.conflictCopy && (
          <span className="mt-1 flex items-start gap-1.5 text-held">
            <Copy aria-hidden="true" className="mt-px size-3 shrink-0" />
            {CONFLICT_COPY}
          </span>
        )}
      </span>
    </button>
  );

  return (
    <li className="relative min-w-0 [contain-intrinsic-size:auto_240px] [content-visibility:auto]">
      {writable ? (
        <>
          <ContextMenu>
            <ContextMenuTrigger asChild>
              <div className="touch-callout-none" {...longPress}>
                {open}
              </div>
            </ContextMenuTrigger>
            <ContextMenuContent onCloseAutoFocus={keepFocus}>
              <Acts
                page={page}
                onRename={onRename}
                onTrash={onTrash}
                Item={ContextMenuItem}
                Separator={ContextMenuSeparator}
              />
            </ContextMenuContent>
          </ContextMenu>
          <MoreMenu
            page={page}
            tabStop={tabStop}
            onRename={onRename}
            onTrash={onTrash}
            onFocusTile={onFocusTile}
          />
        </>
      ) : (
        open
      )}
    </li>
  );
});

/** Puts the focus on a page's tile, or on the first one when the page is gone. */
export function focusTile(within: HTMLElement | null, id: string): void {
  const tiles = [...(within?.querySelectorAll<HTMLElement>(`[${TILE_ATTRIBUTE}]`) ?? [])];
  (tiles.find((tile) => tile.getAttribute(TILE_ATTRIBUTE) === id) ?? tiles[0])?.focus();
}

/** Arrow keys over the tiles, row by row as they are laid out at this width. */
export function moveOverTiles(event: KeyboardEvent<HTMLElement>): void {
  const tiles = [...event.currentTarget.querySelectorAll<HTMLElement>(`[${TILE_ATTRIBUTE}]`)];
  const at = tiles.indexOf(event.target as HTMLElement);
  if (at === -1 || event.ctrlKey || event.metaKey || event.altKey) {
    return;
  }
  const top = (tile: HTMLElement) => tile.closest("li")?.offsetTop ?? 0;
  const first = top(tiles[0]);
  const inRow = Math.max(1, tiles.filter((tile) => top(tile) === first).length);
  const step: Partial<Record<string, number>> = {
    ArrowLeft: at - 1,
    ArrowRight: at + 1,
    ArrowUp: at - inRow,
    ArrowDown: at + inRow,
    Home: 0,
    End: tiles.length - 1,
  };
  const to = step[event.key];
  if (to === undefined) {
    return;
  }
  event.preventDefault();
  tiles[to]?.focus();
}
