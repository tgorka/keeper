/**
 * The name of a version (graph-modules E09 S3, D-90): given, changed or taken away in the row it stands in.
 * What a name may be, and that no other device's is written over, is Rust's to say (`version_edits.rs`): its
 * sentence stands under the field, and what was typed stays there to be tried again.
 *
 * A name is what keeps an old version for ever, so taking one away says what that means first, and the second
 * press is the one that does it.
 */
import { type FormEvent, type KeyboardEvent, useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { FileVersion } from "@/lib/core/gen/operations";

export const VERSION_NAME_LABEL = "Name of this version";
export const VERSION_NAME_GIVE = "Name it";
export const VERSION_NAME_CHANGE = "Rename";
export const VERSION_NAME_TAKE = "Take the name away";
/** The second press is the one that does it. */
export const VERSION_NAME_TAKE_CONFIRM = "Take it away: press again";
export const VERSION_NAME_CANCEL = "Cancel";
export const VERSION_NAME_KEEPS = "A version with a name is never removed.";
export const VERSION_UNNAMED_OLD =
  "Without a name this version may be removed, as any other old version may.";
export const VERSION_UNNAMED_NOW =
  "The file holds this version now. Without a name it may be removed once a newer one takes its place.";
/** Where the version keeps a name when this one goes. */
export const stillNamed = (others: string): string =>
  `This version keeps the name “${others}”, so it stays.`;

/** One name of a version, or the place of its first. */
export interface NameEntry {
  /** The revision it stands at: the version's own, where it has none yet. */
  revision: string;
  name: string | null;
}

/** What somebody wants said: a name, or `null` to take the one that stands away. Why not, or `null`. */
export type SayName = (entry: NameEntry, name: string | null) => Promise<string | null>;

/** The other names of `version` than `entry`, as one text; `null` where it has none. */
export function otherNames({ names }: FileVersion, entry: NameEntry): string | null {
  const others = (names ?? []).filter(
    ({ revision, name }) => revision !== entry.revision || name !== entry.name,
  );
  return others.length === 0 ? null : others.map(({ name }) => name).join(", ");
}

/** The names of `version`, or the place of its first. */
export const entriesOf = ({ names, revision }: FileVersion): NameEntry[] =>
  names === undefined || names.length === 0 ? [{ revision, name: null }] : names;

export function VersionNames({
  version,
  now,
  onSay,
  onClose,
}: {
  version: FileVersion;
  /** The file holds it now. */
  now: boolean;
  onSay: SayName;
  onClose(): void;
}) {
  return (
    <div className="flex flex-col gap-3 pt-1 pb-3">
      {entriesOf(version).map((entry, at) => (
        <NameForm
          key={`${entry.revision} ${entry.name}`}
          entry={entry}
          means={meansOf(otherNames(version, entry), now)}
          first={at === 0}
          onSay={onSay}
          onClose={onClose}
        />
      ))}
    </div>
  );
}

/** What it means for a version to lose a name. */
const meansOf = (others: string | null, now: boolean): string =>
  others !== null ? stillNamed(others) : now ? VERSION_UNNAMED_NOW : VERSION_UNNAMED_OLD;

function NameForm({
  entry,
  means,
  first,
  onSay,
  onClose,
}: {
  entry: NameEntry;
  /** Said before the name is taken away. */
  means: string;
  first: boolean;
  onSay: SayName;
  onClose(): void;
}) {
  const [typed, setTyped] = useState(entry.name ?? "");
  const [refused, setRefused] = useState<string | null>(null);
  const [armed, setArmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const live = useRef(true);
  const field = useRef<HTMLInputElement>(null);
  const id = useId();
  useEffect(() => {
    live.current = true;
    if (first) {
      field.current?.focus();
      field.current?.select();
    }
    return () => {
      live.current = false;
    };
  }, [first]);

  const say = async (name: string | null) => {
    if (busy) return;
    setBusy(true);
    setRefused(null);
    const why = await onSay(entry, name);
    if (!live.current) return;
    setBusy(false);
    setArmed(false);
    if (why !== null) setRefused(why);
  };
  // Once the field may be written in again: while it is off it takes no focus.
  useEffect(() => {
    if (refused !== null && !busy) field.current?.focus();
  }, [refused, busy]);
  const onSubmit = (event: FormEvent) => {
    event.preventDefault();
    void say(typed);
  };
  // Escape leaves the name first, and only then the list.
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    onClose();
  };
  const said = refused ?? (armed ? means : null);

  return (
    <form className="flex flex-col gap-2" onSubmit={onSubmit} onKeyDown={onKeyDown}>
      <label htmlFor={id} className="text-meta text-muted-foreground">
        {VERSION_NAME_LABEL}
      </label>
      <Input
        ref={field}
        id={id}
        value={typed}
        disabled={busy}
        placeholder="sent"
        spellCheck={false}
        className="h-8 text-xs"
        aria-invalid={refused !== null}
        aria-describedby={`${id}-said`}
        onChange={(event) => {
          setTyped(event.target.value);
          setRefused(null);
        }}
      />
      <p
        id={`${id}-said`}
        role={refused === null ? "status" : "alert"}
        className="text-meta break-words text-muted-foreground"
      >
        {said ?? VERSION_NAME_KEEPS}
      </p>
      <div className="flex flex-wrap gap-2">
        <Button type="submit" size="xs" disabled={busy || typed.trim() === (entry.name ?? "")}>
          {entry.name === null ? VERSION_NAME_GIVE : VERSION_NAME_CHANGE}
        </Button>
        {entry.name !== null && (
          <Button
            type="button"
            size="xs"
            variant={armed ? "destructive" : "outline"}
            disabled={busy}
            onClick={() => {
              if (armed) void say(null);
              else {
                setRefused(null);
                setArmed(true);
              }
            }}
          >
            {armed ? VERSION_NAME_TAKE_CONFIRM : VERSION_NAME_TAKE}
          </Button>
        )}
        <Button type="button" size="xs" variant="ghost" disabled={busy} onClick={onClose}>
          {VERSION_NAME_CANCEL}
        </Button>
      </div>
    </form>
  );
}
