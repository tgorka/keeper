/**
 * The conversation comes once the map has drawn, in a chunk of its own (`check:journey-chunks` names
 * it in `AFTER_MAP`): the map does not wait for it, and works without it.
 */
import { type ComponentProps, useEffect, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import { pressedPart } from "../pressed";
import type { TalkHost } from "./talk-host";

export const TALK = pressedPart("the conversation", () =>
  import("./talk-host").then((module) => module.TalkHost),
);

const logTalk = logFailure("journey.talkLoad");

export function LaterTalk(props: ComponentProps<typeof TalkHost>) {
  const Host = useSyncExternalStore(TALK.subscribe, TALK.get);
  useEffect(() => {
    if (TALK.get() !== null) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const frame = requestAnimationFrame(() => {
      timer = setTimeout(() => void TALK.load().catch(logTalk));
    });
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
    };
  }, []);
  return Host === null ? null : <Host {...props} />;
}
