/**
 * The conversation on the map: its line while it is folded, else its panel, which its own press loads
 * from the shell (`TalkPort`). It holds the key that opens and folds it, and tells the map only
 * whether it is open and what the map's menu says of it.
 */
import { useCallback, useEffect, useMemo } from "react";
import {
  isWorkspaceFoldShortcut,
  workspaceFoldShortcutLabel,
} from "@/components/workspace/workspace-prefs";
import { usePlatformStore } from "@/lib/stores/platform";
import { pressedPart, usePressed } from "../pressed";
import type { ReadPinnedCompanion, TalkPort, TalkSubject } from "../shell-port";
import type { WritingLayout } from "../writing-layout";
import { AskLine } from "./ask-line";
import { talkBounds } from "./talk-bounds";
import { useTalk } from "./use-talk";

/** What the map knows of it. */
export interface TalkState {
  open: boolean;
  /** For the map's menu: what a press does, its key, and the press. */
  label: string;
  shortcut: string;
  turn(): void;
}

export interface TalkHostProps {
  port: TalkPort;
  /** The stone or file before the person. */
  about: TalkSubject | null;
  pinned?: ReadPinnedCompanion;
  /** Something stands over the map: the key is not meant for it. */
  covered: boolean;
  onState(state: TalkState): void;
  refuse(sentence: string | null): void;
  writing: WritingLayout | null;
  size: { width: number; height: number };
  /** What the open Inspector covers at the foot. */
  inspector: number;
}

export function TalkHost(props: TalkHostProps) {
  const { port, about, pinned, covered, onState, refuse, writing, size, inspector } = props;
  const talk = useTalk(true, about, pinned);
  const { open, name, ask } = talk;
  const part = useMemo(() => pressedPart("the conversation", () => port.panel()), [port]);
  const Panel = usePressed(part, open, { close: talk.fold, refuse });
  const linux = usePlatformStore((state) => state.desktop?.chord === "linux");

  const fold = useCallback(() => {
    const map = document.activeElement?.closest(".journey-talk")?.closest(".journey-map");
    talk.fold();
    if (map == null) return;
    // The focus was in what goes: it returns to the line, or to the stone where no line fits.
    requestAnimationFrame(() => {
      const back =
        map.querySelector<HTMLElement>("[data-talk-ask]") ??
        map.querySelector<HTMLElement>("[data-stone-button]");
      back?.focus();
    });
  }, [talk.fold]);
  const turn = open ? fold : ask;

  useEffect(() => {
    onState({
      open,
      label: open ? "Fold the conversation" : `Ask ${name}`,
      shortcut: workspaceFoldShortcutLabel(linux),
      turn,
    });
  }, [onState, open, name, linux, turn]);

  useEffect(() => {
    if (covered) return;
    const onKey = (event: KeyboardEvent) => {
      if (!isWorkspaceFoldShortcut(event)) return;
      event.preventDefault();
      event.stopPropagation();
      turn();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [covered, turn]);

  if (!open) {
    return writing === null ? null : (
      <AskLine
        bounds={writing.ask}
        name={name}
        onAsk={ask}
        onSpeak={port.dictates() ? talk.speak : undefined}
      />
    );
  }
  return (
    Panel !== null && (
      <Panel
        bounds={talkBounds(writing, size, inspector)}
        subject={talk.subject}
        onSubjectRemoved={talk.removeSubject}
        dictate={talk.dictate}
        asked={talk.asked}
        onFold={fold}
      />
    )
  );
}
