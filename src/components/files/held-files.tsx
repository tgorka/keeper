/**
 * What a drive's folder has to check after the computer stopped with keeper at work, and what was
 * fetched again. Nothing of it is sent before the person chooses, for one file or for all. Rust
 * words each line.
 */
import { useState } from "react";

import { FoldToggle, useFold } from "@/components/layout/list-fold";
import { Button } from "@/components/ui/button";
import { sayFailure } from "@/lib/failure";
import { filesHeldChoose, filesRevealHere } from "@/lib/ipc/client";
import type { HeldChoice } from "@/lib/ipc/gen/HeldChoice";
import type { HeldLineVm } from "@/lib/ipc/gen/HeldLineVm";
import type { HeldVm } from "@/lib/ipc/gen/HeldVm";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";

export const HELD_THEIRS_LABEL = "Use the drive's version";
export const HELD_REMOVE_LABEL = "Remove it here";
export const HELD_MINE_LABEL = "Send mine";
export const HELD_SHOW_LABEL = "Show";
export const HELD_READ_LABEL = "OK";
export const HELD_NOT_NOW_LABEL = "Not now";
export const HELD_THEIRS_NOTE =
  "Your version is kept beside it as a copy, unless the drive has it already.";
export const HELD_REMOVE_NOTE = "What the drive has moved or deleted is removed here.";
export const HELD_LOOSE_NOTE = "One this device does not have a version of stays on this list.";
export const HELD_FAILED = "That did not work. Try again.";

const files = (count: number) => (count === 1 ? "1 file" : `${count} files`);

/** What the drive has in another place, or no more, can only go from here. */
const goes = ({ why }: HeldLineVm) => why === "stray" || why === "folder";
/** One this device does not have a version of there: it has another name now, was never sent, or has not arrived here yet. */
const loose = ({ why }: HeldLineVm) => why === "loose";
const toCheck = (line: HeldLineVm) => line.why === "differs" || loose(line) || goes(line);

