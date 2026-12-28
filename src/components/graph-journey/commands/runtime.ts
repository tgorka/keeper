/**
 * Lazy-loaded command runtime for the river search bar (epic-commands, CV/AD-6).
 * Loaded when the search bar unfolds so the map's initial chunk stays under budget.
 */
import {
  createElement,
  type FunctionComponent,
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useState,
} from "react";
import { nextIndex } from "@/components/slash-menu/slash-menu";
import { DictationMic, insertDictatedText } from "@/components/voice/dictation-mic";
import { logFailure } from "@/lib/failure";
import type { RegistryCommandVm } from "@/lib/ipc/gen/RegistryCommandVm";
import { NOT_ASKED_HERE } from "../cypher/contract";
import { PlaceGlyph } from "../places/icons";
import type { JourneyCommandsShell } from "../shell-port";
import { CommandMenu } from "./command-menu";
import { isOwnCommand, isSlashSyntax } from "./detect";
import type { OwnInBarProps } from "./keepers-own";
import { openNixi } from "./nixi";
import {
  type CommandSuggestion,
  commandCompletions,
  commandSummary,
  type DrivesLookup,
  type ParsedCommand,
  parseCommand,
} from "./parser";
import {
  type ParsedSaved,
  parseSaved,
  type SavedCommand,
  type SavedInBar,
  savedCommands,
  startingAs,
} from "./saved";

export { CommandMenu, commandCompletions, commandSummary, nextIndex, openNixi, parseCommand };

/** One line of the list; `saved` is what a thing the person saved leads to. */
export interface BarSuggestion extends CommandSuggestion {
  saved?: SavedCommand;
}

export interface CommandRuntimeSnapshot {
  parsed: ParsedCommand | ParsedSaved;
  suggestions: readonly BarSuggestion[];
  highlight: number;
  message: { tone: "error" | "hint"; text: string } | null;
}

const opensCypher = ({ module, action }: RegistryCommandVm) =>
  module === "graph" && action === "cypher";

/** What stands under the bar of keeper's own hears a key of the field first (`keepers-own.tsx`). */
const ownKeys: OwnInBarProps["keys"] = { current: null };
let ownInBar: FunctionComponent<OwnInBarProps> | null = null;

/** keeper's places and commands in the bar, once the shell has brought what draws them: the first word asks for it. */
function Own({
  load,
  ...props
}: OwnInBarProps & { load: NonNullable<JourneyCommandsShell["own"]> }) {
  const [Drawn, setDrawn] = useState(() => ownInBar);
  useEffect(() => {
    if (Drawn !== null) return;
    let live = true;
    load().then((came) => {
      ownInBar = came;
      if (live) setDrawn(() => came);
    }, logFailure("journey.ownInBar"));
    return () => {
      live = false;
    };
  }, [Drawn, load]);
  return Drawn === null ? null : createElement(Drawn, props);
}

/** The palette's commands are keeper's app window's; anywhere else on a computer `>` says so. */
const NOT_HERE = "keeper's commands are in its own window.";

/** keeper's own commands come first and win; the saved ones are asked where those know no answer. */
function read(
  text: string,
  commands: readonly RegistryCommandVm[],
  drivesOf: DrivesLookup,
  { saved: inBar, queries }: Pick<CommandActions, "saved" | "queries">,
): Pick<CommandRuntimeSnapshot, "parsed" | "suggestions"> {
  const parsed = parseCommand(text, commands, drivesOf);
  // Known everywhere, so it never names a saved thing or goes as words; offered where it works.
  const offered = queries === false ? commands.filter((one) => !opensCypher(one)) : commands;
  const suggestions = commandCompletions(text, offered, drivesOf);
  if (inBar === undefined || !isSlashSyntax(text.trim())) return { parsed, suggestions };
  const saved = savedCommands(inBar.places);
  const open = parsed.kind === "incomplete";
  const unknown = parsed.kind === "error" && parsed.code === "unknown";
  const its = open || unknown ? parseSaved(text, saved) : null;
  return {
    // One that only begins so leaves keeper's own sentence.
    parsed: its === null || (open && its.kind === "incomplete") ? parsed : its,
    suggestions: [
      ...suggestions,
      ...startingAs(text, saved).map((one) => ({
        id: `saved:${one.key}`,
        label: `/${one.name}`,
        hint: one.detail,
        insert: `/${one.name}`,
        complete: true,
        saved: one,
      })),
    ],
  };
}

export function deriveCommands(
  text: string,
  commands: readonly RegistryCommandVm[],
  drivesOf: DrivesLookup,
  highlight: number,
  feedback: string | null,
  here: Pick<CommandActions, "saved" | "queries" | "shell"> = {},
): CommandRuntimeSnapshot {
  if (isOwnCommand(text)) {
    // `keepers-own.tsx` finds and draws them.
    const message = here.shell?.own ? null : ({ tone: "hint", text: NOT_HERE } as const);
    return {
      parsed: { kind: "incomplete", reason: NOT_HERE },
      suggestions: [],
      highlight: 0,
      message,
    };
  }
  const { parsed, suggestions } = read(text, commands, drivesOf, here);
  const safeHighlight = suggestions.length === 0 ? 0 : Math.min(highlight, suggestions.length - 1);
  const going = suggestions[safeHighlight]?.saved ?? (parsed.kind === "go" ? parsed.saved : null);
  let message: CommandRuntimeSnapshot["message"] = null;
  if (feedback !== null) message = { tone: "error", text: feedback };
  else if (going !== null) message = { tone: "hint", text: `Enter goes to ${going.title}.` };
  else if (parsed.kind === "error") message = { tone: "error", text: parsed.message };
  else if (parsed.kind === "run" && here.queries === false && opensCypher(parsed.command)) {
    message = { tone: "error", text: NOT_ASKED_HERE };
  } else if (parsed.kind === "run") message = { tone: "hint", text: commandSummary(parsed) };
  else if (parsed.kind === "incomplete" && suggestions.length === 0) {
    message = { tone: "hint", text: parsed.reason };
  }
  return { parsed, suggestions, highlight: safeHighlight, message };
}

