/**
 * How the settings file open in an editor stands with the drive it is a document of: the line
 * the stone's viewer and the Files viewer show beside it.
 *
 * Rust decides whether the file is one, what is published and every sentence; `null` is any other
 * file. {@link SettingsPublication.saved} is the only call that publishes, and an editor makes it
 * right after a person's Save wrote the file: opening, reloading or waiting only asks.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import {
  type EditedFile,
  type SettingsPublicationVm,
  settingsPublication,
  settingsPublish,
} from "@/lib/ipc/client";
import { syncErrorMessage } from "@/lib/stores/sync";

/** How often a document on its way is asked about: until it is published or refused. */
export const PUBLICATION_POLL_MS = 2_000;

export interface SettingsPublication {
  /** The line to show, or `null` for a file that is no settings document. */
  publication: SettingsPublicationVm | null;
  /** The person's Save wrote `text` into `file`: publish it if it is a settings document. */
  saved: (file: EditedFile, text: string) => Promise<void>;
}

/** What was asked about: the file and the text it holds. */
const keyOf = (file: EditedFile, text: string): string => JSON.stringify([file, text]);

/** @param file the file open here, or `null` for none that could be a settings document.
 *  @param text what the file holds, never an unsaved draft.
 *  @param name the name it was given here, if any: a renamed file is another document, or none. */
export function useSettingsPublication(
  file: EditedFile | null,
  text: string,
  name: string | null = null,
): SettingsPublication {
  const [publication, setPublication] = useState<SettingsPublicationVm | null>(null);
  // The last question wins: a slower answer to an earlier one changes nothing.
  const question = useRef(0);
  const saving = useRef<string | null>(null);
  const key = file === null ? null : keyOf(file, text);

  const ask = useCallback((key: string) => {
    const [file, text] = JSON.parse(key) as [EditedFile, string];
    const mine = ++question.current;
    settingsPublication(file, text).then((next) => {
      if (question.current === mine) setPublication(next);
    }, logFailure("settings.publication"));
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new name asks about the same file again.
  useEffect(() => {
    // A Save already asks for the text it has just written.
    const asked = key !== null && key === saving.current;
    saving.current = null;
    if (asked) return;
    question.current += 1;
    setPublication(null);
    if (key !== null) ask(key);
  }, [key, name, ask]);

  useEffect(
    () => () => {
      question.current += 1;
    },
    [],
  );

  const waiting = publication?.state === "waiting";
  useEffect(() => {
    if (!waiting || key === null) return;
    const poll = window.setInterval(() => ask(key), PUBLICATION_POLL_MS);
    return () => window.clearInterval(poll);
  }, [waiting, key, ask]);

  const saved = useCallback(async (file: EditedFile, text: string): Promise<void> => {
    saving.current = keyOf(file, text);
    const mine = ++question.current;
    let next: SettingsPublicationVm | null;
    try {
      next = await settingsPublish(file, text);
    } catch (raw: unknown) {
      logFailure("settings.publish")(raw);
      next = {
        state: "notPublished",
        sentence: `Not published. ${syncErrorMessage(raw)}`,
        again: true,
      };
    }
    if (question.current === mine) setPublication(next);
  }, []);

  return { publication, saved };
}
