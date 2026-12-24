/**
 * Keeper's own viewer over the map for what a module opens itself (`node/open/v1`, D-77; graph-modules
 * E03 S5): the frame, which is alike for every module, and in it the module's fill, which draws the
 * rest. A chunk of its own, which comes with the module's code by the press that opens something.
 *
 * The frame says what is open and closes it, by Escape, its cross or *Back to river*; the map under it
 * stays as it was. A fill is only given what was opened, and keeps Escape for itself where it needs it
 * (`preventDefault`).
 *
 * The fills are bound here and not in `nodes.tsx`: what that binds is loaded as the map opens.
 */
import "./node-open.css";
import { ArrowLeft, X } from "lucide-react";
import { type ComponentType, type ReactNode, useEffect, useRef } from "react";
import type { NodeOpenProps } from "@/components/graph-journey/shell-port";
import { Slot } from "@/components/layout/slot";
import type { NodeSlotProps } from "./nodes";

/** How a module opens what is its own: the one of a node's four slots that draws. */
export const NODE_OPEN_SLOT = "node/open/v1";

/** A fill of {@link NODE_OPEN_SLOT}: nothing of it is drawn before {@link load} has brought it. */
export interface PressedFill<P extends object> {
  (props: P): ReactNode;
  load(): Promise<void>;
}

/** What a module opens its things with, in a chunk of its own: the press that opens one loads it. */
export function pressedFill<P extends object>(
  load: () => Promise<{ default: ComponentType<P> }>,
): PressedFill<P> {
  let Held: ComponentType<P> | null = null;
  return Object.assign((props: P) => Held !== null && <Held {...props} />, {
    load: async () => {
      Held = (await load()).default;
    },
  });
}

/** The fills, by their component id: `<module>.open`. */
export const NODE_OPENERS: Readonly<Record<string, PressedFill<NodeSlotProps>>> = {
  "recordings.open": pressedFill<NodeSlotProps>(async () => ({
    default: (await import("@/lib/places/recordings-open")).RecordingsOpen,
  })),
  "logs.open": pressedFill<NodeSlotProps>(async () => ({
    default: (await import("@/lib/places/logs-open")).LogsOpen,
  })),
  "rooms.open": pressedFill<NodeSlotProps>(async () => ({
    default: (await import("@/lib/places/rooms-open")).RoomsOpen,
  })),
  "versions.open": pressedFill<NodeSlotProps>(async () => ({
    default: (await import("@/lib/places/old-versions-open")).OldVersionsOpen,
  })),
  // No module of a drive's: what a node stands for outside keeper, by its locator's kind (D-83).
  "source.open": pressedFill<NodeSlotProps>(async () => ({
    default: (await import("@/lib/sources/source-open")).SourceOpen,
  })),
  // A file that was changed here and at the source it is followed from (D-95).
  "sync.open": pressedFill<NodeSlotProps>(async () => ({
    default: (await import("@/lib/places/sync-open")).SyncOpen,
  })),
};

const NONE: readonly never[] = [];
const fillOf = (module: string) => `${module}.open`;

export function NodeOpen({ opened, onClose }: NodeOpenProps) {
  const dialog = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    dialog.current?.focus();
    // A button of the fill may go as it is pressed, and the focus with it to the page: the keys are
    // still this frame's.
    const onKeyDown = (event: KeyboardEvent) => {
      if (document.activeElement !== document.body || event.defaultPrevented) return;
      if (event.key === "Tab") dialog.current?.focus();
      if (event.key === "Escape") {
        event.preventDefault();
        close.current();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);
  return (
    <div className="journey-viewer-backdrop">
      <div
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-label={opened.title}
        tabIndex={-1}
        className="journey-viewer node-open"
        data-module={opened.module}
        onKeyDown={(event) => {
          if (event.key !== "Escape" || event.defaultPrevented) return;
          event.preventDefault();
          event.stopPropagation();
          onClose();
        }}
      >
        <header className="journey-viewer-head">
          <span className="journey-viewer-brand">keeper</span>
          <h2 className="journey-viewer-name">
            <span className="truncate" title={opened.title}>
              {opened.title}
            </span>
          </h2>
          <button
            type="button"
            className="journey-viewer-close"
            aria-label="Close viewer"
            onClick={onClose}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>
        <div className="journey-viewer-body">
          <Slot<NodeSlotProps>
            id={NODE_OPEN_SLOT}
            fills={NODE_OPENERS}
            only={({ id }) => id === fillOf(opened.module)}
            props={{
              module: opened.module,
              space: "viewer",
              settings: NONE,
              at: opened.at ?? NONE,
              opened,
            }}
          />
        </div>
        <footer className="journey-viewer-foot">
          <button type="button" className="journey-viewer-button" onClick={onClose}>
            <ArrowLeft className="size-3.5" aria-hidden />
            Back to river
          </button>
        </footer>
      </div>
    </div>
  );
}

/** The viewer, once the code that `module` opens its things with is here too. */
export async function openerFor(module: string): Promise<ComponentType<NodeOpenProps>> {
  const fill = NODE_OPENERS[fillOf(module)];
  if (fill === undefined) throw new Error(`no fill of ${NODE_OPEN_SLOT} opens "${module}"`);
  await fill.load();
  return NodeOpen;
}
