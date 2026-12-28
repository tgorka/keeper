/** `New 3` or `All 24`, at the head of the answer stone (epic-journey-places, E06-REQ-31). */
import type { FreshHits } from "./fresh-hits";

export function FreshSwitch({ fresh, all }: { fresh: FreshHits; all: number }) {
  const options = [
    { only: true, label: `New ${fresh.count}` },
    { only: false, label: `All ${all}` },
  ];
  return (
    <div
      role="radiogroup"
      aria-label="Show"
      className="place-stone-choice place-stone-choice-joined"
      onKeyDown={(event) => {
        if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) return;
        event.preventDefault();
        event.stopPropagation();
        fresh.setOnly(!fresh.only);
        const [first, last] = event.currentTarget.querySelectorAll<HTMLElement>('[role="radio"]');
        (fresh.only ? last : first)?.focus();
      }}
    >
      {options.map(({ only, label }) => (
        // biome-ignore lint/a11y/useSemanticElements: the look of the other switches of a stone.
        <button
          key={label}
          type="button"
          role="radio"
          aria-checked={fresh.only === only}
          tabIndex={fresh.only === only ? 0 : -1}
          className="place-stone-choice-option"
          onClick={() => fresh.setOnly(only)}
        >
          <span className="place-stone-choice-name">{label}</span>
        </button>
      ))}
    </div>
  );
}
