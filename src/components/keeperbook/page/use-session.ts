import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import type { PageDoc, PageModel, PageSession, PageSessionState } from "@/lib/keeperbook/types";

export function usePageDoc(model: PageModel): PageDoc {
  const subscribe = useCallback((listener: () => void) => model.subscribe(listener), [model]);
  return useSyncExternalStore(subscribe, () => model.doc);
}

export function useSessionState(session: PageSession): PageSessionState {
  const [state, setState] = useState(session.state);
  useEffect(() => {
    setState(session.state);
    return session.subscribe(setState);
  }, [session]);
  return state;
}
