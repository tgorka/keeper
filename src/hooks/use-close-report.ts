import { useEffect } from "react";
import { shareCloseReport, tellBeforeClosing } from "@/lib/close-report";
import { followTypedFields } from "@/lib/typed-fields";

/** This page tells keeper what it holds unsaved, and hears from it that keeper ends. */
export function useCloseReport() {
  useEffect(() => {
    // Outside keeper there is nobody to tell.
    if (!("__TAURI_INTERNALS__" in window)) return;
    const stop = shareCloseReport();
    const unfollow = followTypedFields();
    // A phone or a tablet that puts keeper away may end it without a word.
    const isPutAway = () => {
      if (document.visibilityState === "hidden") void tellBeforeClosing();
    };
    document.addEventListener("visibilitychange", isPutAway);
    return () => {
      document.removeEventListener("visibilitychange", isPutAway);
      unfollow();
      stop();
    };
  }, []);
}
