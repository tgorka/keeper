/**
 * Thin loader hook connecting `SearchBar` to the lazy command runtime (`./runtime`)
 * while keeping the river map's initial lazy chunk under 120 KB (`check:journey-chunks`).
 */
import { type KeyboardEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { RegistryCommandVm } from "@/lib/ipc/gen/RegistryCommandVm";
import { useShellRegistry } from "@/lib/stores/shell-registry";
import type { JourneyCommandsShell } from "../shell-port";
import { isCommandInput } from "./detect";
import type { SavedInBar } from "./saved";

type CommandsRuntime = typeof import("./runtime");

const NONE: readonly RegistryCommandVm[] = [];
const logCommands = logFailure("journey.commands");

let cached: CommandsRuntime | null = null;
let loading: Promise<CommandsRuntime> | null = null;
function load(): Promise<CommandsRuntime> {
  if (cached !== null) return Promise.resolve(cached);
  if (loading === null) {
    loading = import("./runtime").then((mod) => {
      cached = mod;
      return mod;
    });
  }
  return loading;
}

export interface UseBarCommandsOptions {
  text: string;
  cypher: boolean;
  unfolded: boolean;
  shell?: JourneyCommandsShell;
  /** Whether Cypher is answered here (`JourneyShell.queries`). */
  queries?: boolean;
  /** What the person saved, each with a command of its own (MW/AD-4). */
  saved?: SavedInBar;
  getInput?(): HTMLInputElement | null;
  onText(text: string): void;
  onCancelSearch(): void;
  onOpenCypher(): void;
  onOpenPlace?(id: string): void;
  /** Out of the bar, as the bar itself goes: back where the person was, or down to the answer. */
  onLeave?(to: "answer" | "bar"): void;
  onDone(): void;
}

export interface BarCommandsState {
  onKeyDown(event: KeyboardEvent<HTMLInputElement>): boolean;
  onCompositionStart(): void;
  onCompositionEnd(): void;
  menu: ReactNode;
  dictation: ReactNode;
}

export function useBarCommands(opts: UseBarCommandsOptions): BarCommandsState {
  const { text, cypher, unfolded, shell, onCancelSearch } = opts;
  const commands = useShellRegistry((s) => s.registry?.commands ?? NONE);
  const [rt, setRt] = useState<CommandsRuntime | null>(() => cached);
  const [highlight, setHighlight] = useState(0);
  const [dismissedFor, setDismissedFor] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);
  const composing = useRef(false);
  const runSeq = useRef(0);

  useEffect(() => {
    if (!unfolded || rt !== null) return;
    let live = true;
    load().then((mod) => live && setRt(mod), logCommands);
    return () => {
      live = false;
    };
  }, [unfolded, rt]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reset transient menu state on text change.
  useEffect(() => {
    setHighlight(0);
    setFeedback(null);
  }, [text]);

  useEffect(() => {
    if (!unfolded) {
      setFeedback(null);
      setDismissedFor(null);
    }
  }, [unfolded]);

  const drivesOf = (module: string) => (shell?.moduleDrives ? shell.moduleDrives(module) : []);
  const active = !cypher && isCommandInput(text, commands);
  const dismissed = dismissedFor === text;
  const snap =
    cypher || rt === null || (text === "" && feedback === null)
      ? null
      : rt.deriveCommands(text, commands, drivesOf, highlight, feedback, opts);
  const open = unfolded && !cypher && !dismissed && (active || (snap?.suggestions.length ?? 0) > 0);
  const actions = { ...opts, setFeedback, setHighlight, setDismissed: setDismissedFor, runSeq };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>): boolean => {
    if (
      cypher ||
      composing.current ||
      event.nativeEvent.isComposing ||
      event.key === "Process" ||
      event.keyCode === 229 ||
      event.metaKey ||
      event.ctrlKey ||
      event.altKey
    ) {
      return false;
    }
    if (rt === null || snap === null) {
      if (
        event.shiftKey ||
        !(
          (event.key === "Tab" && isCommandInput(text, commands, true)) ||
          (active && event.key === "Enter")
        )
      ) {
        return false;
      }
      event.preventDefault();
      event.stopPropagation();
      // A command asked nothing: an answer that stands is an earlier question's.
      if (!active) onCancelSearch();
      void load().then((mod) => {
        setRt(mod);
        mod.finishDeferredKey(event.key, text, commands, drivesOf, actions);
      }, logCommands);
      return true;
    }
    return rt.handleCommandKey(event, text, active, open, dismissed, snap, actions);
  };

  return {
    onKeyDown,
    onCompositionStart: () => {
      composing.current = true;
    },
    onCompositionEnd: () => {
      composing.current = false;
    },
    menu: rt !== null && snap !== null ? rt.renderCommandMenu(open, snap, actions) : null,
    dictation:
      rt !== null && snap !== null
        ? rt.renderNixiDictation(unfolded && !cypher, text, snap, actions)
        : null,
  };
}
