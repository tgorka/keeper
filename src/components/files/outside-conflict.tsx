/**
 * A file that was changed here and at the source it is followed from (graph-modules E12 S4, D-95): both
 * texts, compared line by line by the comparison every file's versions have, and the choice between them.
 * It is one for the row of a conflict under Sync and for the head of the file's own viewer.
 *
 * Nothing is written here. A choice goes to the connection's runner as a run, and until that ends this says
 * what was chosen and to whom it went; what became of it Rust says (`ConnectionSettleVm`). The text that was
 * not chosen stays among the file's versions.
 *
 * It loads with the press that opens it.
 */
import { ExternalLink } from "lucide-react";
import { type MouseEvent, type ReactNode, useEffect, useId, useState } from "react";
import { Button } from "@/components/ui/button";
import { SIDE_WORDS } from "@/components/viewers/compared-words";
import { Compared, versionTime } from "@/components/viewers/file-versions";
import { VersionBody } from "@/components/viewers/version-body";
import { chosenWords, PROVIDER_NAME } from "@/lib/connections";
import { coreClient, isCoreError } from "@/lib/core";
import type { CompareAnswer } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionFindVm } from "@/lib/ipc/gen/ConnectionFindVm";
import { syncErrorMessage } from "@/lib/stores/sync";
import type { ViewerFile } from "@/lib/viewers";

export type Side = "here" | "outside";

export const KEEP_LABEL: Record<Side, string> = {
  here: "Keep the one here",
  outside: "Keep the outside one",
};
export const READ_LABEL: Record<Side, string> = {
  here: "Read the one here",
  outside: "Read the outside one",
};
export const COMPARE_LABEL = "Compare the two";
export const OPEN_ORIGINAL_LABEL = "Open the original";
export const NO_OUTSIDE_SENTENCE =
  "The outside text is not in this drive, so the two cannot be compared here.";
export const BOTH_UNREACHABLE =
  "The server cannot be reached, so the two texts cannot be compared now.";
export const NOT_COMPARED = "keeper could not compare the two texts.";
export const NOT_SENT = "keeper could not ask for it on this device.";

export interface OutsideConflictProps {
  domain: string;
  /** The domain's server; asked for when the host does not know it. */
  server?: string;
  provider: ConnectionDocumentVm["provider"];
  /** As Rust tells it now: it changes while a choice is on its way. */
  conflict: ConnectionFindVm;
  /** What the viewer registry goes by. */
  name: string;
  kind: ViewerFile["kind"];
  /** Opens the original, where its address is known. */
  onOriginal?: () => void;
  /** Why nothing can be chosen here at the moment: text that was not saved yet. */
  off?: string | null;
  /** Sends the choice: a sentence says why it was not. */
  /** Absent where the choice is not to be made: the two texts are only read. */
  keep?(side: Side): Promise<string | null>;
}

type Read =
  | { kind: "comparing" }
  | { kind: "compared"; answer: CompareAnswer }
  | { kind: "failed"; sentence: string };

const log = logFailure("files.outsideConflict");

/** A link in either text leads nowhere by itself: the webview never navigates. A host may follow it. */
function stay(event: MouseEvent) {
  const inside = event.nativeEvent.composedPath();
  if (inside.some((at) => at instanceof HTMLAnchorElement)) event.preventDefault();
}

/** Both texts, compared; asked again when either is another one. */
function useCompared({ domain, server, conflict }: OutsideConflictProps): Read | null {
  const { entryId, settle } = conflict;
  const from = settle?.revision ?? null;
  const to = settle?.outside?.revision ?? null;
  const toEntry = settle?.outside?.entryId ?? null;
  const [read, setRead] = useState<Read>({ kind: "comparing" });
  useEffect(() => {
    if (entryId === null || from === null || to === null || toEntry === null) return;
    let here = true;
    const ask = async (): Promise<CompareAnswer> => {
      const client = coreClient();
      const known =
        server ??
        (await client.call("app.domains", {})).domains.find((one) => one.domain === domain)?.server;
      if (known === undefined) {
        throw { code: "UNAVAILABLE", reason: "not_held", message: "", retryable: true };
      }
      return client.call("files.compare", {
        target: { server: known, domain },
        entry: entryId,
        from,
        to,
        to_entry: toEntry,
      });
    };
    setRead({ kind: "comparing" });
    ask().then(
      (answer) => {
        if (here) setRead({ kind: "compared", answer });
      },
      (error: unknown) => {
        if (!here) return;
        log(error);
        const away = isCoreError(error) && error.code === "UNAVAILABLE";
        setRead({ kind: "failed", sentence: away ? BOTH_UNREACHABLE : NOT_COMPARED });
      },
    );
    return () => {
      here = false;
    };
  }, [domain, server, entryId, from, to, toEntry]);
  return toEntry === null ? null : read;
}

