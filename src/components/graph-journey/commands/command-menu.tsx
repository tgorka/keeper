/**
 * Command completion and refusal list under the river search bar (epic-commands, CV/AD-6).
 */
import { PlaceGlyph } from "../places/icons";
import type { BarSuggestion } from "./runtime";
import { kindOf } from "./saved";
import "./commands.css";

export interface CommandMenuView {
  open: boolean;
  suggestions: readonly BarSuggestion[];
  highlight: number;
  message: { tone: "error" | "hint"; text: string } | null;
  accept(suggestion: BarSuggestion): void;
}

/** The marked one is in view: the list is longer than what is seen of it. */
const inView = (item: HTMLElement | null) => item?.scrollIntoView?.({ block: "nearest" });

export function CommandMenu({ commands }: { commands: CommandMenuView }) {
  if (!commands.open) return null;
  const { suggestions, highlight, message, accept } = commands;
  if (suggestions.length === 0 && message === null) return null;

  return (
    <div className="journey-commands" data-command-menu="">
      {suggestions.length > 0 && (
        <div className="journey-commands-list" role="listbox" aria-label="Command completions">
          {suggestions.map((item, index) => {
            const selected = index === highlight;
            const { saved } = item;
            return (
              <button
                key={item.id}
                ref={selected ? inView : undefined}
                type="button"
                role="option"
                aria-selected={selected}
                className="journey-commands-item"
                data-selected={selected ? "" : undefined}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => accept(item)}
              >
                {saved !== undefined && (
                  <span className="journey-commands-icon" title={kindOf(saved.pin)}>
                    <PlaceGlyph icon={saved.icon} className="size-3.5" />
                    <span className="sr-only">{kindOf(saved.pin)}</span>
                  </span>
                )}
                <span className="journey-commands-label">{item.label}</span>
                {saved !== undefined && (
                  <span className="journey-commands-title" title={saved.title}>
                    {saved.title}
                  </span>
                )}
                <span className="journey-commands-hint">{item.hint}</span>
              </button>
            );
          })}
        </div>
      )}
      {message !== null && (
        <p
          className="journey-commands-message"
          data-tone={message.tone}
          role="status"
          aria-live="polite"
        >
          {message.text}
        </p>
      )}
    </div>
  );
}
