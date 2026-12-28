/**
 * Lazy inline proposed-texts host rendered inside a folder stone's face on press (all-in-river
 * E02-REQ-06). Loaded through `pressed.ts` so `journey lazy JS` pays zero bytes until a person
 * opens proposed texts on a folder stone.
 */
import { type ComponentType, type KeyboardEvent, useEffect, useRef, useState } from "react";
import { underDialog } from "@/lib/chord";
import { logFailure } from "@/lib/failure";
import { typesElsewhere } from "@/lib/typing";
import type { FolderTextsStoneProps, JourneyShell } from "./shell-port";

const FOLDER_TEXTS_CACHE = new WeakMap<
  NonNullable<JourneyShell["folderTexts"]>,
  ComponentType<FolderTextsStoneProps>
>();

export function FolderTextsPanel({
  load,
  ...props
}: FolderTextsStoneProps & { load: NonNullable<JourneyShell["folderTexts"]> }) {
  const { onClose } = props;
  const [loaded, setLoaded] = useState<{
    loader: NonNullable<JourneyShell["folderTexts"]>;
    Component: ComponentType<FolderTextsStoneProps>;
  } | null>(() => {
    const cached = FOLDER_TEXTS_CACHE.get(load);
    return cached === undefined ? null : { loader: load, Component: cached };
  });
  const [failedLoader, setFailedLoader] = useState<NonNullable<JourneyShell["folderTexts"]> | null>(
    null,
  );
  const failed = failedLoader === load;
  const ready = loaded !== null && loaded.loader === load;
  const backRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (ready) return;
    void failed;
    const id = requestAnimationFrame(() => {
      if (!typesElsewhere(null)) backRef.current?.focus();
    });
    return () => cancelAnimationFrame(id);
  }, [ready, failed]);

  useEffect(() => {
    if (ready) return;
    const cached = FOLDER_TEXTS_CACHE.get(load);
    if (cached !== undefined) {
      setLoaded({ loader: load, Component: cached });
      setFailedLoader((prev) => (prev === load ? null : prev));
      return;
    }
    if (failed) return;
    let live = true;
    load().then(
      (Component) => {
        FOLDER_TEXTS_CACHE.set(load, Component);
        if (live) {
          setLoaded({ loader: load, Component });
          setFailedLoader((prev) => (prev === load ? null : prev));
        }
      },
      (raw: unknown) => {
        logFailure("river.folderTexts")(raw);
        if (live) setFailedLoader(() => load);
      },
    );
    return () => {
      live = false;
    };
  }, [load, ready, failed]);

  if (ready) {
    const Panel = loaded.Component;
    return <Panel {...props} />;
  }
  // As on the review itself: what is pressed here is not for the map, or an arrow would leave the folder.
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "Escape") {
      if (event.defaultPrevented || event.nativeEvent.isComposing || underDialog()) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) onClose();
      return;
    }
    if (event.key !== "Tab" && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.stopPropagation();
    }
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: it hears the keys of the buttons in it.
    <div
      className="dark room-river place-stone-surface folder-texts-stone"
      data-folder-texts-stone=""
      onKeyDown={onKeyDown}
    >
      <div className="folder-texts-head">
        <button
          ref={backRef}
          type="button"
          className="place-stone-act place-stone-act-quiet place-stone-back"
          onClick={onClose}
        >
          <span className="place-stone-act-label">Back to folder</span>
        </button>
      </div>
      <div className="place-stone-body-state">
        <p className="place-stone-empty" role="status">
          {failed ? "This could not be loaded." : "Opening proposed texts…"}
        </p>
        {failed && (
          <div className="place-stone-acts">
            <button type="button" className="place-stone-act" onClick={() => setFailedLoader(null)}>
              Try again
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
