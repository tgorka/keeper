/** Every flag slot is taken: which flag gives its place (epic-journey-places, E06-REQ-11). */
import { type KeyboardEvent, useCallback, useEffect, useId, useRef } from "react";
import { PlaceClothArt } from "./cloth";
import type { Pin } from "./contract";
import type { Flag } from "./flags";

const standInFor = (pin: Pin | null | undefined, slot: number): Flag | null =>
  pin == null || pin.kind === "node"
    ? null
    : {
        slot,
        key: `${pin.kind}:${pin.id}`,
        title:
          pin.kind === "search"
            ? "A kept search"
            : // A feature's id is its name, in small letters.
              `${pin.id.charAt(0).toUpperCase()}${pin.id.slice(1)}`,
        icon: pin.kind === "search" ? "bookmark" : "pin",
        cloth: "plum",
        reading: { tone: "quiet", text: "Not in this window" },
        here: false,
        away: null,
      };

export interface ReplaceFlagProps {
  /** What is to have a flag. */
  title: string;
  flags: readonly (Flag | null)[];
  /** Optional pin slots used as stand-ins for flags not shown in this window. */
  pins?: readonly (Pin | null)[];
  onReplace(slot: number): void;
  onCancel(): void;
}

/** Every slot is taken: which flag gives its place. Stands on the current stone. */
export function ReplaceFlag({ title, flags, pins, onReplace, onCancel }: ReplaceFlagProps) {
  const heading = useId();
  const first = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // The question is asked because of a press: the answer is the next one.
    const asked = document.activeElement;
    first.current?.focus();
    return () => {
      if (asked instanceof HTMLElement && asked.isConnected) asked.focus();
    };
  }, []);
  const onKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      // Escape answers this question only: the map's own ladder starts after it.
      event.preventDefault();
      event.stopPropagation();
      onCancel();
    },
    [onCancel],
  );
  const up = flags.flatMap((one, slot) => {
    const flag = one ?? standInFor(pins?.[slot], slot);
    return flag === null ? [] : [{ flag, slot }];
  });
  return (
    // biome-ignore lint/a11y/useSemanticElements: a question's answers, not a form's fieldset.
    <div role="group" aria-labelledby={heading} className="place-replace" onKeyDown={onKeyDown}>
      <p id={heading} className="place-replace-ask">
        All five flags are up. Which one gives its place to {title}?
      </p>
      <ul>
        {up.map(({ flag, slot }, i) => (
          <li key={flag.key}>
            <button
              ref={i === 0 ? first : undefined}
              type="button"
              aria-label={`Replace ${flag.title}`}
              title={flag.title}
              onClick={(event) => {
                event.stopPropagation();
                onReplace(slot);
              }}
            >
              <PlaceClothArt icon={flag.icon} cloth={flag.cloth} />
              <span>{flag.title}</span>
            </button>
          </li>
        ))}
      </ul>
      <button
        type="button"
        className="place-pin"
        onClick={(event) => {
          event.stopPropagation();
          onCancel();
        }}
      >
        Cancel
      </button>
    </div>
  );
}
