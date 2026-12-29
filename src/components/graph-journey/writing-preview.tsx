import { ArrowRight, ArrowUpRight, Info, MessageCirclePlus } from "lucide-react";
import { type MouseEvent, type ReactNode, useContext, useEffect, useRef, useState } from "react";
import type { GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { ASK_ABOUT } from "./ask-gate";
import type { Atlas, FinderHit } from "./atlas";
import { useCame } from "./came";
import { DriveLookContext, NodeDrives } from "./drive-marks";
import { type Rect, shortDate } from "./layout";
import { NodeTimes } from "./node-times";
import { pageAt, previewPart } from "./page-at";
import { usePressed } from "./pressed";
import { ReferenceMark, referenceOf } from "./reference";
import { ReferenceLine } from "./reference-line";
import { Said } from "./said";
import { Boulder, fileType } from "./stone-face";

const failed = logFailure("journey.preview");
/** Its failure is in the log; the words of the file stand in its place. */
const NOBODY = { refuse() {} };
type Details = Awaited<ReturnType<Atlas["preview"]>>;

interface Props {
  node: GraphRiverNodeVm;
  hit?: FinderHit;
  links?: ReactNode;
  stone?: GraphRiverStoneVm;
  bounds: Rect;
  canOpen: boolean;
  ask?: {
    title: string;
    shortcut?: string;
    onAsk(options?: { keyboard?: boolean }): void;
  } | null;
  onOpen(): void;
  onInspect(): void;
  onMenu(event: MouseEvent<HTMLElement>): void;
}

/** The preview has no selectable rows of its own. A file is still a row in its folder. */
export function WritingPreview({
  node,
  hit,
  links,
  stone,
  bounds,
  canOpen,
  ask = null,
  onOpen,
  onMenu,
  onInspect,
}: Props) {
  const { atlas, hidden, pages } = useContext(DriveLookContext);
  const [details, show] = useState<Details>(null);
  const folder = node.kind === "Collection";
  const {
    Icon,
    badge,
    title = node.title,
  } = fileType({
    title: node.title,
    extension: hit?.fileExtension,
    collection: folder,
    source: node.source,
  });
  const file = details?.file;
  const reference = referenceOf(file?.node ?? node);
  const said = typeof badge === "string" || badge === null ? badge : "Keeperbook page";
  const kind = folder ? "Folder" : (said ?? reference?.words ?? node.source ?? node.kind);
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
  const page = pageAt(pages, hit, atlas?.placesOf(node.id)[0] ?? null);
  // Until its picture is here, and where it does not come, a page is told as any file.
  const PagePreview = usePressed(previewPart(pages), page !== null, NOBODY);
  const li = useRef<HTMLLIElement>(null);
  useCame(li, node.id, bounds.left, bounds.top, PagePreview !== null);
  const count = details?.count;
  const sentence = details?.sentence ?? stone?.sentence;
  return (
    <li
      ref={li}
      className="journey-stone writing-preview"
      data-stone={folder ? node.id : undefined}
      data-stone-title={folder ? node.title : undefined}
      data-preview={node.id}
      data-preview-title={node.title}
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
          <PagePreview at={page} title={title} date={shortDate(node.date)} />
        ) : (
          <>
            <p className="writing-kind">
              {file && reference ? (
                <ReferenceLine model={file} preview={kind} />
              ) : (
                <>
                  {reference ? <ReferenceMark sole node={node} /> : <Icon size={15} aria-hidden />}
                  <span>{kind}</span>
                </>
              )}
              {!folder && <NodeTimes times={file?.times} preview={{ date: node.date ?? null }} />}
              {count != null && (
                <span>
                  · {count} {count === 1 ? "item" : "items"}
                </span>
              )}
            </p>
            <h3 title={title}>
              {title} <NodeDrives id={node.id} />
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
          {ask !== null && (
            <button
              type="button"
              className="writing-action-icon"
              data-testid="preview-ask-about"
              aria-label={ASK_ABOUT}
              title={ask.title}
              aria-keyshortcuts={ask.shortcut}
              onClick={(event) => {
                event.stopPropagation();
                ask.onAsk({ keyboard: event.detail === 0 });
              }}
            >
              <MessageCirclePlus size={15} aria-hidden />
            </button>
          )}
          {links}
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

export { rowCounts } from "./connection-counts";
