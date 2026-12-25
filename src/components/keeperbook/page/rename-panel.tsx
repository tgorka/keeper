import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { logFailure } from "@/lib/failure";
import { ShelfFailure } from "@/lib/keeperbook/shelf";

/**
 * Another name for the page. The field shows the present one until something is typed. A name that somebody else gave it
 * since then is told, and replaced only when that is asked for; leaving the menu never writes.
 */
export function RenamePanel({
  title,
  present,
  onRename,
  onKeep,
  onDone,
}: {
  readonly title: string;
  /** The name at this moment, also one that is not drawn yet. */
  present(): string;
  /** Names the page if it is still called `over` when that can be written; else answers how it is called now. */
  onRename(title: string, over: string): Promise<string | null>;
  /** Their name stays; whatever has mine already gets theirs back. */
  onKeep(theirs: string): void;
  onDone(): void;
}) {
  const id = useId();
  const [draft, setDraft] = useState<{ readonly name: string; readonly over: string } | null>(null);
  const [theirs, setTheirs] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const here = useRef(false);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (draft === null) {
      onDone();
      return;
    }
    const next = draft.name.trim();
    if (next === "") {
      setProblem("Enter a name.");
      return;
    }
    const now = present();
    if (next === now && theirs === null) {
      onDone();
      return;
    }
    const over = theirs ?? draft.over;
    if (now !== over) {
      setTheirs(now);
      return;
    }
    setBusy(true);
    try {
      const refused = await onRename(next, over);
      setBusy(false);
      if (refused === null) onDone();
      else if (here.current) setTheirs(refused);
      // Nobody is there to decide any more: theirs is the newer one.
      else onKeep(refused);
    } catch (error) {
      setBusy(false);
      if (error instanceof ShelfFailure) {
        setProblem(error.reason === "name_taken" ? "This name is already in use." : error.message);
        return;
      }
      logFailure("keeperbook.rename")(error);
      setProblem("The page could not be renamed.");
    }
  };
  const told = problem ?? (theirs === null ? null : `Somebody else named it: ${theirs}`);
  return (
    <form noValidate onSubmit={submit} className="flex flex-col gap-2 px-2 pb-2">
      <Input
        data-first-focus=""
        aria-label="Name"
        aria-invalid={problem !== null}
        aria-describedby={told === null ? undefined : id}
        className="h-11"
        maxLength={80}
        value={draft?.name ?? title}
        onChange={(event) => {
          setDraft({ name: event.target.value, over: draft?.over ?? title });
          setProblem(null);
        }}
      />
      {told !== null && (
        <p
          id={id}
          role="alert"
          className={problem === null ? "text-sm" : "text-destructive text-sm"}
        >
          {told}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        <Button type="submit" variant="outline" className="h-11 px-4" disabled={busy}>
          {theirs === null ? "Done" : "Replace it"}
        </Button>
        {theirs !== null && (
          <Button
            type="button"
            variant="outline"
            className="h-11 px-4"
            onClick={() => {
              onKeep(theirs);
              onDone();
            }}
          >
            Keep theirs
          </Button>
        )}
      </div>
    </form>
  );
}
