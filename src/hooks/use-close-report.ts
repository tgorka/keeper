import { useEffect } from "react";
import { shareCloseReport } from "@/lib/close-report";

/** This page tells keeper what it holds unsaved, and hears from it that keeper ends. */
export function useCloseReport() {
  useEffect(() => {
    // Outside keeper there is nobody to tell.
    if (!("__TAURI_INTERNALS__" in window)) return;
    return shareCloseReport();
  }, []);
}
