/**
 * The river search bar's command parser and Tab completion (epic-commands, CV/AD-6).
 *
 * Commands come only from the compiled manifest (`ShellRegistryVm.commands`), never from a drive:
 * a drive's node only decides which drives Tab offers (`drivesOf`).
 *
 * Grammar:
 * - `module::action[::drive]` (and plain aliases like `recording`, `recording::<drive>`, `cypher`)
 * - `/name [text]` for conversations (`/nixi <text>`)
 *
 * Unknown, incomplete, or ambiguous commands never become a search (`isCommandInput` returns `true`
 * for every command attempt, so `use-search.ts` never sends them to `graph.search`; C3-REQ-05).
 */
import type { RegistryCommandVm } from "@/lib/ipc/gen/RegistryCommandVm";
import { CLAUSE as CYPHER_HEAD, isCommandInput, isSlashSyntax } from "./detect";

export { isCommandInput };

/**
 * Drives a module's nodes offer for `module::action::<drive>` Tab completion.
 * `null` means the module's offers have not loaded yet; `[]` means loaded and none available.
 */
export type DrivesLookup = (module: string) => readonly string[] | null;

export type ParsedCommand =
  /** Ordinary search text (or a Cypher query): not a command. */
  | { kind: "none" }
  /** A complete, valid command ready to run on Enter. */
  | {
      kind: "run";
      command: RegistryCommandVm;
      /** Chosen drive for `argument === "drive"`, or `null` for the default drive. */
      drive: string | null;
      /** Draft text for `argument === "text"` (trimmed, may be `""`). */
      text: string;
    }
  /** A partial command that still needs completion (e.g. `recordings::`, `/ni`, `recordings::new::`). */
  | {
      kind: "incomplete";
      reason: string;
    }
  /** An unknown, ill-formed, or ambiguous command: refused, never searched (C3-REQ-05). */
  | {
      kind: "error";
      code: "unknown" | "ambiguous" | "ill-formed";
      message: string;
    };

export interface CommandSuggestion {
  id: string;
  label: string;
  hint: string;
  /** The full bar text inserted when this suggestion is accepted with Tab or a click. */
  insert: string;
  complete: boolean;
}

function findPlainAlias(
  commands: readonly RegistryCommandVm[],
  token: string,
): RegistryCommandVm | undefined {
  return commands.find((cmd) =>
    cmd.aliases.some((alias) => !alias.startsWith("/") && alias.toLowerCase() === token),
  );
}

function findSlashAlias(
  commands: readonly RegistryCommandVm[],
  slashName: string,
): RegistryCommandVm | undefined {
  return commands.find((cmd) =>
    cmd.aliases.some((alias) => alias.startsWith("/") && alias.toLowerCase() === slashName),
  );
}

function resolveDrive(
  command: RegistryCommandVm,
  drivePart: string,
  drivesOf: DrivesLookup,
): ParsedCommand {
  const canonical = `${command.module}::${command.action}`;
  if (drivePart === "") {
    return {
      kind: "incomplete",
      reason: `Choose a drive for ${canonical} with Tab, or remove :: for the default drive.`,
    };
  }
  const offered = drivesOf(command.module);
  if (offered === null) {
    return { kind: "run", command, drive: drivePart, text: "" };
  }
  const needle = drivePart.toLowerCase();
  const exact = offered.filter((drive) => drive.toLowerCase() === needle);
  if (exact.length === 1) {
    return { kind: "run", command, drive: exact[0], text: "" };
  }
  if (exact.length > 1) {
    return {
      kind: "error",
      code: "ambiguous",
      message: `More than one drive matches “${drivePart}”.`,
    };
  }
  const byDomain = offered.filter((drive) => drive.toLowerCase().startsWith(`${needle}, `));
  if (byDomain.length > 1) {
    return {
      kind: "error",
      code: "ambiguous",
      message: `More than one drive matches “${drivePart}”. Choose one with Tab.`,
    };
  }
  if (byDomain.length === 1) {
    return { kind: "run", command, drive: byDomain[0], text: "" };
  }
  if (offered.length === 0) {
    return {
      kind: "error",
      code: "unknown",
      message: `No drive is available for ${canonical}.`,
    };
  }
  return {
    kind: "error",
    code: "unknown",
    message: `Unknown drive “${drivePart}” for ${canonical}.`,
  };
}

