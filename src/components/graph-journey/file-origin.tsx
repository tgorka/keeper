/**
 * Where a file of a drive is from, said once above its text (graph-modules E12 S4, D-95): that it is a copy
 * of something in Google, whether what is written here goes back, the way to the original, and while it was
 * changed on two sides the way to both texts. All of it is Rust's (`connection_origin`); a file of its drive
 * alone has nothing here.
 */
import { Files, Link2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { OutsideConflictProps } from "@/components/files/outside-conflict";
import { chosenWords, hasTwoTexts, PROVIDER_NAME } from "@/lib/connections";
import { logFailure } from "@/lib/failure";
import { connectionOrigin } from "@/lib/ipc/client";
import type { ConnectionOriginVm } from "@/lib/ipc/gen/ConnectionOriginVm";

export const EDITS_SENT = "Edits are sent";
export const EDITS_STAY = "Edits stay here";
export const ORIGINAL_LABEL = "Open the original";
export const BOTH_TEXTS_LABEL = "Show both texts";
export const BOTH_TEXTS_CLOSE = "Back to the file";
export const BOTH_NOT_LOADED = "keeper could not open the two texts. Go back and try again.";

/** The longest head that is asked with. */
const HEAD = 8_192;
/** While a choice is on its way there is no row here that would say it ended. */
const LOOK_AGAIN_MS = 5_000;

const log = logFailure("journey.viewer.origin");

/** The head of a text, whole: the rest is none of Rust's business here. */
function headOf(text: string | null): string | null {
  if (!text?.startsWith("---")) return null;
  const end = text.indexOf("\n---", 3);
  return end === -1 || end > HEAD ? null : `${text.slice(0, end)}\n---\n`;
}

/**
 * Where the file `entryId` is from, asked when it opens, after each of `turns`, when the window comes to the
 * front, and again and again while a choice waits for its runner; and a way to ask at once. `undefined`
 * until it was told; `null`: of its drive alone.
 */
export function useOrigin(
  domain: string,
  entryId: string | null,
  text: string | null,
  turns: number,
): [ConnectionOriginVm | null | undefined, () => void] {
  const [origin, setOrigin] = useState<{ of: string; vm: ConnectionOriginVm | null } | null>(null);
  const [asked, setAsked] = useState(0);
  const again = useCallback(() => setAsked((n) => n + 1), []);
  const head = headOf(text);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `turns` and `asked` ask the same again.
  useEffect(() => {
    if (entryId === null) return;
    let here = true;
    connectionOrigin(domain, entryId, head).then((vm) => {
      if (here) setOrigin({ of: entryId, vm });
    }, log);
    return () => {
      here = false;
    };
  }, [domain, entryId, head, turns, asked]);
  const now = origin !== null && origin.of === entryId ? origin.vm : undefined;
  const waits = now?.conflict?.settle?.chosen != null;
  useEffect(() => {
    window.addEventListener("focus", again);
    return () => window.removeEventListener("focus", again);
  }, [again]);
  useEffect(() => {
    if (!waits) return;
    const timer = setInterval(again, LOOK_AGAIN_MS);
    return () => clearInterval(timer);
  }, [waits, again]);
  return [now, again];
}

export function FileOrigin({
  origin: { provider, copy, url, sends, stays, conflict },
  bothOpen,
  onBoth,
  onOriginal,
}: {
  origin: ConnectionOriginVm;
  bothOpen: boolean;
  onBoth(): void;
  onOriginal(url: string): void;
}) {
  const settle = conflict?.settle ?? null;
  const said =
    settle?.chosen != null
      ? chosenWords(settle.chosen)
      : [conflict?.why, settle?.again].filter(Boolean).join(". ").replace(/\.$/, "");
  return (
    <div className="journey-viewer-banner flex-wrap gap-x-3 gap-y-1" data-slot="file-origin">
      {copy && (
        <p className="flex items-center gap-1.5">
          <Link2 className="size-3.5 shrink-0" aria-hidden />
          <span>
            <strong className="font-medium">{PROVIDER_NAME[provider]} copy.</strong>{" "}
            {sends ? EDITS_SENT : EDITS_STAY}.{stays !== null && ` ${stays}`}
          </span>
        </p>
      )}
      {/* The two texts say it themselves while they stand there. */}
      {said !== "" && !bothOpen && <p role="status">{said}.</p>}
      <span className="ml-auto flex flex-wrap gap-2">
        {conflict !== null && hasTwoTexts(conflict) && (
          <button
            type="button"
            className="journey-viewer-button"
            aria-expanded={bothOpen}
            onClick={onBoth}
          >
            <Files className="size-3.5" aria-hidden />
            {bothOpen ? BOTH_TEXTS_CLOSE : BOTH_TEXTS_LABEL}
          </button>
        )}
        {url !== null && (
          <button type="button" className="journey-viewer-button" onClick={() => onOriginal(url)}>
            {ORIGINAL_LABEL}
          </button>
        )}
      </span>
    </div>
  );
}

type Pair = typeof import("@/components/files/outside-conflict").OutsideConflict;
/** Kept for as long as the window is open. */
let loaded: Pair | null = null;

/** Both texts and the choice between them: the press that opens them loads them. */
export function BothTexts(props: OutsideConflictProps) {
  const [Part, setPart] = useState<Pair | null>(() => loaded);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (loaded !== null) return;
    let here = true;
    import("@/components/files/outside-conflict").then(
      (module) => {
        loaded = module.OutsideConflict;
        if (here) setPart(() => module.OutsideConflict);
      },
      (error: unknown) => {
        log(error);
        if (here) setFailed(true);
      },
    );
    return () => {
      here = false;
    };
  }, []);
  if (Part !== null) return <Part {...props} />;
  return (
    <p role={failed ? "alert" : "status"} className="px-3 py-2 text-xs">
      {failed ? BOTH_NOT_LOADED : "Opening both texts…"}
    </p>
  );
}
