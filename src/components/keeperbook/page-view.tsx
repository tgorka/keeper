/**
 * The host of one page, wherever it is opened: Keeperbook itself, a viewer in Files, a file on the map
 * or in a window of its own. It has the page's session, and does for it what is the shelf's: a new page,
 * another name, a copy.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { UnreadableDraftBanner } from "@/components/files/unreadable-drafts";
import { Button } from "@/components/ui/button";
import { pageTitle } from "@/lib/keeperbook/page-name";
import type { OpenedPage } from "@/lib/keeperbook/session";
import {
  NOTEBOOKS_FOLDER,
  type PageEntry,
  type PageNames,
  ShelfFailure,
} from "@/lib/keeperbook/shelf";
import type { PageSession } from "@/lib/keeperbook/types";
import { useAccountStore } from "@/lib/stores/account";
import { keeperbookStore, type PagePlace } from "@/lib/stores/keeperbook";
import type { FileFrame } from "@/lib/viewers/file-frame";
import type { ViewerProps } from "@/lib/viewers/types";
import { type PageClipboard, PageClipboardContext } from "./canvas/clipboard";
import { NativeInkProvider } from "./native-ink-provider";
import { KeeperbookPage, type PageHandle } from "./page";
import { placeOfEntry } from "./place-of-entry";
import { openMade } from "./river/made-page";
import { keeperbookShelf } from "./shelf-host";
import { newPagePlace, useNewPagePlace } from "./use-new-page-place";
import { usePageSession } from "./use-page-session";

export type PageViewProps = {
  /** Back to where the page was opened from; absent where the surface around it has a way out. */
  readonly onBack?: () => void;
  /** That is the river map, and not the shelf. */
  readonly fromRiver?: boolean;
  /** Shows another page: a new one, or a copy. Without it this host shows it itself. */
  readonly onOpen?: (place: PagePlace) => void;
  /** Said by the place `location` was opened from: this person may not write there. */
  readonly readOnly?: boolean;
  /** The page is only shown here, whoever may write in it elsewhere: nothing is made of it or beside it. */
  readonly shown?: boolean;
  /** The frame of an opened file, which has the heading and the bar. */
  readonly fileFrame?: FileFrame;
  /** Told what has to be asked before the page goes. */
  readonly onHolds?: ViewerProps["onHolds"];
} & ({ readonly session: PageSession } | { readonly location: PagePlace });

export function PageView(props: PageViewProps) {
  const given = "location" in props ? props.location : null;
  const [other, setOther] = useState<PagePlace | null>(null);
  const location = other ?? given;
  const { opening, retry } = usePageSession(
    location,
    props.shown === true || (other === null && props.readOnly === true),
  );
  if (location === null) {
    const { session } = props as { session: PageSession };
    return (
      <Page
        session={session}
        location={null}
        reading
        onBack={props.onBack}
        onOpen={setOther}
        fileFrame={props.fileFrame}
      />
    );
  }
  if (opening.kind === "open") {
    return (
      <Page
        session={opening.session}
        location={location}
        reading={props.shown}
        onBack={props.onBack}
        fromRiver={props.fromRiver}
        onOpen={props.onOpen ?? setOther}
        fileFrame={props.fileFrame}
        onHolds={props.onHolds}
      />
    );
  }
  return (
    <section
      aria-label={location.title}
      className="flex min-h-0 min-w-0 flex-1 flex-col items-start gap-3 bg-background p-4 pt-[calc(1rem+var(--safe-top,0px))] text-foreground text-sm"
    >
      {opening.kind === "opening" ? (
        <p role="status" className="text-muted-foreground">
          Opening the page…
        </p>
      ) : (
        <p role="alert">{opening.sentence}</p>
      )}
      <div className="flex gap-2">
        {opening.kind === "failed" && (
          <Button type="button" variant="outline" className="min-h-11" onClick={retry}>
            Try again
          </Button>
        )}
        {props.onBack !== undefined && (
          <Button type="button" variant="ghost" className="min-h-11" onClick={props.onBack}>
            {props.fromRiver ? "River" : "Shelf"}
          </Button>
        )}
      </div>
    </section>
  );
}

/** The notebook a path lies in, by its folder; `null` for a page elsewhere in a drive. */
function notebookOf(path: string): string | null {
  const folder = path.slice(0, Math.max(0, path.lastIndexOf("/")));
  const name = folder.startsWith(`${NOTEBOOKS_FOLDER}/`)
    ? folder.slice(NOTEBOOKS_FOLDER.length + 1)
    : "";
  return name === "" || name.includes("/") ? null : name;
}