export function HeldFiles({
  domain,
  drive,
  held,
  onChanged,
  showLooking = true,
}: {
  domain: string;
  drive: string;
  /** Not there where nothing is held, nor from a keeper that knows nothing of it. */
  held: HeldVm | null | undefined;
  onChanged: () => unknown;
  /** False when the enclosing card already shows `held.looking` outside a collapsed fold. */
  showLooking?: boolean;
}) {
  const canReveal = useCapabilitiesStore((s) => s.capabilities.revealInFileManager);
  const [busy, setBusy] = useState(false);
  const [askedToken, setAskedToken] = useState<string | null>(null);
  if (held === null || held === undefined) return null;

  const asked = askedToken !== null;
  const run = async (source: string, call: () => Promise<unknown>) => {
    setBusy(true);
    await call().catch(sayFailure(source, HELD_FAILED));
    setBusy(false);
  };
  const choose = (path: string | null, choice: HeldChoice, expectedToken?: string | null) =>
    void run("files.heldChoose", async () => {
      const token = path === null && choice !== "read" ? (expectedToken ?? held.choiceToken) : null;
      const done = await filesHeldChoose(domain, drive, path, choice, token);
      setAskedToken(null);
      await onChanged();
      // By now they are others than the person was asked about.
      if (token !== null && done === 0) throw new Error("the list has changed");
    });
  const button = (label: string, about: string, act: () => void, quiet = false) => (
    <Button
      key={label}
      type="button"
      variant={quiet ? "ghost" : "outline"}
      size="sm"
      className="min-h-11 shrink-0 sm:min-h-0"
      disabled={busy}
      aria-label={`${label}: ${about}`}
      onClick={act}
    >
      {label}
    </Button>
  );
  const showing = ({ path }: HeldLineVm) =>
    button(
      HELD_SHOW_LABEL,
      path,
      () => void run("files.heldShow", () => filesRevealHere(domain, drive, path)),
      true,
    );
  const { back, coming, lines, looking, missing, unread } = held;
  const those = (why: HeldLineVm["why"]) => lines.filter((line) => line.why === why);
  const count = files(held.toCheck);
  const one = held.toCheck === 1;
  const all = `${count}, ${drive}`;
  return (
    <div className="flex flex-col gap-1">
      {/* There may be more to choose about, and nothing can be sent yet. */}
      {showLooking && looking ? <p role="status">{looking}</p> : null}
      {held.toCheck > 0 && !looking ? (
        <>
          <p role="status" className="font-medium">
            {count} to check
          </p>
          <p>
            The computer stopped without warning. {one ? "This file" : "These files"} may be
            damaged, so keeper has not sent {one ? "it" : "them"}. Nothing was changed.
          </p>
          <Lines
            lines={lines.filter(toCheck)}
            label={`${count} to check: ${drive}`}
            acts={(line) => (
              <>
                {loose(line)
                  ? null
                  : button(goes(line) ? HELD_REMOVE_LABEL : HELD_THEIRS_LABEL, line.path, () =>
                      choose(line.path, "theirs"),
                    )}
                {button(HELD_MINE_LABEL, line.path, () => choose(line.path, "mine"))}
                {canReveal ? showing(line) : null}
              </>
            )}
          />
          {held.toCheck > lines.filter(toCheck).length ? (
            <p className="text-muted-foreground">
              and {held.toCheck - lines.filter(toCheck).length} more, listed when these are done
            </p>
          ) : null}
          {one ? (
            lines.some(loose) ? null : (
              <p className="text-muted-foreground">
                {lines.some(goes) ? HELD_REMOVE_NOTE : HELD_THEIRS_NOTE}
              </p>
            )
          ) : asked ? (
            <fieldset aria-label={`Send ${all}?`} className="flex flex-col gap-1">
              <p>
                Send {count} as they are? If one is damaged, everybody gets the damaged file.
                Earlier versions stay in its history.
              </p>
              <div className="flex flex-wrap gap-2">
                {button(`Send ${count}`, drive, () => choose(null, "mine", askedToken))}
                {button(HELD_NOT_NOW_LABEL, drive, () => setAskedToken(null), true)}
              </div>
            </fieldset>
          ) : (
            <>
              <div className="flex flex-wrap gap-2">
                {lines.filter(toCheck).every(loose)
                  ? null
                  : button(`${HELD_THEIRS_LABEL} for all`, all, () =>
                      choose(null, "theirs", held.choiceToken),
                    )}
                {button(`${HELD_MINE_LABEL} for all`, all, () => setAskedToken(held.choiceToken))}
              </div>
              <p className="text-muted-foreground">
                {HELD_THEIRS_NOTE} {lines.some(goes) ? HELD_REMOVE_NOTE : null}{" "}
                {lines.some(loose) ? HELD_LOOSE_NOTE : null}
              </p>
            </>
          )}
        </>
      ) : null}
      {coming > 0 ? (
        <>
          <p role="status">
            The drive's version of {files(coming)} is on its way here. keeper tries until it comes.
          </p>
          <Lines
            lines={those("copy")}
            label={`${files(coming)} on the way: ${drive}`}
            said
            acts={
              looking
                ? undefined
                : (line) => button(HELD_MINE_LABEL, line.path, () => choose(line.path, "mine"))
            }
          />
        </>
      ) : null}
      {unread > 0 ? (
        <>
          <p role="status">
            {files(unread)} cannot be read, so keeper has not sent {unread === 1 ? "it" : "them"}.
          </p>
          <Lines
            lines={those("unread")}
            label={`${files(unread)} that cannot be read: ${drive}`}
            acts={(line) => (canReveal ? showing(line) : null)}
          />
        </>
      ) : null}
      {missing > 0 ? (
        <>
          <p role="status">
            {files(missing)} {missing === 1 ? "is" : "are"} missing and will be fetched when the
            drive can be reached.
          </p>
          <Lines lines={those("missing")} label={`${files(missing)} missing: ${drive}`} said />
        </>
      ) : null}
      {back > 0 ? (
        <>
          <div className="flex min-w-0 items-center justify-between gap-3">
            <p role="status">
              {back === 1
                ? "1 missing file was fetched again. If you had deleted it, delete it again."
                : `${back} missing files were fetched again. If you had deleted one, delete it again.`}
            </p>
            {button(HELD_READ_LABEL, `${files(back)} fetched again, ${drive}`, () =>
              choose(null, "read"),
            )}
          </div>
          <Lines lines={those("back")} label={`${files(back)} fetched again: ${drive}`} />
        </>
      ) : null}
    </div>
  );
}

function Lines({
  lines,
  label,
  acts,
  said = acts !== undefined,
}: {
  lines: HeldLineVm[];
  label: string;
  acts?: (line: HeldLineVm) => React.ReactNode;
  /** Each line with its own sentence: why it waits. */
  said?: boolean;
}) {
  const fold = useFold(lines, { unfoldToAll: true, foldedTo: 5 });
  return (
    <>
      <ul aria-label={label} className="flex flex-col gap-1">
        {fold.visible.map((line) => (
          <li key={line.path} className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
            <div className="min-w-48 flex-1">
              <span className="break-all font-mono text-xs">{line.path}</span>
              {said ? <span className="block text-muted-foreground">{line.sentence}</span> : null}
            </div>
            {acts ? <div className="flex flex-wrap gap-2">{acts(line)}</div> : null}
          </li>
        ))}
      </ul>
      <FoldToggle rows={lines} fold={fold} label={label} />
    </>
  );
}
