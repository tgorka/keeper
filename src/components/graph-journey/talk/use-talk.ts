/**
 * The conversation on the map: whether it is open, what it is about, and the microphone pressed from
 * outside it. What is said, and to whom, is the companion's, which the shell brings (`TalkPort`); this
 * holds only what the map has to know to give it room.
 */
import { useCallback, useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { ReadPinnedCompanion, TalkSubject } from "../shell-port";

const OPEN_KEY = "keeper:river-talk-open";

function keptOpen(): boolean {
  try {
    return window.localStorage.getItem(OPEN_KEY) === "1";
  } catch {
    return false;
  }
}

function keepOpen(open: boolean): void {
  try {
    window.localStorage.setItem(OPEN_KEY, open ? "1" : "0");
  } catch {
    // A convenience of this window: without a store it starts folded.
  }
}

export interface Talk {
  open: boolean;
  /** Whom the line asks: the pinned conversation's name, else the person's agent. */
  name: string;
  /** What a message is about, unless the person took it off. */
  subject: TalkSubject | null;
  /** Rises with each press of the microphone on the line; 0 while nothing asked for it. */
  dictate: number;
  /** Rises with each press that opens it by hand: the composer takes the focus then. */
  asked: number;
  ask(): void;
  speak(): void;
  fold(): void;
  /** Clears dictation and hand-opened focus requests without changing whether it stays open. */
  quiet(): void;
  removeSubject(): void;
}

/**
 * `here`: somebody can be talked to on this device. `about`: the stone or file before the person.
 * `pinned`: whom they talk to first, for the name on the line.
 */
export function useTalk(
  here: boolean,
  about: TalkSubject | null,
  pinned?: ReadPinnedCompanion,
): Talk {
  const [open, setOpen] = useState(keptOpen);
  const [dictate, setDictate] = useState(0);
  const [asked, setAsked] = useState(0);
  const [removed, setRemoved] = useState<string | null>(null);
  const [name, setName] = useState("");
  // Asked again as it folds and opens: it may have been pinned anew meanwhile.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `open` is when it is asked again.
  useEffect(() => {
    if (!here || pinned === undefined) return;
    let live = true;
    void Promise.resolve(pinned())
      .then((found) => live && setName(found?.label.trim() ?? ""))
      .catch(logFailure("journey.talk.pinned"));
    return () => {
      live = false;
    };
  }, [here, open, pinned]);
  // Something else before them is something new to talk about.
  const link = about?.link ?? null;
  if (removed !== null && removed !== link) setRemoved(null);
  const show = useCallback((next: boolean) => {
    setOpen(next);
    keepOpen(next);
  }, []);
  const quiet = useCallback(() => {
    setDictate(0);
    setAsked(0);
  }, []);
  return {
    open: here && open,
    name: name || "your agent",
    subject: link !== null && removed === link ? null : about,
    dictate,
    asked,
    ask: useCallback(() => {
      setAsked((n) => n + 1);
      show(true);
    }, [show]),
    speak: useCallback(() => {
      setDictate((n) => n + 1);
      show(true);
    }, [show]),
    fold: useCallback(() => {
      // The panel goes, and with it the microphone; opened again it must not start by itself.
      quiet();
      show(false);
    }, [quiet, show]),
    quiet,
    removeSubject: useCallback(() => setRemoved(link), [link]),
  };
}
