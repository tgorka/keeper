/**
 * Command completion and refusal list under the river search bar (epic-commands, CV/AD-6).
 */
import type { CommandSuggestion } from "./parser";
import "./commands.css";

export interface CommandMenuView {
  open: boolean;
  suggestions: readonly CommandSuggestion[];
  highlight: number;
  message: { tone: "error" | "hint"; text: string } | null;
  accept(suggestion: CommandSuggestion): void;
}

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
            return (
              <button
                key={item.id}
                type="button"
                role="option"
                aria-selected={selected}
                className="journey-commands-item"
                data-selected={selected ? "" : undefined}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => accept(item)}
              >
                <span className="journey-commands-label">{item.label}</span>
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
