/**
 * Lazy-loaded command runtime for the river search bar (epic-commands, CV/AD-6).
 * Loaded when the search bar unfolds so the map's initial chunk stays under budget.
 */
import { createElement, type KeyboardEvent, type ReactNode } from "react";
import { nextIndex } from "@/components/slash-menu/slash-menu";
import type { RegistryCommandVm } from "@/lib/ipc/gen/RegistryCommandVm";
import type { JourneyCommandsShell } from "../shell-port";
import { CommandMenu } from "./command-menu";
import { openNixi } from "./nixi";
import {
  type CommandSuggestion,
  commandCompletions,
  commandSummary,
  type DrivesLookup,
  type ParsedCommand,
  parseCommand,
} from "./parser";

export { CommandMenu, commandCompletions, commandSummary, nextIndex, openNixi, parseCommand };

export interface CommandRuntimeSnapshot {
  parsed: ParsedCommand;
  suggestions: readonly CommandSuggestion[];
  highlight: number;
  message: { tone: "error" | "hint"; text: string } | null;
}

export function deriveCommands(
  text: string,
  commands: readonly RegistryCommandVm[],
  drivesOf: DrivesLookup,
  highlight: number,
  feedback: string | null,
): CommandRuntimeSnapshot {
  const parsed = parseCommand(text, commands, drivesOf);
  const suggestions = commandCompletions(text, commands, drivesOf);
  const safeHighlight = suggestions.length === 0 ? 0 : Math.min(highlight, suggestions.length - 1);
  let message: CommandRuntimeSnapshot["message"] = null;
  if (feedback !== null) message = { tone: "error", text: feedback };
  else if (parsed.kind === "error") message = { tone: "error", text: parsed.message };
  else if (parsed.kind === "run") message = { tone: "hint", text: commandSummary(parsed) };
  else if (parsed.kind === "incomplete" && suggestions.length === 0) {
    message = { tone: "hint", text: parsed.reason };
  }
  return { parsed, suggestions, highlight: safeHighlight, message };
}

export interface CommandActions {
  shell?: JourneyCommandsShell;
  onText(text: string): void;
  onOpenCypher(): void;
  onOpenPlace?(id: string): void;
  onDone(): void;
  setFeedback(text: string | null): void;
  setHighlight(update: number | ((current: number) => number)): void;
  setDismissed(text: string | null): void;
  runSeq: { current: number };
}

export function executeCommand(
  run: Extract<ParsedCommand, { kind: "run" }>,
  actions: CommandActions,
): void {
  const { command, drive, text: draft } = run;
  if (command.module === "graph" && command.action === "cypher") {
    actions.setFeedback(null);
    actions.onOpenCypher();
    return;
  }
  if (command.module === "app" && command.action === "nixi") {
    if (!actions.shell?.openCompanion) {
      actions.setFeedback("Opening Nixi is available in the desktop app.");
      return;
    }
    actions.runSeq.current += 1;
    const seq = actions.runSeq.current;
    void openNixi(draft, actions.shell.openCompanion, actions.shell.pinnedCompanion).then(
      (refusal) => {
        if (seq !== actions.runSeq.current) return;
        if (refusal === null) {
          actions.setFeedback(null);
          actions.onDone();
        } else {
          actions.setFeedback(refusal);
        }
      },
    );
    return;
  }
  if (command.argument === "drive") {
    if (!actions.shell?.prepareCreate) {
      actions.setFeedback(
        `Opening ${command.module}::${command.action} is available in the desktop app.`,
      );
      return;
    }
    const refusal = actions.shell.prepareCreate(command.module, drive);
    if (refusal !== null) {
      actions.setFeedback(refusal);
      return;
    }
    actions.setFeedback(null);
    actions.onDone();
    actions.onOpenPlace?.(command.module);
    return;
  }
  actions.setFeedback(`Command ${command.module}::${command.action} has no handler here.`);
}

export function acceptSuggestion(suggestion: CommandSuggestion, actions: CommandActions): void {
  actions.setFeedback(null);
  actions.setDismissed(null);
  actions.setHighlight(0);
  actions.onText(suggestion.insert);
}

export function handleCommandKey(
  event: KeyboardEvent<HTMLInputElement>,
  text: string,
  active: boolean,
  open: boolean,
  dismissed: boolean,
  snap: CommandRuntimeSnapshot,
  actions: CommandActions,
): boolean {
  const { suggestions, highlight, parsed } = snap;
  if (event.key === "Tab" && !event.shiftKey && suggestions.length > 0 && !dismissed) {
    event.preventDefault();
    event.stopPropagation();
    acceptSuggestion(suggestions[highlight], actions);
    return true;
  }
  if (!active) return false;
  if (
    (event.key === "ArrowDown" || event.key === "ArrowUp") &&
    suggestions.length > 0 &&
    !dismissed
  ) {
    event.preventDefault();
    event.stopPropagation();
    const dir = event.key === "ArrowDown" ? "down" : "up";
    actions.setHighlight((current) => nextIndex(current, suggestions.length, dir));
    return true;
  }
  if (event.key === "Escape" && open && suggestions.length > 0) {
    event.preventDefault();
    event.stopPropagation();
    actions.setDismissed(text);
    return true;
  }
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    event.stopPropagation();
    if (parsed.kind === "run") executeCommand(parsed, actions);
    else if (parsed.kind === "incomplete") actions.setFeedback(parsed.reason);
    else if (parsed.kind === "error") actions.setFeedback(parsed.message);
    return true;
  }
  return false;
}

export function finishDeferredKey(
  key: string,
  text: string,
  commands: readonly RegistryCommandVm[],
  drivesOf: DrivesLookup,
  actions: CommandActions,
): void {
  if (key === "Tab") {
    const first = commandCompletions(text, commands, drivesOf)[0];
    if (first !== undefined) acceptSuggestion(first, actions);
    return;
  }
  const parsed = parseCommand(text, commands, drivesOf);
  if (parsed.kind === "run") executeCommand(parsed, actions);
  else if (parsed.kind === "incomplete") actions.setFeedback(parsed.reason);
  else if (parsed.kind === "error") actions.setFeedback(parsed.message);
}

export function renderCommandMenu(
  open: boolean,
  snap: CommandRuntimeSnapshot,
  actions: CommandActions,
): ReactNode {
  if (!open) return null;
  return createElement(CommandMenu, {
    commands: {
      open,
      suggestions: snap.suggestions,
      highlight: snap.highlight,
      message: snap.message,
      accept: (item) => acceptSuggestion(item, actions),
    },
  });
}
