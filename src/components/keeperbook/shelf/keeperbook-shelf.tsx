import { Ellipsis, LibraryBig, Plus } from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { Button } from "@/components/ui/button";
import { Lamp } from "@/components/ui/lamp";
import { pageTitle } from "@/lib/keeperbook/page-name";
import type { PaperTheme } from "@/lib/keeperbook/page-style";
import { onOwnerChange, principalEpoch } from "@/lib/keeperbook/session/principal";
import {
  type Notebook,
  type OrdinaryNote,
  type PageEntry,
  type PageNames,
  type Shelf,
  ShelfFailure,
} from "@/lib/keeperbook/shelf";
import { type DrawThumbnail, drawThumbnail } from "@/lib/keeperbook/thumbnail";
import { inNotebook, isPrivate, ofFile, ofPage } from "@/lib/notes/one/note";
import { NameDialog, type NameRequest } from "./name-dialog";
import { NoteReader } from "./note-reader";
import { NOTE_ATTRIBUTE, OtherNotes } from "./other-notes";
import { focusTile, moveOverTiles, PageTile } from "./page-tile";
import { BackButton, ShelfBar, ThemeButton } from "./shelf-header";
import { ShelfNav } from "./shelf-nav";
import { TrashDialog } from "./trash-dialog";
import { useOffline } from "./use-offline";
import { useShelf } from "./use-shelf";
import {
  LEGACY_PRE_PAIRING,
  LEGACY_UNATTRIBUTED,
  NO_DRIVE,
  NO_PAGES,
  NO_SERVER,
  refusal,
  SET_SERVER,
  SHELF_IDENTITY_FAILED,
  SHELF_NOT_HERE,
  SHELF_OFFLINE,
  SHELF_UNREAD,
} from "./words";

export interface KeeperbookShelfProps {
  readonly shelf: Shelf;
  /** Opens the page, also one made a moment ago. */
  readonly onOpenPage: (page: PageEntry) => void;
  /** Out of Keeperbook, back to keeper; `null` where there is nothing to go back to. */
  readonly onLeave: (() => void) | null;
  /** The paper in use; without it, the one of the window. */
  readonly theme?: PaperTheme;
  /** Changes the paper of the whole view. Without it there is no switch. */
  readonly onTheme?: (theme: PaperTheme) => void;
  /** Opens a note in keeper's own editor, where that exists. */
  readonly onEditNote?: (note: OrdinaryNote) => void;
  /** Leads to where a drive is added to this device. */
  readonly onChooseDrive?: () => void;
  /** Leads to where the server is set; given only while this device knows none. */
  readonly onSetServer?: (() => void) | null;
  /** Draws a page's thumbnail; a test passes its own. */
  readonly draw?: DrawThumbnail;
}

const windowTheme = (): PaperTheme =>
  document.documentElement.classList.contains("dark") ? "dark" : "light";

/** The theme on the window's root, live. */
function useWindowTheme(): PaperTheme {
  const [theme, setTheme] = useState(windowTheme);
  useEffect(() => {
    const observer = new MutationObserver(() => setTheme(windowTheme()));
    observer.observe(document.documentElement, { attributeFilter: ["class"] });
    return () => observer.disconnect();
  }, []);
  return theme;
}

type Asking =
  | { readonly kind: "name"; readonly request: NameRequest; readonly returnFocus: () => void }
  | { readonly kind: "trash"; readonly page: PageEntry; readonly returnFocus: () => void };

/** The shelf: notebooks, their pages with a small picture of each, and the drive's other notes. */
export function KeeperbookShelf(props: KeeperbookShelfProps) {
  const ownerEpoch = useSyncExternalStore(onOwnerChange, principalEpoch);
  // Remounting stateful shelf contents on ownership change synchronously tears down open note
  // readers, rename/trash dialogs, discard confirmations, and errors so nothing leaks across actors.
  return <KeeperbookShelfInner key={ownerEpoch} ownerEpoch={ownerEpoch} {...props} />;
}

