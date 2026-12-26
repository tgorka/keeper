/**
 * The row `Command` of an Inspector (MW/AD-3): the slash command of a saved thing, changed where it
 * stands. Rust makes the name, keeps it and judges it: what it refuses stands under the field in its
 * own words, and the old command goes on. It is no part of the graph's edits and waits for no server.
 */
import { Check, Pencil, X } from "lucide-react";
import { type FormEvent, useId, useLayoutEffect, useRef, useState } from "react";
import type { Places } from "./use-places";
import "./command-row.css";

export interface CommandRowProps {
  places: Pick<Places, "doc" | "change">;
  /** What the inspected thing may be saved as, as `pinKey` writes it: a stone of several drives by any. */
  keys: readonly string[];
}

/** Nothing where none of `keys` is saved. */
export function CommandRow({ places, keys }: CommandRowProps) {
  const commands = places.doc?.commands ?? {};
  const of = keys.find((key) => commands[key] !== undefined);
  if (of === undefined) return null;
  // Another thing's row is another row.
  const onName = (name: string) => places.change({ kind: "command", of, name });
  return <Row key={of} name={commands[of]} onName={onName} />;
}

interface RowProps {
  /** Without its slash. */
  name: string;
  /** Why the new name was not kept, or `null` once it is. Empty, one is made of the title again. */
  onName(name: string): Promise<string | null>;
}

function Row({ name, onName }: RowProps) {
  /** What is written, while the name is being changed. */
  const [written, setWritten] = useState<string | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  /** The name on its way: taken back, its answer says nothing here any more. */
  const asked = useRef<object | null>(null);
  const [hint, reason] = [useId(), useId()];

  const changing = written !== null;
  const wasChanging = useRef(false);
  useLayoutEffect(() => {
    if (changing) {
      field.current?.focus();
      field.current?.select();
    } else if (wasChanging.current && document.activeElement === document.body) {
      // The field had the focus and is gone.
      button.current?.focus();
    }
    wasChanging.current = changing;
  }, [changing]);

  const stop = () => {
    asked.current = null;
    setWritten(null);
    setRefused(null);
  };
  const keep = async (event: FormEvent) => {
    event.preventDefault();
    if (written === null || asked.current !== null) return;
    if (written === name) {
      stop();
      return;
    }
    const mine = {};
    asked.current = mine;
    setRefused(null);
    const why = await onName(written);
    if (asked.current !== mine) return;
    asked.current = null;
    if (why === null) {
      stop();
      return;
    }
    setRefused(why);
    // Unless they went on to something else meanwhile.
    const { activeElement } = document;
    if (activeElement === document.body || field.current?.form?.contains(activeElement)) {
      field.current?.focus();
    }
  };

  return (
    // biome-ignore lint/a11y/useSemanticElements: one fact and its control, not a form's fieldset.
    <div role="group" aria-label="Command" className="command-row">
      <span className="journey-water-label">Command</span>
      {written === null ? (
        <button
          ref={button}
          type="button"
          className="journey-water-btn command-row-name"
          aria-label={`Change the command /${name}`}
          title="Change this command"
          onClick={() => setWritten(name)}
        >
          /{name}
          <Pencil className="size-3.5" aria-hidden />
        </button>
      ) : (
        <>
          <form
            className="command-row-field"
            onSubmit={(event) => void keep(event)}
            // Escape takes the name back and nothing else: the Inspector's own is the next one.
            onKeyDown={(event) => {
              if (event.key !== "Escape") return;
              event.stopPropagation();
              // While a letter is composed, Escape takes that back alone.
              if (event.nativeEvent.isComposing) return;
              event.preventDefault();
              stop();
            }}
          >
            <span aria-hidden>/</span>
            <input
              ref={field}
              type="text"
              className="journey-input"
              aria-label="Command"
              aria-invalid={refused !== null}
              aria-describedby={refused === null ? hint : `${reason} ${hint}`}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              value={written}
              onChange={(event) => setWritten(event.target.value)}
            />
            <button
              type="submit"
              className="journey-water-btn"
              aria-label="Keep it"
              title="Keep it (Enter)"
            >
              <Check className="size-3.5" aria-hidden />
            </button>
            <button
              type="button"
              className="journey-water-btn"
              aria-label="Do not change it"
              title="Do not change it (Escape)"
              onClick={stop}
            >
              <X className="size-3.5" aria-hidden />
            </button>
          </form>
          {refused !== null && (
            <p id={reason} role="alert" className="journey-field-error">
              {refused}
            </p>
          )}
          <p id={hint} className="journey-water-quiet">
            Written in the search bar, it leads here. Left empty, it is made of the title again.
          </p>
        </>
      )}
    </div>
  );
}
