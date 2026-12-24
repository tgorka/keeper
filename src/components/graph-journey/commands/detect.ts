/**
 * Minimal synchronous command & Cypher detectors shared by `use-search` and `use-commands`
 * so `river-view` guards `graph.search` without pulling the parser into its initial chunk.
 */
import type { RegistryCommandVm } from "@/lib/ipc/gen/RegistryCommandVm";

/** Text that begins as a Cypher query does, after optional comments. */
export const CLAUSE =
  /^((?:\s|\/\/[^\n]*\n|\/\*[\s\S]*?\*\/)*)(optional\s+match|match|call|unwind|with|return)(?=[\s([{])/i;

export const isQuery = (text: string): boolean => CLAUSE.test(text);

export const isSlashSyntax = (trimmed: string): boolean =>
  trimmed.startsWith("/") && !trimmed.startsWith("//") && !trimmed.startsWith("/*");

/** Whether `text` is a command or command attempt that must never reach `graph.search` (C3-REQ-05). */
export function isCommandInput(
  text: string,
  commands: readonly RegistryCommandVm[],
  prefix = false,
): boolean {
  const trimmed = text.trim();
  if (trimmed === "" || CLAUSE.test(trimmed)) return false;
  if (isSlashSyntax(trimmed) || trimmed.includes("::")) return true;
  if (/\s/.test(trimmed)) return false;
  const lower = trimmed.toLowerCase();
  return commands.some(
    (cmd) =>
      (prefix &&
        !cmd.aliases.some((alias) => alias.startsWith("/")) &&
        cmd.module.toLowerCase().startsWith(lower)) ||
      cmd.aliases.some(
        (alias) =>
          !alias.startsWith("/") &&
          (prefix ? alias.toLowerCase().startsWith(lower) : alias.toLowerCase() === lower),
      ),
  );
}
