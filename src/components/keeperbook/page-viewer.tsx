/**
 * A `*.page.html` in a viewer (K3-REQ-04): the file finds its entry and is the page itself, live and
 * all; an older version of it is shown and not written in.
 */
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { filesReadonlyText } from "@/lib/ipc/client";
import { placeOfFile } from "@/lib/keeperbook/open-place";
import { stillPage } from "@/lib/keeperbook/session/still-page";
import type { PageSession } from "@/lib/keeperbook/types";
import type { PagePlace } from "@/lib/stores/keeperbook";
import { useLeadToPage } from "@/lib/viewers/leads-to-pages";
import { useMayChange } from "@/lib/viewers/may-change";
import type { ViewerProps } from "@/lib/viewers/types";
import { PageView } from "./page-view";

/** Said where nothing tells which drive the file is of, so it cannot be opened as a page. */
export const NO_DRIVE_SENTENCE =
  "This page lies in no drive this device holds, so it can’t be opened in Keeperbook.";
export const NOT_READ_SENTENCE = "keeper could not open this page.";

type Found =
  | { readonly kind: "looking" }
  | { readonly kind: "none"; readonly sentence: string }
  | { readonly kind: "place"; readonly place: PagePlace }
  | { readonly kind: "still"; readonly session: PageSession };

export default function PageViewer({ file, fileFrame, onHolds }: ViewerProps) {
  const mayChange = useMayChange();
  const lead = useLeadToPage();
  const [found, setFound] = useState<Found>({ kind: "looking" });
  const [attempt, setAttempt] = useState(0);
  const { name, profileId, relativePath, drive } = file;
  const { server, domain, entryId, contentId } = drive ?? {};

  // biome-ignore lint/correctness/useExhaustiveDependencies: the file's own coordinates, not the object a host makes on every render; `attempt` looks again.
  useEffect(() => {
    let live = true;
    const look = async (): Promise<Found> => {
      if (domain !== undefined && entryId !== undefined && contentId !== undefined) {
        const { text } = await filesReadonlyText(domain, entryId, contentId);
        return { kind: "still", session: stillPage(text) };
      }
      const place = await placeOfFile(coreClient(), file);
      return place === null
        ? { kind: "none", sentence: NO_DRIVE_SENTENCE }
        : { kind: "place", place };
    };
    setFound({ kind: "looking" });
    look().then(
      (next) => {
        if (live) setFound(next);
      },
      (error: unknown) => {
        logFailure("keeperbook.viewer")(error);
        if (live) setFound({ kind: "none", sentence: NOT_READ_SENTENCE });
      },
    );
    return () => {
      live = false;
    };
  }, [name, profileId, relativePath, server, domain, entryId, contentId, attempt]);

  const place = found.kind === "place" ? found.place : null;
  useEffect(() => {
    if (place !== null) lead?.(place);
  }, [place, lead]);

  // It is on its way to where it is written in.
  const leaves = lead !== null && found.kind === "place";
  switch (leaves ? "looking" : found.kind) {
    case "looking":
      return (
        <p role="status" className="p-4 text-muted-foreground text-xs">
          Opening the page…
        </p>
      );
    case "none":
      return (
        <div role="alert" className="flex flex-col items-start gap-3 p-4 text-sm">
          <p>{found.sentence}</p>
          <Button
            type="button"
            variant="outline"
            className="min-h-11"
            onClick={() => setAttempt((n) => n + 1)}
          >
            Try again
          </Button>
        </div>
      );
    case "place":
      return (
        <PageView
          location={found.place}
          readOnly={file.writeRefusal !== null}
          shown={!mayChange}
          fileFrame={fileFrame}
          onHolds={onHolds}
        />
      );
    case "still":
      return <PageView session={found.session} fileFrame={fileFrame} />;
  }
}
