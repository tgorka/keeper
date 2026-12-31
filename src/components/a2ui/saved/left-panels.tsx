/**
 * The panels that can neither be drawn nor kept (`a2ui.kept_list`'s `left`), at the end of every panel's
 * list (D-125). All that can be done with one is to delete it, and that is asked first.
 */
import {
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import type { LeftPanel, LeftWhy } from "@/lib/core/gen/modules/a2ui";
import { formatFileSize } from "@/lib/file-size";
import { ownerNow } from "@/lib/keeperbook/session/principal";
import { plainLine } from "@/lib/stores/a2ui/saved-names";
import { removeKept } from "@/lib/stores/a2ui/state-acts";
import { AskFirst } from "./ask-first";
import { type Gate, resting } from "./gate";
import { isHere } from "./list-place";
import type { Say } from "./notice-line";
import { keptSentence, quoted } from "./row-acts";

const WHY: Record<LeftWhy, string> = {
  too_large: "Too large to keep",
  not_written: "Couldn’t be written when keeper tried to keep it",
};
const NAMELESS = "A panel without a name";

export function LeftPanels({
  left,
  reload,
  say,
  gate,
  box,
  closeRef,
}: {
  left: readonly LeftPanel[];
  reload: () => Promise<unknown>;
  say: Say;
  gate: Gate;
  /** The list it stands in. */
  box: HTMLElement | null;
  /** Lets the list unwind an open delete question on Escape from anywhere in `[data-saved-list]`. */
  closeRef?: RefObject<(() => boolean) | null>;
}) {
  const { busy } = gate;
  const [asked, setAsked] = useState<string | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  /** Deleted, and in the last reading still. */
  const [gone, setGone] = useState<readonly string[]>([]);
  const shown = left.filter((panel) => !gone.includes(panel.surface_id));
  const askedOpen =
    asked !== null && shown.some((panel) => panel.surface_id === asked) ? asked : null;
  useEffect(() => {
    if (asked !== null && askedOpen === null) setAsked(null);
  }, [asked, askedOpen]);
  /** A question stands open, and can say why it was not done. */
  const stands = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const id = useId();
  const cancel = useCallback(
    (surfaceId: string) => {
      setAsked(null);
      document.getElementById(`${id}-${surfaceId}`)?.focus();
    },
    [id],
  );
  useLayoutEffect(() => {
    stands.current = askedOpen !== null;
    if (closeRef !== undefined) {
      closeRef.current =
        askedOpen === null
          ? null
          : () => {
              if (!busy) cancel(askedOpen);
              return true;
            };
    }
    return () => {
      stands.current = false;
      if (closeRef !== undefined) closeRef.current = null;
    };
  }, [askedOpen, busy, cancel, closeRef]);
  const remove = async ({ surface_id: surfaceId, title }: LeftPanel) => {
    const owner = ownerNow();
    const told = keptSentence(
      title ? quoted(title) : NAMELESS,
      await removeKept({ surface_id: surfaceId }),
    );
    if (!owner.still()) return;
    void reload();
    if (!("done" in told)) {
      if (stands.current) setFailed(told.why);
      else say({ text: told.late });
      return;
    }
    setAsked(null);
    setGone((was) => [...was, surfaceId]);
    say({ text: told.done });
    if (isHere(box)) heading.current?.focus();
  };
  return (
    <section
      aria-labelledby={`${id}-heading`}
      className="flex flex-col pb-3"
      onKeyDown={(event) => {
        // Radix `DismissableLayer` prevents Escape in capture phase while `[data-saved-part]` is
        // mounted, so do not bail on `event.defaultPrevented` here (matching `SavedList`).
        if (event.key !== "Escape" || askedOpen === null || event.nativeEvent.isComposing) {
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        if (!busy) cancel(askedOpen);
      }}
    >
      <h4
        ref={heading}
        id={`${id}-heading`}
        tabIndex={-1}
        className="flex items-baseline gap-2 px-3 pt-3 pb-1.5 text-sm font-semibold outline-none"
      >
        Cannot be opened
        <span className="font-mono text-xs font-normal text-muted-foreground tabular-nums">
          {shown.length}
        </span>
      </h4>
      <p className="px-3 pb-1 text-meta text-muted-foreground">
        keeper can neither show these nor keep their last state. It tries again each time it starts.
      </p>
      {/* biome-ignore lint/a11y/noRedundantRoles: WebKit drops a list's role once its markers are styled away */}
      <ul role="list" className="m-0 flex list-none flex-col gap-0.5 px-1 py-0">
        {shown.map((panel) => {
          const { surface_id: surfaceId, title, bytes, why } = panel;
          const name = plainLine(title ?? "") || NAMELESS;
          const open = askedOpen === surfaceId;
          return (
            <li key={surfaceId}>
              <div className="flex min-w-0 items-center gap-2 px-2 py-1.5">
                <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <span className="min-w-0 break-words text-sm font-medium">
                    <bdi>{name}</bdi>
                  </span>
                  <span className="text-meta text-muted-foreground">
                    {WHY[why] ?? "Couldn’t be kept"} · {formatFileSize(bytes)}
                  </span>
                </div>
                <Button
                  id={`${id}-${surfaceId}`}
                  type="button"
                  variant="outline"
                  size="sm"
                  aria-label={`Delete ${name}…`}
                  aria-expanded={open}
                  {...resting(busy)}
                  onClick={() => {
                    if (busy) return;
                    setFailed(null);
                    setAsked(open ? null : surfaceId);
                  }}
                >
                  Delete…
                </Button>
              </div>
              {open && (
                <div data-saved-part>
                  <AskFirst
                    question={
                      <>
                        Delete “<bdi>{name}</bdi>” from this device?
                      </>
                    }
                    busy={busy}
                    failed={failed}
                    onCancel={() => cancel(surfaceId)}
                    onDelete={() => void gate.alone(() => remove(panel))}
                  >
                    Anything typed on it and not sent goes too. A newer keeper, or a start with more
                    room, might still show or keep it; once it is deleted, this device cannot bring
                    it back.
                  </AskFirst>
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
