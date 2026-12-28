/**
 * The panels that can neither be drawn nor kept (`a2ui.kept_list`'s `left`), at the end of every panel's
 * list (D-125). All that can be done with one is to delete it, and that is asked first.
 */
import { useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import type { LeftPanel, LeftWhy } from "@/lib/core/gen/modules/a2ui";
import { formatFileSize } from "@/lib/file-size";
import { plainLine } from "@/lib/stores/a2ui/saved-names";
import { removeKept } from "@/lib/stores/a2ui/state-acts";
import { AskFirst } from "./ask-first";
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
}: {
  left: readonly LeftPanel[];
  reload: () => Promise<unknown>;
  say: Say;
}) {
  const [asked, setAsked] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const id = useId();
  const cancel = (surfaceId: string) => {
    setAsked(null);
    document.getElementById(`${id}-${surfaceId}`)?.focus();
  };
  const remove = async ({ surface_id: surfaceId, title }: LeftPanel) => {
    if (busy) return;
    setBusy(true);
    const told = keptSentence(
      title ? quoted(title) : NAMELESS,
      await removeKept({ surface_id: surfaceId }),
    );
    await reload();
    setBusy(false);
    if ("failed" in told) {
      setFailed(told.failed);
      return;
    }
    setAsked(null);
    say({ text: told.done });
    heading.current?.focus();
  };
  return (
    <section aria-labelledby={`${id}-heading`} className="flex flex-col pb-3">
      <h4
        ref={heading}
        id={`${id}-heading`}
        tabIndex={-1}
        className="flex items-baseline gap-2 px-3 pt-3 pb-1.5 text-sm font-semibold outline-none"
      >
        Cannot be opened
        <span className="font-mono text-xs font-normal text-muted-foreground tabular-nums">
          {left.length}
        </span>
      </h4>
      <p className="px-3 pb-1 text-meta text-muted-foreground">
        keeper can neither show nor keep these. They stay on this device until you delete them.
      </p>
      {/* biome-ignore lint/a11y/noRedundantRoles: WebKit drops a list's role once its markers are styled away */}
      <ul role="list" className="m-0 flex list-none flex-col gap-0.5 px-1 py-0">
        {left.map((panel) => {
          const { surface_id: surfaceId, title, bytes, why } = panel;
          const name = plainLine(title ?? "") || NAMELESS;
          const open = asked === surfaceId;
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
                  disabled={busy}
                  onClick={() => {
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
                    onDelete={() => void remove(panel)}
                  >
                    It is on this device alone, and nothing brings it back.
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