export function OutsideConflict(props: OutsideConflictProps) {
  const { domain, provider, conflict, name, kind, onOriginal, off = null, keep } = props;
  const { settle } = conflict;
  const read = useCompared(props);
  const [open, setOpen] = useState<Side | null>(null);
  const [sending, setSending] = useState(false);
  const [refused, setRefused] = useState<string | null>(null);
  const why = useId();
  const source = PROVIDER_NAME[provider];
  const answer = read?.kind === "compared" ? read.answer : null;
  const keeps = (keep && settle?.keeps) ?? [];
  const chosen = settle?.chosen ?? null;

  const choose = async (side: Side) => {
    setSending(true);
    setRefused(null);
    try {
      setRefused((await keep?.(side)) ?? null);
    } catch (error: unknown) {
      log(error);
      setRefused(syncErrorMessage(error, NOT_SENT));
    } finally {
      setSending(false);
    }
  };

  const said: ReactNode =
    chosen !== null
      ? `${chosenWords(chosen)}. Both stay until it is done.`
      : (refused ?? settle?.again ?? null);
  const effect: Record<Side, string> = {
    here: `The one here is sent to ${source}, which keeps its own text in its history.`,
    outside: `${source}'s text comes into the file, and yours stays among its versions.`,
  };

  return (
    <section
      aria-label="Two texts of one file"
      data-slot="outside-conflict"
      className="flex min-h-0 min-w-0 flex-1 flex-col bg-background text-foreground"
    >
      <header className="flex shrink-0 flex-col gap-2 border-b px-3 py-2">
        <p className="text-sm">{conflict.why ?? "Changed twice"}.</p>
        {said !== null && (
          <p
            role={chosen === null ? "alert" : "status"}
            data-slot="outside-choice"
            className="text-sm text-muted-foreground"
          >
            {said}
          </p>
        )}
        {keeps.length > 0 && (
          <ul className="flex flex-col gap-2">
            {keeps.map((side) => (
              <li key={side} className="flex flex-wrap items-center gap-x-3 gap-y-1">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="min-w-44"
                  disabled={sending || off !== null}
                  aria-describedby={`${why}-${off === null ? side : "off"}`}
                  onClick={() => void choose(side)}
                >
                  {KEEP_LABEL[side]}
                </Button>
                <span
                  id={`${why}-${side}`}
                  className="flex-1 basis-56 text-xs text-muted-foreground"
                >
                  {effect[side]}
                </span>
              </li>
            ))}
          </ul>
        )}
        {keeps.length > 0 && off !== null && (
          <p id={`${why}-off`} className="text-xs text-muted-foreground">
            {off}
          </p>
        )}
        <div className="flex flex-wrap gap-1">
          {answer !== null &&
            (["here", "outside"] as const).map((side) => (
              <Button
                key={side}
                type="button"
                size="sm"
                variant="ghost"
                aria-pressed={open === side}
                onClick={() => setOpen(open === side ? null : side)}
              >
                {open === side ? COMPARE_LABEL : READ_LABEL[side]}
              </Button>
            ))}
          {onOriginal !== undefined && (
            <Button type="button" size="sm" variant="ghost" onClick={onOriginal}>
              <ExternalLink className="size-3.5" aria-hidden />
              {OPEN_ORIGINAL_LABEL}
            </Button>
          )}
        </div>
      </header>
      {/* What a file styles stays in here, away from the controls above it. */}
      <div
        className="isolate flex min-h-0 flex-1 flex-col overflow-auto [contain:layout_paint]"
        onClickCapture={stay}
        onAuxClickCapture={stay}
      >
        {read === null ? (
          <p className="px-3 py-2 text-sm">{NO_OUTSIDE_SENTENCE}</p>
        ) : read.kind === "comparing" ? (
          <p role="status" className="px-3 py-2 text-xs text-muted-foreground">
            Bringing both texts to this device…
          </p>
        ) : read.kind === "failed" ? (
          <p role="alert" className="px-3 py-2 text-sm">
            {read.sentence}
          </p>
        ) : open === null ? (
          <Compared answer={read.answer} words={SIDE_WORDS} />
        ) : (
          <One
            domain={domain}
            side={open}
            conflict={conflict}
            answer={read.answer}
            {...{ name, kind }}
          />
        )}
      </div>
    </section>
  );
}

/** One of the two whole, in the viewer the file has, read only. */
function One({
  domain,
  side,
  conflict,
  answer,
  name,
  kind,
}: Pick<OutsideConflictProps, "domain" | "conflict" | "name" | "kind"> & {
  side: Side;
  answer: CompareAnswer;
}) {
  const version = side === "here" ? answer.from : answer.to;
  const entryId = side === "here" ? conflict.entryId : conflict.settle?.outside?.entryId;
  if (entryId == null) return null;
  return (
    <>
      <p className="border-b px-3 py-1 text-meta text-muted-foreground">
        {side === "here" ? "Here" : "Outside"}, {versionTime(version)}
      </p>
      <VersionBody
        key={`${side}/${version.content_id}`}
        domain={domain}
        entryId={entryId}
        name={name}
        kind={kind}
        version={version}
      />
    </>
  );
}
