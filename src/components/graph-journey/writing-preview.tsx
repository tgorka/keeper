import { ArrowRight, ArrowUpRight, Info } from "lucide-react";
import { type MouseEvent, useContext, useEffect, useState } from "react";
import type { GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { Atlas, FinderHit } from "./atlas";
import { DriveLookContext, NodeDrives } from "./drive-marks";
import { type Rect, shortDate } from "./layout";
import { hasPageParts, PagePartsContext } from "./page-parts";
import { usePressed } from "./pressed";
import { Said } from "./said";
import { Boulder, fileType } from "./stone-face";

const failed = logFailure("journey.preview");
/** Its failure is in the log; the words of the file stand in its place. */
const NOBODY = { refuse() {} };
type Details = Awaited<ReturnType<Atlas["preview"]>>;

interface Props {
  node: GraphRiverNodeVm;
  hit?: FinderHit;
  stone?: GraphRiverStoneVm;
  bounds: Rect;
  canOpen: boolean;
  onOpen(): void;
  onInspect(): void;
  onMenu(event: MouseEvent<HTMLElement>): void;
}

/** The preview has no selectable rows of its own. A file is still a row in its folder. */
export function WritingPreview({
  node,
  hit,
  stone,
  bounds,
  canOpen,
  onOpen,
  onMenu,
  onInspect,
}: Props) {
  const { atlas, hidden } = useContext(DriveLookContext);
  const [details, show] = useState<Details>(null);
  const folder = node.kind === "Collection";
  const { Icon, tone, badge } = fileType({
    title: node.title,
    extension: hit?.fileExtension,
    collection: folder,
    source: node.source,
  });
  const date = shortDate(node.date);
  useEffect(() => {
    if (!atlas) return;
    let live = true;
    // A key repeat can cross several entries in a frame. Abandon obsolete reads and
    // never show an answer from a previous row or a now hidden drive.
    const pending = requestAnimationFrame(() => {
      void atlas.preview(node, hidden, stone).then((value) => {
        if (live) show(value);
      }, failed);
    });
    return () => {
      live = false;
      cancelAnimationFrame(pending);
    };
  }, [atlas, hidden, node, stone]);
  const parts = useContext(PagePartsContext);
  const [place] = atlas?.placesOf(node.id) ?? [];
  const page = tone === "page" && place !== undefined && hasPageParts(parts) ? place : null;
  // Until its picture is here, and where it does not come, a page is told as any file.
  const PagePreview = usePressed(parts.preview, page !== null, NOBODY);
  const count = details?.count;
  const sentence = details?.sentence ?? stone?.sentence;
  return (
    <li
      className="journey-stone writing-preview"
      data-stone={folder ? node.id : undefined}
      data-preview={node.id}
      data-place="right"
      data-placed=""
      style={bounds}
      onContextMenu={(event) => {
        event.stopPropagation();
        onMenu(event);
      }}
    >
      <Boulder cutout="rock-lichen" />
      <Boulder cutout="floor-fern" />
      <div className="writing-caption">
        {page !== null && PagePreview !== null ? (
          <PagePreview
            at={{ server: page.drive.server, domain: page.drive.domain, node: page.id }}
            title={node.title}
            date={date}
          />
        ) : (
          <>
            <p className="writing-kind">
              <Icon size={15} aria-hidden />
              {folder ? "Folder" : (badge ?? node.source ?? node.kind)}
              {!folder && date && <time dateTime={node.date ?? undefined}> · {date}</time>}
              {count != null && (
                <span>
                  · {count} {count === 1 ? "item" : "items"}
                </span>
              )}
            </p>
            <h3 title={node.title}>
              {node.title} <NodeDrives id={node.id} />
            </h3>
            {sentence ? (
              <Said said={sentence} lines={bounds.height < 220 ? 2 : 4} hover />
            ) : details?.names.length ? (
              <p className="writing-names">{details.names.join(" · ")}</p>
            ) : null}
          </>
        )}
        <div className="writing-actions">
          {canOpen && (
            <button type="button" data-stone-button={folder ? node.id : undefined} onClick={onOpen}>
              Open{" "}
              {folder ? (
                <ArrowRight size={14} aria-hidden />
              ) : (
                <ArrowUpRight size={14} aria-hidden />
              )}
            </button>
          )}
          {!folder && (
            <button type="button" onClick={onInspect}>
              <Info size={14} aria-hidden /> Inspect
            </button>
          )}
        </div>
      </div>
    </li>
  );
}