/** Parse `text` against the compiled manifest's `commands` and node-offered drives. */
export function parseCommand(
  text: string,
  commands: readonly RegistryCommandVm[],
  drivesOf: DrivesLookup = () => null,
): ParsedCommand {
  const trimmed = text.trim();
  if (!isCommandInput(trimmed, commands)) return { kind: "none" };

  if (isSlashSyntax(trimmed)) {
    const rest = trimmed.slice(1);
    const ws = rest.search(/\s/);
    const namePart = (ws === -1 ? rest : rest.slice(0, ws)).toLowerCase();
    const argText = ws === -1 ? "" : rest.slice(ws).trim();
    if (namePart === "") {
      return { kind: "incomplete", reason: "Type a command name after /." };
    }
    const slashToken = `/${namePart}`;
    const command = findSlashAlias(commands, slashToken);
    if (command === undefined) {
      const hasPrefix =
        ws === -1 &&
        commands.some((cmd) =>
          cmd.aliases.some(
            (alias) => alias.startsWith("/") && alias.toLowerCase().startsWith(slashToken),
          ),
        );
      if (hasPrefix) {
        return {
          kind: "incomplete",
          reason: `Incomplete command “${slashToken}”. Press Tab to complete.`,
        };
      }
      return {
        kind: "error",
        code: "unknown",
        message: `Unknown command: ${slashToken}.`,
      };
    }
    if (command.argument === "none" && argText !== "") {
      return {
        kind: "error",
        code: "ill-formed",
        message: `${slashToken} takes no text.`,
      };
    }
    return { kind: "run", command, drive: null, text: argText };
  }

  if (trimmed.includes("::")) {
    const parts = trimmed.split("::");
    if (parts.length > 3) {
      return { kind: "error", code: "ill-formed", message: `Ill-formed command: ${trimmed}.` };
    }
    const first = parts[0].trim().toLowerCase();
    if (first === "") {
      return { kind: "error", code: "ill-formed", message: `Ill-formed command: ${trimmed}.` };
    }

    // Alias with drive suffix: `recording::alpha` or `recording::`.
    if (parts.length === 2) {
      const aliased = findPlainAlias(commands, first);
      if (aliased !== undefined) {
        if (aliased.argument !== "drive") {
          return {
            kind: "error",
            code: "ill-formed",
            message: `${first} takes no drive.`,
          };
        }
        return resolveDrive(aliased, parts[1].trim(), drivesOf);
      }
    }

    const moduleCommands = commands.filter((cmd) => cmd.module.toLowerCase() === first);
    if (moduleCommands.length === 0) {
      return { kind: "error", code: "unknown", message: `Unknown command: ${trimmed}.` };
    }

    const actionPart = (parts[1] ?? "").trim().toLowerCase();
    if (actionPart === "") {
      if (parts.length === 3) {
        return { kind: "error", code: "ill-formed", message: `Ill-formed command: ${trimmed}.` };
      }
      return { kind: "incomplete", reason: `Choose an action for ${first}:: with Tab.` };
    }

    const command = moduleCommands.find((cmd) => cmd.action.toLowerCase() === actionPart);
    if (command === undefined) {
      if (
        parts.length === 2 &&
        moduleCommands.some((cmd) => cmd.action.toLowerCase().startsWith(actionPart))
      ) {
        return {
          kind: "incomplete",
          reason: `Incomplete command “${first}::${actionPart}”. Press Tab to complete.`,
        };
      }
      return {
        kind: "error",
        code: "unknown",
        message: `Unknown action “${actionPart}” for ${first}.`,
      };
    }

    if (parts.length === 2) {
      return { kind: "run", command, drive: null, text: "" };
    }

    if (command.argument !== "drive") {
      return {
        kind: "error",
        code: "ill-formed",
        message: `${command.module}::${command.action} takes no drive.`,
      };
    }
    return resolveDrive(command, parts[2].trim(), drivesOf);
  }

  // Exact plain alias (e.g. `recording`, `cypher`).
  const aliased = findPlainAlias(commands, trimmed.toLowerCase());
  if (aliased !== undefined) {
    return { kind: "run", command: aliased, drive: null, text: "" };
  }
  return { kind: "none" };
}

function driveSuggestions(
  prefix: string,
  command: RegistryCommandVm,
  driveQuery: string,
  drivesOf: DrivesLookup,
): CommandSuggestion[] {
  const offered = drivesOf(command.module) ?? [];
  const needle = driveQuery.trim().toLowerCase();
  return offered
    .filter((drive) => needle === "" || drive.toLowerCase().startsWith(needle))
    .map((drive) => ({
      id: `drive:${drive}`,
      label: drive,
      hint: `${command.module}::${command.action}`,
      insert: `${prefix}::${drive}`,
      complete: true,
    }));
}

/**
 * Tab completions for `text`, across module, action, drive, plain alias and slash stages (C3-REQ-02).
 */
