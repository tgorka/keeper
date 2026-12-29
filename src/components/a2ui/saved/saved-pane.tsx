/**
 * What keeper's bar opens beside an agent's drawing (D-125): the list of saved states, one of them opened to
 * read, or the question before a save. Loaded at a press.
 *
 * Escape and the way back unwind the innermost first: the open state, then the list. The list keeps its row
 * and its scroll while a state is open.
 */
import { type KeyboardEvent, useCallback, useEffect, useRef, useState } from "react";
import type { HostLayout } from "@/components/a2ui/surface-host";
import { onOwnerChange, principalEpoch } from "@/lib/keeperbook/session/principal";
import { cn } from "@/lib/utils";
import type { Gate } from "./gate";
import type { Notice } from "./panel-bar";
import { SaveForm } from "./save-form";
import { SavedList } from "./saved-list";
import { SavedRead } from "./saved-read";
import { type PanelStates, rowKey, rowLink, type SavedRow } from "./use-panel-states";

export type SavedView =
  | { readonly kind: "list" }
  | { readonly kind: "read"; readonly row: SavedRow }
  | { readonly kind: "save" };

export interface StatesProps {
  readonly surfaceId: string;
  /** The panel's name: its title, else its id. */
  readonly title: string;
  readonly layout: HostLayout;
  /** The pane has a column of its own. */
  readonly beside: boolean;
  readonly states: PanelStates & { reload: () => Promise<PanelStates> };
  readonly view: SavedView;
  readonly onView: (view: SavedView) => void;
  readonly onClose: () => void;
  readonly onNotice: (notice: Notice | null) => void;
  /** One act at a time, of the bar's. */
  readonly gate: Gate;
}

/** Where a pane stands: in a slot under the bar, else on the right of the drawing or over all of it. */
function paneClass({ layout, beside, view }: Pick<StatesProps, "layout" | "beside" | "view">) {
  // A slot has no ground of its own and scrolls with what it stands in: nothing in it stays put.
  if (layout === "slot") return "order-first pt-2 [--pane-ground:transparent]";
  if (view.kind === "read")
    return "absolute inset-x-px top-0 bottom-px bg-background [--pane-ground:var(--background)]";
  return cn(
    "min-h-0 border-l border-border bg-background [--pane-ground:var(--background)]",
    // A pixel off the edges: the strip marks the panel in use with a line inside them.
    beside
      ? "mr-px mb-px w-[45%] max-w-[520px] shrink-0"
      : // In a narrow panel all of it: what would be left of the drawing beside it is cut-off words.
        "absolute top-0 right-px bottom-px w-[calc(100%-2px)] max-w-[414px] @max-[520px]/panel:max-w-none",
  );
}

export default function SavedPane(props: StatesProps) {
  const { surfaceId, title, view, states, onView, onClose, onNotice, gate } = props;
  /** The row the list goes back to. */
  const [at, setAt] = useState<string | null>(null);
  /** Bumps when who is signed in changes (startup settle, re-sign-in, switch, rotation) so SaveForm starts anew. */
  const [ownerEpoch, setOwnerEpoch] = useState(principalEpoch);
  useEffect(() => {
    setOwnerEpoch(principalEpoch());
    return onOwnerChange(() => setOwnerEpoch(principalEpoch()));
  }, []);
  const listed = useRef<HTMLDivElement>(null);
  const back = useCallback(() => {
    if (view.kind === "read") onView({ kind: "list" });
    else onClose();
  }, [view.kind, onView, onClose]);
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    // Not also the map's or the strip's.
    event.preventDefault();
    event.stopPropagation();
    back();
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: Escape is heard for everything in it
    <div
      data-layout={props.layout}
      className={cn("group/pane flex min-w-0 flex-col", paneClass(props))}
      onKeyDown={onKeyDown}
    >
      {view.kind === "save" ? (
        <SaveForm
          key={ownerEpoch}
          surfaceId={surfaceId}
          title={title}
          states={states}
          onCancel={onClose}
          onSaved={(key, text) => {
            setAt(key);
            onNotice({ text });
            onView({ kind: "list" });
          }}
        />
      ) : (
        <>
          <div
            ref={listed}
            className={cn("flex min-h-0 flex-1 flex-col", view.kind === "read" && "hidden")}
          >
            <SavedList
              states={states}
              at={at}
              shown={view.kind === "list"}
              surfaceId={surfaceId}
              say={onNotice}
              gate={gate}
              onOpen={(row) => {
                setAt(rowKey(row));
                onNotice(null);
                onView({ kind: "read", row });
              }}
            />
          </div>
          {view.kind === "read" && (
            <SavedRead
              gate={gate}
              key={rowKey(view.row)}
              row={view.row}
              link={rowLink(states, view.row)}
              surfaceId={surfaceId}
              onBack={back}
              onDone={(notice) => {
                void states.reload();
                onNotice(notice);
                onClose();
              }}
            />
          )}
        </>
      )}
    </div>
  );
}
