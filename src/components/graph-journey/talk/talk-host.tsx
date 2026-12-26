/**
 * The conversation on the map: its line while it is folded, else its panel, which its own press loads
 * from the shell (`TalkPort`). It holds the key that opens and folds it, and tells the map only
 * whether it is open and what the map's menu says of it.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { TalkDraft } from "@/components/workspace/river-talk";
import {
  isWorkspaceFoldShortcut,
  workspaceFoldShortcutLabel,
} from "@/components/workspace/workspace-prefs";
import { underDialog } from "@/lib/chord";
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
  /** Whom the conversation asks: the pinned conversation's name, else the person's agent. */
  name: string;
  /** For the map's menu: what a press does, its key, and the press. */
  label: string;
  shortcut?: string;
  turn(): void;
  /** Opens and focuses the conversation without toggling it closed. */
  ask(): void;
  /** Puts text into the draft of the open conversation, never sent; rejects with why it could not. */
  put(text: string): Promise<boolean>;
}

export interface TalkHostProps {
  port: TalkPort;
  /** The stone or file before the person. */
  about: TalkSubject | null;
  pinned?: ReadPinnedCompanion;
  /** Something stands over the map: the key is not meant for it. */
  covered: boolean;
  /** Hidden from the map (e.g. a wide or full-screen room leaves no free water for it). */
  hidden?: boolean;
  onState(state: TalkState): void;
  refuse(sentence: string | null): void;
  writing: WritingLayout | null;
  size: { width: number; height: number };
  /** What the open Inspector covers at the foot. */
  inspector: number;
}

export function TalkHost(props: TalkHostProps) {
  const {
    port,
    about,
    pinned,
    covered,
    hidden = false,
    onState,
    refuse,
    writing,
    size,
    inspector,
  } = props;
  const talk = useTalk(true, about, pinned);
  const { open, name, ask, quiet } = talk;
  const part = useMemo(() => pressedPart("the conversation", () => port.panel()), [port]);
  const Panel = usePressed(part, open && !hidden, { close: talk.fold, refuse });
  const linux = usePlatformStore((state) => state.desktop?.chord === "linux");

  const [wasHidden, setWasHidden] = useState(hidden);
  if (wasHidden !== hidden) {
    setWasHidden(hidden);
    if (hidden) quiet();
  }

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

  const [draft, setDraft] = useState<TalkDraft | null>(null);
  const coming = useRef<TalkDraft | null>(null);
  const put = useCallback(
    (text: string) =>
      new Promise<boolean>((placed, refused) => {
        // Two at once: the first never landed, and whoever sent it keeps it.
        coming.current?.done("Something else was put into the conversation first. Try again.");
        const next: TalkDraft = {
          id: `talk-${Date.now()}`,
          text,
          done: (why) => {
            if (coming.current !== next) return;
            coming.current = null;
            setDraft(null);
            if (why === null) placed(true);
            else refused(new Error(why));
          },
        };
        coming.current = next;
        setDraft(next);
      }),
    [],
  );

  useEffect(() => {
    onState({
      open,
      name,
      label: open ? "Fold the conversation" : `Ask ${name}`,
      shortcut: workspaceFoldShortcutLabel(linux),
      turn,
      ask,
      put,
    });
  }, [onState, open, name, linux, turn, ask, put]);

  const keyState = useRef({ covered, turn });
  keyState.current = { covered, turn };
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (keyState.current.covered) return;
      if (event.defaultPrevented || underDialog() || !isWorkspaceFoldShortcut(event)) return;
      if (event.target instanceof Element && event.target.closest("[data-has-aside]") !== null)
        return;
      event.preventDefault();
      event.stopPropagation();
      keyState.current.turn();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  if (hidden) return null;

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
        draft={draft}
        onFold={fold}
      />
    )
  );
}
