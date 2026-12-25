import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { PageDoc, PageModel, PageSession, PageSessionState } from "@/lib/keeperbook/types";
import { SAVING_AFTER_MS, type SaveLabel, saveLabel, waitsToShow } from "./save-state";

export function usePageDoc(model: PageModel): PageDoc {
  return useSyncExternalStore(
    (listener) => model.subscribe(listener),
    () => model.doc,
  );
}

export function useSessionState(session: PageSession): PageSessionState {
  const [state, setState] = useState(session.state);
  useEffect(() => {
    setState(session.state);
    return session.subscribe(setState);
  }, [session]);
  return state;
}

/** The words for the present state; a save that is quick enough is never told. */
export function useSaveLabel(state: PageSessionState): SaveLabel {
  const { save } = state;
  const [shown, setShown] = useState(save);
  const rejoined = useRef(false);
  if (shown === "offline" && save !== "offline") rejoined.current = true;
  if (save === "saved" || save === "offline") rejoined.current = false;
  const waits = waitsToShow(shown, save);
  useEffect(() => {
    if (!waits) {
      setShown(save);
      return;
    }
    const timer = setTimeout(() => setShown(save), SAVING_AFTER_MS);
    return () => clearTimeout(timer);
  }, [waits, save]);
  return saveLabel(waits ? shown : save, state, rejoined.current);
}
