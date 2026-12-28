/**
 * Minimal synchronous command & Cypher detectors shared by `use-search` and `use-commands`
 * so `river-view` guards `graph.search` without pulling the parser into its initial chunk.
 */
import type { RegistryCommandVm } from "@/lib/ipc/gen/RegistryCommandVm";
import { platformStore } from "@/lib/stores/platform";

/** Text that begins as a Cypher query does, after optional comments. */
export const CLAUSE =
  /^((?:\s|\/\/[^\n]*\n|\/\*[\s\S]*?\*\/)*)(optional\s+match|match|call|unwind|with|return)(?=[\s([{])/i;

export const isQuery = (text: string): boolean => CLAUSE.test(text);

/**
 * `/` and a word of any script, alone or before a space: a path such as `/etc/hosts` is something to
 * search for.
 */
export const isSlashSyntax = (trimmed: string): boolean =>
  /^\/(?:[\p{L}\p{N}-][^\s/]*)?(?=\s|$)/u.test(trimmed);

/** `>` and what follows it: the palette's commands, which the bar has too. A phone and a tablet have none, and there it is text. */
export const isOwnCommand = (text: string): boolean =>
  text.trimStart().startsWith(">") && platformStore.getState().disclosure === null;

/** The word before the first `::`, when `text` is one word with one; `null` otherwise. */
const headOf = (trimmed: string): string | null => {
  const at = trimmed.indexOf("::");
  return at <= 0 || /\s/.test(trimmed.slice(0, at)) ? null : trimmed.slice(0, at).toLowerCase();
};

/**
 * Whether `text` is a command or an attempt at one, which must never reach `graph.search`
 * (C3-REQ-05): `/name`, `>` and a command of the palette's, or `module::…` with a module or an alias keeper knows. Anything else is
 * searched for: a plain word that is also an alias (`recording`), and code (`std::vec`). With
 * `prefix`, also a word that Tab can complete to a command.
 */
export function isCommandInput(
  text: string,
  commands: readonly RegistryCommandVm[],
  prefix = false,
): boolean {
  const trimmed = text.trim();
  if (trimmed === "" || CLAUSE.test(trimmed)) return false;
  if (isSlashSyntax(trimmed) || isOwnCommand(trimmed)) return true;
  const named = (test: (name: string) => boolean) =>
    commands.some(({ module, aliases }) =>
      [module, ...aliases].some((name) => !name.startsWith("/") && test(name.toLowerCase())),
    );
  const head = headOf(trimmed);
  if (head !== null) return named((name) => name === head);
  return prefix && !/\s/.test(trimmed) && named((name) => name.startsWith(trimmed.toLowerCase()));
}
