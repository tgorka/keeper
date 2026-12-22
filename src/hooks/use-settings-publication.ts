/**
 * How the settings file open in an editor stands with the drive it is a document of: the line
 * the stone's viewer and the Files viewer show beside it.
 *
 * Rust decides whether the file is one, what is published and every sentence; `null` is any other
 * file, and nothing is ever said of one. {@link SettingsPublication.saved} is the only call that
 * publishes, and an editor makes it right after a person's Save wrote the file: opening,
 * reloading, renaming or waiting only asks.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import {
  type EditedFile,
  type SettingsPublicationVm,
  settingsPublication,
  settingsPublish,
} from "@/lib/ipc/client";

/** How often keeper asks again: while a document is on its way, or while nothing answers. */
export const PUBLICATION_POLL_MS = 2_000;

/** A settings document was saved, and nobody could be told to publish it. */
export const NOT_HANDED_OVER = "Saved, but not published. Save again to publish it.";

export interface SettingsPublication {
  /** The line to show, or `null` for a file that is no settings document. */
  publication: SettingsPublicationVm | null;
  /** The person's Save wrote `text` into `file`: publish it if it is a settings document. */
  saved: (file: EditedFile, text: string) => Promise<void>;
}

/** What was asked about: the file and the text it holds. */
const keyOf = (file: EditedFile, text: string): string => JSON.stringify([file, text]);

/** @param file the file open here, or `null` for none that could be a settings document.
 *  @param text what the file holds, never an unsaved draft. */
export function useSettingsPublication(file: EditedFile | null, text: string): SettingsPublication {
  const [publication, setPublication] = useState<SettingsPublicationVm | null>(null);
  // Nothing answered: whether the file is a settings document, or how it stands, is asked again.
  const [unanswered, setUnanswered] = useState(false);
  // The last question wins: a slower answer to an earlier one changes nothing.
  const question = useRef(0);
  const saving = useRef<string | null>(null);
  /** The last file Rust said is a settings document. */
  const document = useRef<string | null>(null);
  const key = file === null ? null : keyOf(file, text);

  const answered = useCallback((file: EditedFile, next: SettingsPublicationVm | null): void => {
    document.current = next === null ? null : JSON.stringify(file);
    setUnanswered(false);
    setPublication(next);
  }, []);

  const ask = useCallback(
    (key: string, again = false) => {
      const [file, text] = JSON.parse(key) as [EditedFile, string];
      const mine = ++question.current;
      settingsPublication(file, text).then(
        (next) => {
          if (question.current === mine) answered(file, next);
        },
        (raw: unknown) => {
          if (!again) logFailure("settings.publication")(raw);
          if (question.current === mine) setUnanswered(true);
        },
      );
    },
    [answered],
  );

  useEffect(() => {
    // A Save already asks for the text it has just written.
    const asked = key !== null && key === saving.current;
    saving.current = null;
    if (asked) return;
    question.current += 1;
    setUnanswered(false);
    setPublication(null);
    if (key !== null) ask(key);
  }, [key, ask]);

  useEffect(
    () => () => {
      question.current += 1;
    },
    [],
  );

  const polled = unanswered || publication?.state === "waiting";
  useEffect(() => {
    if (!polled || key === null) return;
    const poll = window.setInterval(() => ask(key, true), PUBLICATION_POLL_MS);
    return () => window.clearInterval(poll);
  }, [polled, key, ask]);

  const saved = useCallback(
    async (file: EditedFile, text: string): Promise<void> => {
      saving.current = keyOf(file, text);
      const mine = ++question.current;
      try {
        const next = await settingsPublish(file, text);
        if (question.current === mine) answered(file, next);
      } catch (raw: unknown) {
        logFailure("settings.publish")(raw);
        if (question.current !== mine) return;
        // Of a file not known to be one, nothing is said until something answers.
        setPublication(
          document.current === JSON.stringify(file)
            ? { state: "notPublished", sentence: NOT_HANDED_OVER, again: true }
            : null,
        );
        setUnanswered(true);
      }
    },
    [answered],
  );

  return { publication, saved };
}
