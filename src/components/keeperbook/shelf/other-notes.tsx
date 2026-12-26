import { FileText } from "lucide-react";
import { useDeferredValue, useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { OrdinaryNote } from "@/lib/keeperbook/shelf";
import { NO_NOTES_FOUND, titleMatches } from "./words";

/** From this many notes on there is a field to find one. */
const LONG_LIST = 8;
/** Rows drawn at once; a drive may hold thousands of notes. */
const ROWS = 50;

/** The folder a note lies in, as a person reads it. */
function locationOf(note: OrdinaryNote): string {
  const folders = note.path.split("/").slice(0, -1);
  return folders.length === 0 ? note.drive : folders.join(" / ");
}

export const NOTE_ATTRIBUTE = "data-shelf-note";

/** The drive's ordinary notes: to be found by title and read, never written on. */
export function OtherNotes({
  notes,
  hidden,
  onRead,
}: {
  readonly notes: readonly OrdinaryNote[];
  /** How many private ones are left out. */
  readonly hidden: number;
  readonly onRead: (note: OrdinaryNote) => void;
}) {
  const [query, setQuery] = useState("");
  const [rows, setRows] = useState(ROWS);
  const wanted = useDeferredValue(query.trim());
  const found = useMemo(
    () => (wanted === "" ? notes : notes.filter((note) => titleMatches(note.title, wanted))),
    [notes, wanted],
  );
  if (notes.length === 0 && hidden === 0) {
    return null;
  }
  return (
    <section aria-labelledby="keeperbook-other-notes">
      <div className="mt-7 mb-3 flex flex-wrap items-center gap-x-4 gap-y-2">
        <h2 id="keeperbook-other-notes" className="text-title">
          Other notes
        </h2>
        <p className="mr-auto text-meta text-muted-foreground">
          {hidden > 0 && `${hidden.toLocaleString()} private`}
        </p>
        {notes.length >= LONG_LIST && (
          <Input
            type="search"
            aria-label="Find a note"
            placeholder="Find a note"
            className="h-11 w-full max-w-72"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setRows(ROWS);
            }}
          />
        )}
      </div>
      <p role="status" className="text-muted-foreground text-sm empty:hidden">
        {found.length === 0 && notes.length > 0 ? NO_NOTES_FOUND : ""}
      </p>
      <ul>
        {found.slice(0, rows).map((note) => (
          <li key={note.id}>
            <button
              type="button"
              {...{ [NOTE_ATTRIBUTE]: note.id }}
              className="flex min-h-11 w-full min-w-0 items-center gap-2 rounded-sm px-2.5 py-1.5 text-left text-sm outline-none hover:bg-secondary focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
              onClick={() => onRead(note)}
            >
              <FileText aria-hidden="true" className="size-5 shrink-0" strokeWidth={1.65} />
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="flex min-w-0 gap-2">
                  <span className="truncate font-medium">{note.title}</span>
                  <span className="shrink-0 text-muted-foreground">Read only</span>
                </span>
                <span className="truncate text-meta text-muted-foreground">{locationOf(note)}</span>
              </span>
            </button>
          </li>
        ))}
      </ul>
      {found.length > rows && (
        <Button
          variant="ghost"
          className="mt-1 h-11 rounded-sm text-muted-foreground"
          onClick={() => setRows(rows + 4 * ROWS)}
        >
          Show more notes
        </Button>
      )}
    </section>
  );
}