function KeeperbookShelfInner({
  ownerEpoch,
  shelf,
  onOpenPage,
  onLeave,
  theme: givenTheme,
  onTheme,
  onEditNote,
  onChooseDrive,
  onSetServer = null,
  draw = drawThumbnail,
}: KeeperbookShelfProps & { readonly ownerEpoch: number }) {
  const themeOfWindow = useWindowTheme();
  const theme = givenTheme ?? themeOfWindow;
  const view = useShelf(shelf);
  const { drives, place, contents, notebook, memory, epoch, refresh, mirrorStatus } = view;
  const offline = useOffline(shelf, place);
  const [asking, setAsking] = useState<Asking | null>(null);
  const [reading, setReading] = useState<OrdinaryNote | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirmDiscard, setConfirmDiscard] = useState<string | null>(null);
  const [legacyBusy, setLegacyBusy] = useState<string | null>(null);
  /** The tile Tab leads to. */
  const [tabStop, setTabStop] = useState<string | null>(null);
  const making = useRef(false);
  const main = useRef<HTMLElement>(null);
  const renameNotebookButton = useRef<HTMLButtonElement>(null);
  const newNotebookButton = useRef<HTMLButtonElement>(null);
  const readBefore = useRef<string | null>(null);
  const stillMine = useCallback(() => principalEpoch() === ownerEpoch, [ownerEpoch]);

  const pages = useMemo(
    () =>
      contents?.pages.filter((page) => notebook === null || inNotebook(ofPage(page), notebook)) ??
      null,
    [contents, notebook],
  );
  const [notes, hidden] = useMemo(() => {
    const here = contents?.notes.map(ofFile) ?? [];
    const lying = here.filter((one) => notebook === null || inNotebook(one, notebook));
    const shown = lying.filter((one) => !isPrivate(one));
    return [shown.map(({ file }) => file), lying.length - shown.length];
  }, [contents, notebook]);
  const stop = pages?.some((page) => page.id === tabStop) ? tabStop : pages?.[0]?.id;
  const mirrorFailed = mirrorStatus === "failed";
  const mirrorPending = mirrorStatus === "pending";
  const noDrive = !mirrorFailed && !mirrorPending && drives !== null && drives.length === 0;

  // Back where the person was, when a page or a note is closed.
  const shown = contents !== null && reading === null;
  // Before it is painted, and for each list anew: a notebook that is chosen begins at its top.
  const list = notebook?.id ?? null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: another list is why it is placed again
  useLayoutEffect(() => {
    if (!shown || main.current === null) {
      return;
    }
    main.current.scrollTop = memory.scrollTop;
    const id = readBefore.current;
    if (id !== null) {
      readBefore.current = null;
      [...main.current.querySelectorAll<HTMLElement>(`[${NOTE_ATTRIBUTE}]`)]
        .find((row) => row.getAttribute(NOTE_ATTRIBUTE) === id)
        ?.focus({ preventScroll: true });
    }
  }, [shown, memory, list]);

  const newPage = async () => {
    // A second press while the first is on its way makes no second page.
    if (making.current || place === null || !stillMine()) {
      return;
    }
    making.current = true;
    setError(null);
    try {
      const made = await shelf.createPage(place, notebook?.writable ? notebook : null);
      if (stillMine()) onOpenPage(made);
    } catch (raw) {
      if (stillMine()) {
        setError(refusal("keeperbook.newPage", "Couldn’t make a new page.", raw));
      }
    } finally {
      making.current = false;
    }
  };

  const askName = (request: NameRequest, returnFocus: () => void) =>
    setAsking({ kind: "name", request, returnFocus });

  const newNotebook = () => {
    if (place === null) {
      return;
    }
    askName(
      {
        heading: "New notebook",
        initial: "",
        fallback: "Couldn’t make the notebook.",
        submit: async (name) => {
          if (!stillMine()) throw new ShelfFailure("failed", "Somebody else is at work.");
          const made = await shelf.createNotebook(place, name);
          if (!stillMine()) return;
          view.chooseNotebook(made.id);
          await refresh();
        },
      },
      () => newNotebookButton.current?.focus(),
    );
  };

  const renameNotebook = (item: Notebook) =>
    askName(
      {
        heading: "Rename notebook",
        initial: item.name,
        fallback: "Couldn’t rename the notebook.",
        submit: async (name) => {
          if (!stillMine()) throw new ShelfFailure("failed", "Somebody else is at work.");
          await shelf.rename(item, name);
          if (stillMine()) await refresh();
        },
      },
      () => renameNotebookButton.current?.focus(),
    );

  const renamePage = useCallback(
    (page: PageEntry) => {
      // What the person decides over: the name on the tile, and after somebody else gave it a newer one, that.
      let seen: PageNames = { title: null, file: page.path.slice(page.path.lastIndexOf("/") + 1) };
      setAsking({
        kind: "name",
        request: {
          heading: "Rename page",
          initial: page.title,
          fallback: "Couldn’t rename the page.",
          submit: async (name) => {
            if (!stillMine()) throw new ShelfFailure("failed", "Somebody else is at work.");
            const now = await shelf.rename(page, name, seen);
            if (!stillMine()) return;
            await refresh();
            if (now === null) return;
            const theirs = now.title ?? pageTitle(now.file ?? "");
            seen = now;
            throw new ShelfFailure(
              "failed",
              `Somebody else named it: ${theirs}. Done replaces that name.`,
            );
          },
        },
        returnFocus: () => focusTile(main.current, page.id),
      });
    },
    [shelf, refresh, stillMine],
  );

  const trashPage = useCallback(
    (page: PageEntry) =>
      setAsking({
        kind: "trash",
        page,
        returnFocus: () => focusTile(main.current, page.id),
      }),
    [],
  );

  // The host's own function may be a new one each time; the tiles must not be drawn again for that.
  const opening = useRef(onOpenPage);
  opening.current = onOpenPage;
  const openPage = useCallback((page: PageEntry) => opening.current(page), []);

  const focusPage = useCallback((page: PageEntry) => setTabStop(page.id), []);

  const adoptLegacy = async (owner: string) => {
    if (!shelf.adoptLegacy || legacyBusy !== null || !stillMine()) return;
    setLegacyBusy(owner);
    setError(null);
    try {
      const ok = await shelf.adoptLegacy(owner);
      if (!stillMine()) return;
      setConfirmDiscard((prev) => (prev === owner ? null : prev));
      if (!ok) {
        setError("Couldn’t recover these changes right now. They may be open in another window.");
      }
      await refresh();
    } catch (raw) {
      if (stillMine()) {
        setError(refusal("keeperbook.adoptLegacy", "Couldn’t recover these changes.", raw));
      }
    } finally {
      if (stillMine()) setLegacyBusy(null);
    }
  };

  const discardLegacy = async (owner: string) => {
    if (!shelf.discardLegacy || legacyBusy !== null || !stillMine()) return;
    setLegacyBusy(owner);
    setError(null);
    try {
      const ok = await shelf.discardLegacy(owner);
      if (!stillMine()) return;
      setConfirmDiscard((prev) => (prev === owner ? null : prev));
      if (!ok) {
        setError("Couldn’t discard these changes right now. They may be open in another window.");
      }
      await refresh();
    } catch (raw) {
      if (stillMine()) {
        setError(refusal("keeperbook.discardLegacy", "Couldn’t discard these changes.", raw));
      }
    } finally {
      if (stillMine()) setLegacyBusy(null);
    }
  };

  if (reading !== null) {
    return (
      <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-background text-foreground">
        <NoteReader
          key={reading.id}
          shelf={shelf}
          note={reading}
          epoch={epoch}
          theme={theme}
          onTheme={onTheme}
          onEditNote={onEditNote}
          onBack={() => {
            readBefore.current = reading.id;
            setReading(null);
          }}
        />
      </div>
    );
  }

  return (
    <div className="@container flex min-h-0 min-w-0 flex-1 flex-col bg-background text-foreground">
      <ShelfBar>
        {onLeave !== null && <BackButton label="Back to keeper" onBack={onLeave} />}
        <LibraryBig aria-hidden="true" className="size-5 shrink-0" strokeWidth={1.65} />
        <span className="min-w-0 flex-1 truncate pl-2 text-title">Keeperbook</span>
        <ThemeButton theme={theme} onTheme={onTheme} />
        <Button
          className="h-11 gap-2 rounded-sm border-0 font-semibold"
          disabled={place === null}
          onClick={() => void newPage()}
        >
          <Plus aria-hidden="true" className="size-5" strokeWidth={1.65} />
          New page
        </Button>
      </ShelfBar>
      <div className="flex min-h-0 flex-1 flex-col @min-[700px]:flex-row">
        {!noDrive && !mirrorFailed && (
          <ShelfNav
            drives={drives ?? []}
            place={place}
            notebooks={contents?.notebooks ?? []}
            notebook={notebook}
            newNotebookRef={newNotebookButton}
            onPlace={view.choosePlace}
            onNotebook={view.chooseNotebook}
            onNewNotebook={newNotebook}
          />
        )}
        <main
          ref={main}
          aria-busy={
            mirrorPending ||
            (!mirrorFailed && contents === null && view.problem === null && !noDrive)
          }
          className="min-h-0 min-w-0 flex-1 overflow-y-auto p-5 pr-[calc(20px+var(--safe-right))] pb-[calc(20px+var(--safe-bottom))] @min-[960px]:px-8 @min-[960px]:py-6 @min-[960px]:pb-[calc(24px+var(--safe-bottom))]"
          onScroll={(event) => {
            memory.scrollTop = event.currentTarget.scrollTop;
          }}
        >
          {view.legacy.length > 0 && (
            <section
              aria-label="Unsent pages from an earlier version"
              className="mb-5 rounded-sm border bg-muted/40 p-4 text-sm"
            >
              <p className="text-muted-foreground">
                {view.legacy.some((item) => item.unattributed)
                  ? LEGACY_UNATTRIBUTED
                  : LEGACY_PRE_PAIRING}
              </p>
              <ul className="mt-3 flex flex-col gap-2">
                {view.legacy.map((item) => {
                  const busy = legacyBusy === item.owner;
                  const confirming = confirmDiscard === item.owner;
                  const label = item.title || "Untitled page";
                  const pics =
                    item.pictureCount > 0
                      ? ` · ${item.pictureCount} unsent ${item.pictureCount === 1 ? "picture" : "pictures"}`
                      : "";
                  return (
                    <li
                      key={item.owner}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-sm bg-background/80 px-3 py-2"
                    >
                      <span className="min-w-0 truncate font-medium">
                        {label}
                        <span className="font-normal text-muted-foreground">
                          {" "}
                          ({item.domain}
                          {pics})
                        </span>
                      </span>
                      <span className="flex flex-wrap items-center gap-2">
                        {shelf.adoptLegacy !== undefined && (
                          <Button
                            type="button"
                            variant="secondary"
                            className="h-11 rounded-sm border-0"
                            disabled={legacyBusy !== null}
                            onClick={() => void adoptLegacy(item.owner)}
                          >
                            Keep in my account
                          </Button>
                        )}
                        {shelf.discardLegacy !== undefined &&
                          (confirming ? (
                            <>
                              <Button
                                type="button"
                                variant="destructive"
                                className="h-11 rounded-sm border-0"
                                disabled={busy}
                                onClick={() => void discardLegacy(item.owner)}
                              >
                                Discard for good
                              </Button>
                              <Button
                                type="button"
                                variant="ghost"
                                className="h-11 rounded-sm border-0"
                                disabled={busy}
                                onClick={() => setConfirmDiscard(null)}
                              >
                                Keep it
                              </Button>
                            </>
                          ) : (
                            <Button
                              type="button"
                              variant="ghost"
                              className="h-11 rounded-sm border-0"
                              disabled={legacyBusy !== null}
                              onClick={() => setConfirmDiscard(item.owner)}
                            >
                              Discard
                            </Button>
                          ))}
                      </span>
                    </li>
                  );
                })}
              </ul>
            </section>
          )}
          <div role="alert" className="mb-3 text-destructive text-sm empty:hidden">
            {error}
          </div>
          {mirrorFailed ? (
            <div className="flex flex-col items-start gap-3 text-sm">
              <h1 className="text-display">Keeperbook</h1>
              <div role="status" className="flex flex-wrap items-center gap-3 text-sm">
                <span className="flex items-center gap-2 text-muted-foreground">
                  <Lamp state="fault" label={null} />
                  {SHELF_IDENTITY_FAILED}
                </span>
                <Button
                  variant="secondary"
                  className="h-11 rounded-sm border-0"
                  onClick={() => {
                    shelf.retryMirrors?.();
                    void refresh();
                  }}
                >
                  Try again
                </Button>
              </div>
            </div>
          ) : noDrive ? (
            <div className="flex flex-col items-start gap-3 text-sm">
              <h1 className="text-display">Keeperbook</h1>
              <p>{onSetServer === null ? NO_DRIVE : NO_SERVER}</p>
              {(onSetServer !== null || onChooseDrive !== undefined) && (
                <Button
                  variant="secondary"
                  className="h-11 rounded-sm border-0"
                  onClick={onSetServer ?? onChooseDrive}
                >
                  {onSetServer === null ? "Choose drive" : SET_SERVER}
                </Button>
              )}
            </div>
          ) : (
            <>
              <div className="flex items-center gap-1">
                <h1 className="min-w-0 truncate text-display">{notebook?.name ?? "Recent"}</h1>
                {notebook?.writable && (
                  <Button
                    ref={renameNotebookButton}
                    variant="ghost"
                    size="icon"
                    className="-my-2.5 size-11 rounded-sm text-muted-foreground"
                    aria-label="Rename notebook"
                    title="Rename notebook"
                    onClick={() => renameNotebook(notebook)}
                  >
                    <Ellipsis aria-hidden="true" />
                  </Button>
                )}
              </div>
              {view.problem !== null && (
                <div role="status" className="mt-2 flex flex-wrap items-center gap-3 text-sm">
                  <span className="flex items-center gap-2 text-muted-foreground">
                    <Lamp state={view.problem === "offline" ? "idle" : "fault"} label={null} />
                    {view.problem === "failed"
                      ? SHELF_UNREAD
                      : contents === null
                        ? SHELF_NOT_HERE
                        : SHELF_OFFLINE}
                  </span>
                  <Button
                    variant="secondary"
                    className="h-11 rounded-sm border-0"
                    onClick={() => void refresh()}
                  >
                    Try again
                  </Button>
                </div>
              )}
              {offline && view.problem === null && contents !== null && (
                <p
                  role="status"
                  className="mt-2 flex items-center gap-2 text-muted-foreground text-sm"
                >
                  <Lamp state="idle" label={null} />
                  {SHELF_OFFLINE}
                </p>
              )}
              {(contents !== null || view.problem === null) && (
                <h2 id="keeperbook-pages" className="mt-7 mb-3 text-title">
                  Pages
                </h2>
              )}
              {pages !== null && pages.length === 0 && <p className="text-sm">{NO_PAGES}</p>}
              {pages !== null && pages.length > 0 && (
                <ul
                  aria-labelledby="keeperbook-pages"
                  className="grid grid-cols-[repeat(auto-fill,minmax(156px,1fr))] gap-x-4 gap-y-6 @min-[700px]:grid-cols-[repeat(auto-fill,minmax(216px,1fr))]"
                  onKeyDown={moveOverTiles}
                >
                  {pages.map((page) => (
                    <PageTile
                      key={page.id}
                      shelf={shelf}
                      page={page}
                      theme={theme}
                      draw={draw}
                      offline={offline}
                      tabStop={page.id === stop}
                      onOpen={openPage}
                      onRename={renamePage}
                      onTrash={trashPage}
                      onFocusTile={focusPage}
                    />
                  ))}
                </ul>
              )}
              <OtherNotes
                key={notebook?.id ?? "recent"}
                notes={notes}
                hidden={hidden}
                onRead={(note) => setReading(note)}
              />
            </>
          )}
        </main>
      </div>
      {asking?.kind === "name" && (
        <NameDialog
          request={asking.request}
          returnFocus={asking.returnFocus}
          onClose={() => setAsking(null)}
        />
      )}
      {asking?.kind === "trash" && (
        <TrashDialog
          page={asking.page}
          returnFocus={asking.returnFocus}
          remove={async (page) => {
            if (!stillMine()) throw new ShelfFailure("failed", "Somebody else is at work.");
            await shelf.remove(page);
            if (stillMine()) await refresh();
          }}
          onClose={() => setAsking(null)}
        />
      )}
    </div>
  );
}