export interface CommandActions {
  text?: string;
  cypher?: boolean;
  unfolded?: boolean;
  onLeave?(to: "answer" | "bar"): void;
  shell?: JourneyCommandsShell;
  /** Whether Cypher is answered here; `true` where nothing is said. */
  queries?: boolean;
  saved?: SavedInBar;
  onText(text: string): void;
  getInput?(): HTMLInputElement | null;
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
  if (opensCypher(command)) {
    if (actions.queries === false) {
      actions.setFeedback(NOT_ASKED_HERE);
      return;
    }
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

/** Go to a saved thing; what this window has not is said, and the bar stays. */
function goSaved({ pin, title }: SavedCommand, actions: CommandActions): void {
  // What an earlier command still answers is not said over this one.
  actions.runSeq.current += 1;
  const went = actions.saved?.go(pin) === true;
  actions.setFeedback(went ? null : `${title} is not in this window.`);
}

/** Do what the text says, or say why not. */
function enter(parsed: CommandRuntimeSnapshot["parsed"], actions: CommandActions): void {
  if (parsed.kind === "run") executeCommand(parsed, actions);
  else if (parsed.kind === "go") goSaved(parsed.saved, actions);
  else if (parsed.kind === "incomplete") actions.setFeedback(parsed.reason);
  else if (parsed.kind === "error") actions.setFeedback(parsed.message);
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
  if (ownKeys.current?.(event)) return true;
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
    const marked = open ? suggestions[highlight]?.saved : undefined;
    if (marked !== undefined) goSaved(marked, actions);
    else enter(parsed, actions);
    // What is said stands where the list does.
    if (dismissed) actions.setDismissed(null);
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
  const { parsed, suggestions } = read(text, commands, drivesOf, actions);
  if (key === "Tab") {
    if (suggestions[0] !== undefined) acceptSuggestion(suggestions[0], actions);
    return;
  }
  enter(parsed, actions);
}

export function renderCommandMenu(
  open: boolean,
  snap: CommandRuntimeSnapshot,
  actions: CommandActions,
): ReactNode {
  const { text = "", shell, saved, getInput, onDone, onLeave } = actions;
  const own =
    shell?.own !== undefined &&
    saved !== undefined &&
    actions.unfolded === true &&
    actions.cypher !== true &&
    // A command of the bar's own is no name of a place.
    (isOwnCommand(text) || (!open && text.trim() !== ""))
      ? createElement(Own, {
          load: shell.own,
          text,
          places: saved.places.byId,
          keys: ownKeys,
          Glyph: PlaceGlyph,
          Menu: CommandMenu,
          field: () => getInput?.() ?? null,
          onDone: () => {
            onDone();
            onLeave?.("bar");
          },
          onAnswer: () => onLeave?.("answer"),
          onCommand: (id) => shell.runCommand?.(id),
        })
      : null;
  if (own !== null || !open) return own;
  return createElement(CommandMenu, {
    commands: {
      open,
      suggestions: snap.suggestions,
      highlight: snap.highlight,
      message: snap.message,
      accept: (item) =>
        item.saved === undefined ? acceptSuggestion(item, actions) : goSaved(item.saved, actions),
    },
  });
}

/** Whether the river bar currently holds a `/nixi` draft (story 2.7, CV/AD-14). */
function isNixiDraft(text: string, snap: CommandRuntimeSnapshot): boolean {
  if (
    snap.parsed.kind === "run" &&
    snap.parsed.command.module === "app" &&
    snap.parsed.command.action === "nixi"
  ) {
    return true;
  }
  return /^\/nixi(?:\s|$)/i.test(text.trimStart());
}

/**
 * Render Linux local dictation inside the river bar's unfolded panel whenever
 * the person is drafting `/nixi` text. Lives inside the lazy `runtime` chunk so
 * the river map's initial chunk stays under budget (`check:journey-chunks`).
 */
export function renderNixiDictation(
  unfolded: boolean,
  text: string,
  snap: CommandRuntimeSnapshot,
  actions: CommandActions,
): ReactNode {
  if (!unfolded || !isNixiDraft(text, snap)) return null;
  return createElement(DictationMic, {
    compact: true,
    className: "journey-dictation px-1 py-1",
    onDictated: (spoken: string) => {
      const el = actions.getInput?.() ?? null;
      const current = el ? el.value : text;
      const selection = el
        ? {
            start: el.selectionStart ?? current.length,
            end: el.selectionEnd ?? current.length,
          }
        : null;
      const { value, cursor } = insertDictatedText(current, spoken, selection);
      actions.onText(value);
      requestAnimationFrame(() => {
        const target = actions.getInput?.() ?? null;
        if (!target) return;
        target.focus();
        target.setSelectionRange(cursor, cursor);
      });
    },
  });
}
