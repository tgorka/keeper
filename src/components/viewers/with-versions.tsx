/**
 * A file with the list of its versions beside it, or above it where there is little room
 * (graph-modules E09 S1). The list loads with the press that opens it, and what it says or cannot say
 * leaves the file where it is: the file goes out of sight only while one of its older versions, or a
 * comparison, stands in its place, and keeps its text, its caret and its scroll meanwhile.
 */
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import { cn } from "@/lib/utils";
import type { FileVersionsProps } from "./file-versions";

type List = typeof import("./file-versions").FileVersions;

export const VERSIONS_NOT_LOADED = "keeper could not open the versions. Close them and try again.";

/** Kept for as long as the window is open. */
let loaded: List | null = null;

export function WithVersions({
  versions,
  children,
}: {
  /** The list, or `null` while it is closed. */
  versions: Omit<FileVersionsProps, "onShowing"> | null;
  /** The file. */
  children: ReactNode;
}) {
  const [List, setList] = useState<List | null>(() => loaded);
  const [failed, setFailed] = useState(false);
  const [showing, setShowing] = useState(false);
  const open = versions !== null;

  // Closed, the list leaves the focus where it was opened from, if nobody took it elsewhere.
  const openedFrom = useRef<Element | null>(null);
  useLayoutEffect(() => {
    if (open) openedFrom.current = document.activeElement;
  }, [open]);
  useEffect(() => {
    if (!open) return;
    return () => {
      const { activeElement: at } = document;
      const from = openedFrom.current;
      if ((at === null || at === document.body) && from instanceof HTMLElement) from.focus();
    };
  }, [open]);

  useEffect(() => {
    if (!open || loaded !== null) return;
    let live = true;
    setFailed(false);
    import("./file-versions").then(
      (module) => {
        loaded = module.FileVersions;
        if (live) setList(() => module.FileVersions);
      },
      (error: unknown) => {
        logFailure("files.versionsPart")(error);
        if (live) setFailed(true);
      },
    );
    return () => {
      live = false;
    };
  }, [open]);

  return (
    <div className="@container flex min-h-0 min-w-0 flex-1 flex-col">
      <div className="flex min-h-0 flex-1 flex-col @2xl:flex-row">
        {open && List !== null && <List {...versions} onShowing={setShowing} />}
        {open && List === null && (
          <p
            role={failed ? "alert" : "status"}
            className="border-b px-3 py-2 text-xs text-muted-foreground last:border-b-0"
          >
            {failed ? VERSIONS_NOT_LOADED : "Opening the versions…"}
          </p>
        )}
        <div className={cn("min-h-0 min-w-0 flex-1 flex-col", open && showing ? "hidden" : "flex")}>
          {children}
        </div>
      </div>
    </div>
  );
}
