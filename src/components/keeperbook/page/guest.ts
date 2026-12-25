/**
 * The page as a guest in the frame of an opened file (`lib/viewers/file-frame.ts`, story 3.4). The frame draws the heading and
 * the bar from what is said here; the paper, the writing bar, the menus and every fault stay the page's own.
 */
import { useLayoutEffect, useRef, useSyncExternalStore } from "react";
import type {
  FileControl,
  FileFrame,
  FilePerson,
  FileSaid,
  FileStand,
} from "@/lib/viewers/file-frame";

export type GuestSaid = FileSaid & { readonly controls: readonly FileControl[] };

const nothing = () => () => {};
const none = () => null;

/** How the frame holds the page now; `null` without a frame, and the page is on its own as ever. */
export function useFileStand(frame: FileFrame | undefined): FileStand | null {
  return useSyncExternalStore(
    frame === undefined ? nothing : (changed) => frame.subscribe(changed),
    frame === undefined ? none : () => frame.stand(),
  );
}

/**
 * What of it can be seen or done, without the functions: those may be new with every render and are asked for when needed.
 * Whatever is said beside what is named here counts as it is.
 */
function facts({ title, people, controls, canLeave, onPeople, ...rest }: GuestSaid): string {
  const plain = ({ icon, run, ...one }: FileControl) => one;
  const person = ({ sign, ...one }: FilePerson) => one;
  return JSON.stringify([
    rest,
    title?.text,
    title?.rename !== undefined,
    people?.map(person),
    controls.map(plain),
  ]);
}

/** Says `said` to the frame once and again whenever a fact in it changed, and takes it back when the page goes. */
export function useSaid(frame: FileFrame | undefined, said: GuestSaid): void {
  const latest = useRef(said);
  useLayoutEffect(() => {
    latest.current = said;
  });
  const now = facts(said);
  // Before the first painting, so that the paper has its size once the frame has given the writing bar its place.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the facts say when; what is done is always the newest
  useLayoutEffect(() => {
    if (frame === undefined) return;
    const { title, controls, ...rest } = latest.current;
    const next: GuestSaid = {
      ...rest,
      canLeave: () => latest.current.canLeave?.() ?? Promise.resolve(true),
      onPeople: (button) => latest.current.onPeople?.(button),
      title: title && {
        ...title,
        rename: title.rename && ((button) => latest.current.title?.rename?.(button)),
      },
      controls: controls.map((control) => ({
        ...control,
        run: (button) => latest.current.controls.find(({ id }) => id === control.id)?.run(button),
      })),
    };
    frame.say(next);
  }, [frame, now]);
  useLayoutEffect(() => () => frame?.say(null), [frame]);
}