function Page({
  session,
  location,
  reading = false,
  onBack,
  fromRiver,
  onOpen,
  fileFrame,
  onHolds,
}: {
  session: PageSession;
  /** `null` for a page that is only shown: an older version of a file. */
  location: PagePlace | null;
  /** It is only shown, here or because it is an older version: it has no tools, and nothing is made of it. */
  reading?: boolean;
  onBack?: () => void;
  fromRiver?: boolean;
  onOpen: (place: PagePlace) => void;
  fileFrame?: FileFrame;
  onHolds?: ViewerProps["onHolds"];
}) {
  const account = useAccountStore((state) => state.vm.id);
  const handle = useRef<PageHandle | null>(null);
  /** The newer name the page was asked about, and both names it stands for. */
  const asked = useRef<{ readonly shown: string; readonly names: PageNames } | null>(null);
  /** Where it lies now: a renamed page has another path. */
  const lies = () => (session as Partial<OpenedPage>).place ?? null;
  const at = lies();
  const { server, domain } = location ?? {};
  const place =
    server === undefined || domain === undefined || at === null
      ? null
      : { server, domain, drive: at.drive };

  const beside = useNewPagePlace(reading ? null : place, () => lies()?.path);

  // A copy may go to another page of the same account and domain, and nowhere else (INV-2).
  const clipboard = useMemo((): PageClipboard | null => {
    if (server === undefined || domain === undefined) return null;
    const { picture } = session as Partial<OpenedPage>;
    return {
      scope: [account ?? "", server, domain].join("\n"),
      picture: async (src) => (await picture?.(src)) ?? null,
      addPicture: (file) => session.addImage(file, "picture"),
    };
  }, [session, account, server, domain]);

  useEffect(() => {
    if (onBack === undefined) return;
    const { setWithin } = keeperbookStore.getState();
    setWithin(() => handle.current?.back() ?? false);
    return () => setWithin(null);
  }, [onBack]);

  const shown = useRef(false);
  useEffect(() => {
    shown.current = true;
    return () => {
      shown.current = false;
    };
  }, []);

  // Written on while the other one was made, this page is asked once more. One that was left meanwhile opens nothing.
  const show = useCallback(
    async (made: PageEntry) =>
      handle.current?.leave(() => {
        // The path, the heading and the way back are the frame's, so it opens the file, by the entry the drive gives it.
        if (fileFrame === undefined) return onOpen(placeOfEntry(made));
        return openMade(placeOfEntry(made), {
          gone: () => !shown.current,
          open: ({ server, domain, entryId }) => {
            const { drive, path } = made;
            const name = path.slice(path.lastIndexOf("/") + 1);
            fileFrame.openFile({ server, domain, drive, entryId, name });
          },
        });
      }),
    [onOpen, fileFrame],
  );
  const nowhere = () =>
    Promise.reject(new ShelfFailure("no_drive", "Choose a drive to start writing."));

  return (
    <NativeInkProvider>
      <PageClipboardContext value={clipboard}>
        <div className="flex min-h-0 min-w-0 flex-1 flex-col">
          {fileFrame === undefined && location !== null && (
            <UnreadableDraftBanner domain={location.domain} entryId={location.entryId} />
          )}
          <KeeperbookPage
            ref={handle}
            session={session}
            notebookName={at === null ? null : notebookOf(at.path)}
            account={account ?? undefined}
            onClose={onBack}
            fromRiver={fromRiver}
            fileFrame={fileFrame}
            reading={reading}
            onHolds={onHolds}
            onNewPage={
              beside === null || reading
                ? undefined
                : async ({ template, title }) => {
                    const shelf = keeperbookShelf();
                    // The right may have gone since it was offered.
                    const now = await newPagePlace(shelf, beside.place, lies()?.path ?? "");
                    if (now === null) {
                      throw new ShelfFailure("failed", "You can only read this notebook.");
                    }
                    const { place, notebook } = now;
                    const name = title ?? undefined;
                    await show(await shelf.createPage(notebook ?? place, notebook, template, name));
                  }
            }
            onRename={
              place === null || at === null || reading
                ? undefined
                : async (title, over) => {
                    const path = lies()?.path ?? at.path;
                    const told = asked.current;
                    // What the person was shown last stands for both names as they were then.
                    const seen =
                      told?.shown === over
                        ? told.names
                        : { title: over, file: path.slice(path.lastIndexOf("/") + 1) };
                    const entry = entryAt(session as OpenedPage, place, path);
                    const names = await keeperbookShelf().rename(entry, title, seen);
                    asked.current = null;
                    if (names === null) return null;
                    const renamed = names.title !== null && names.title !== seen.title;
                    const shown = renamed ? (names.title ?? "") : pageTitle(names.file ?? "");
                    asked.current = { shown, names };
                    return shown;
                  }
            }
            onSaveCopy={
              place === null || reading
                ? undefined
                : async () => {
                    const { title } = session.model.doc.meta;
                    const copy = await keeperbookShelf().saveCopy(session, place, title);
                    if (copy === null) return nowhere();
                    await show(copy);
                  }
            }
          />
        </div>
      </PageClipboardContext>
    </NativeInkProvider>
  );
}

/** The open page as the shelf knows its pages. */
function entryAt(
  session: OpenedPage,
  place: { server: string; domain: string; drive: string },
  path: string,
): PageEntry {
  return {
    ...place,
    id: session.entryId,
    title: session.model.doc.meta.title,
    notebook: null,
    path,
    changedMs: 0,
    revision: "",
    state: session.state.save,
    conflictCopy: false,
  };
}