export function commandCompletions(
  text: string,
  commands: readonly RegistryCommandVm[],
  drivesOf: DrivesLookup = () => null,
): CommandSuggestion[] {
  const trimmed = text.trimStart();
  if (trimmed === "" || CYPHER_HEAD.test(trimmed)) return [];

  // Slash command completion: `/`, `/n`, `/ni`, `/nixi` (stops once a space begins the draft).
  if (isSlashSyntax(trimmed)) {
    if (/\s/.test(trimmed)) return [];
    const lower = trimmed.toLowerCase();
    const out: CommandSuggestion[] = [];
    for (const cmd of commands) {
      for (const alias of cmd.aliases) {
        if (!alias.startsWith("/")) continue;
        if (!alias.toLowerCase().startsWith(lower)) continue;
        out.push({
          id: `slash:${alias}`,
          label: alias,
          hint: cmd.argument === "text" ? "<text>" : "command",
          insert: cmd.argument === "text" ? `${alias} ` : alias,
          complete: cmd.argument !== "text",
        });
      }
    }
    return out.sort((a, b) => a.label.localeCompare(b.label));
  }

  // `module::action::drive` or `module::action` or `alias::drive`
  if (trimmed.includes("::")) {
    const parts = trimmed.split("::");
    if (parts.length > 3) return [];
    const first = parts[0].trim().toLowerCase();
    if (first === "") return [];

    if (parts.length === 3) {
      const action = parts[1].trim().toLowerCase();
      const command = commands.find(
        (cmd) => cmd.module.toLowerCase() === first && cmd.action.toLowerCase() === action,
      );
      if (command === undefined || command.argument !== "drive") return [];
      const drivePart = parts[2].trim();
      const offered = drivesOf(command.module) ?? [];
      if (drivePart !== "" && offered.some((d) => d.toLowerCase() === drivePart.toLowerCase())) {
        return [];
      }
      return driveSuggestions(`${command.module}::${command.action}`, command, drivePart, drivesOf);
    }

    // Two parts: either `alias::[drive]` or `module::[action]`
    const aliased = findPlainAlias(commands, first);
    if (aliased !== undefined) {
      if (aliased.argument !== "drive") return [];
      const drivePart = parts[1].trim();
      const offered = drivesOf(aliased.module) ?? [];
      if (drivePart !== "" && offered.some((d) => d.toLowerCase() === drivePart.toLowerCase())) {
        return [];
      }
      return driveSuggestions(first, aliased, drivePart, drivesOf);
    }

    const actionPart = parts[1].trim().toLowerCase();
    const moduleCommands = commands.filter((cmd) => cmd.module.toLowerCase() === first);
    if (moduleCommands.length === 0) return [];

    // Exact action already typed: if it takes a drive, Tab advances to drive completion!
    const exact = moduleCommands.find((cmd) => cmd.action.toLowerCase() === actionPart);
    if (exact !== undefined) {
      if (exact.argument !== "drive") return [];
      return driveSuggestions(`${exact.module}::${exact.action}`, exact, "", drivesOf);
    }

    return moduleCommands
      .filter((cmd) => actionPart === "" || cmd.action.toLowerCase().startsWith(actionPart))
      .map((cmd) => ({
        id: `cmd:${cmd.module}::${cmd.action}`,
        label: `${cmd.module}::${cmd.action}`,
        hint: cmd.argument === "drive" ? "drive (optional)" : "command",
        insert: `${cmd.module}::${cmd.action}`,
        complete: true,
      }))
      .sort((a, b) => a.label.localeCompare(b.label));
  }

  // Top-level prefix (no `::`, no `/`, no spaces): modules first, then plain aliases.
  if (/\s/.test(trimmed)) return [];
  const lower = trimmed.toLowerCase();

  // Exact plain alias: if it takes a drive, Tab offers its drives; otherwise already complete.
  const exactAlias = findPlainAlias(commands, lower);
  if (exactAlias !== undefined) {
    if (exactAlias.argument !== "drive") return [];
    return driveSuggestions(lower, exactAlias, "", drivesOf);
  }

  const modules = [
    ...new Set(
      commands
        .filter((cmd) => !cmd.aliases.some((alias) => alias.startsWith("/")))
        .map((cmd) => cmd.module),
    ),
  ]
    .filter((mod) => mod.toLowerCase().startsWith(lower))
    .sort()
    .map<CommandSuggestion>((mod) => ({
      id: `mod:${mod}`,
      label: `${mod}::`,
      hint: "module",
      insert: `${mod}::`,
      complete: false,
    }));

  const aliases: CommandSuggestion[] = [];
  for (const cmd of commands) {
    for (const alias of cmd.aliases) {
      if (alias.startsWith("/")) continue;
      if (!alias.toLowerCase().startsWith(lower)) continue;
      aliases.push({
        id: `alias:${alias}`,
        label: alias,
        hint: `${cmd.module}::${cmd.action}`,
        insert: alias,
        complete: true,
      });
    }
  }
  aliases.sort((a, b) => a.label.localeCompare(b.label));

  return [...modules, ...aliases];
}

/** One-line description of what Enter will do for a runnable command. */
export function commandSummary(parsed: Extract<ParsedCommand, { kind: "run" }>): string {
  const { command, drive, text } = parsed;
  if (command.module === "recordings" && command.action === "new") {
    return drive === null
      ? "Enter opens a new recording."
      : `Enter opens a new recording in ${drive}.`;
  }
  if (command.module === "graph" && command.action === "cypher") {
    return "Enter opens the Cypher query editor.";
  }
  if (command.module === "app" && command.action === "nixi") {
    return text === ""
      ? "Enter opens Nixi."
      : "Enter opens Nixi with this draft (never sent automatically).";
  }
  return `Enter runs ${command.module}::${command.action}.`;
}
