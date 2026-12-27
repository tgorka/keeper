/**
 * Gives a sound or a film to its element so that it plays on every system.
 *
 * keeper serves its files at addresses of its own (`media-src.ts`). On Linux, WebKitGTK hands what an element plays to
 * GStreamer, which knows `http` and `blob` and no address of an app: an `<audio>` pointed at `keeper-recording://…`
 * fails at once with "source not supported", however good the file and the decoder are. There the element is given the
 * same bytes from memory: read here, slice by slice as the handlers serve them, and played from a `blob:` address.
 * Everywhere else the address itself is given, and nothing here is heard of.
 *
 * Which of the two it is, the shell says (`DesktopVm`), and it lets this page read the bytes under the same condition
 * (`note_protocol.rs`, `played_from_memory`). It is never guessed from a failure: a file that is gone fails like one
 * that no engine can take, on a Mac too, where the bytes cannot be read here.
 *
 * The whole file has to be read before it plays, so one larger than {@link MOST_IN_MEMORY} is not: the element fails,
 * and {@link whyNotPlayed} says why.
 */
import { logFailure } from "@/lib/failure";
import { platformStore } from "@/lib/stores/platform";

/**
 * Half a day of speech, or some minutes of a screen. While it plays, WebKitGTK holds several copies: an hour of speech
 * (14 MB) took 30 MB, a file of 288 MB took 1.8 GB (measured in 2.54.3); all of it is free again once it is let go.
 */
export const MOST_IN_MEMORY = 200 * 1024 * 1024;
/** Two hours of speech: more than this is read for a press of Play, not for a page that was only opened. */
export const MOST_UNASKED = 40 * 1024 * 1024;
const OURS = /^keeper-[a-z-]+:\/\//;

export type NotPlayed =
  /** It would have to be read whole, and is too large for that. */
  | "too-large"
  /** Its bytes could not be read. */
  | "unread";

const reasons = new WeakMap<HTMLMediaElement, NotPlayed>();
/** Why the bytes never reached `element`; `null` where it had them, and what failed is its own `error`. */
export const whyNotPlayed = (element: HTMLMediaElement): NotPlayed | null =>
  reasons.get(element) ?? null;

class TooLarge extends Error {}

/** `large` is asked once, when the first slice says how much there is, before the rest of a large one is read. */
async function read(url: string, signal: AbortSignal, large: () => Promise<void>): Promise<Blob> {
  const slices: Blob[] = [];
  let type = "";
  let total = 1;
  for (let from = 0; from < total; ) {
    // Open at its end: a handler that has a limit cuts it, one that holds the whole file answers once.
    const answer = await fetch(url, { signal, headers: { Range: `bytes=${from}-` } });
    if (!answer.ok) throw new Error(`answered ${answer.status}`);
    // Without a range in the answer it is the whole of it.
    const whole = Number(answer.headers.get("Content-Range")?.split("/")[1]);
    if (whole > MOST_IN_MEMORY) throw new TooLarge();
    const slice = await answer.blob();
    if (slice.size === 0) throw new Error("answered nothing");
    if (from === 0 && whole > MOST_UNASKED) await large();
    type ||= answer.headers.get("Content-Type") ?? slice.type;
    slices.push(slice);
    from += slice.size;
    total = whole > 0 ? whole : from;
  }
  return new Blob(slices, { type });
}

/**
 * Points `element` at `url` and answers how to let go of it. Bytes that cannot be had are told as an `error` like any
 * other. A press of Play while they are read is kept. With `pressed` a large one is read for that press alone; not for
 * an element with the engine's own controls, which offer no Play before there is something to play.
 */
export function giveMedia(
  element: HTMLMediaElement,
  url: string,
  { pressed = false }: { pressed?: boolean } = {},
): () => void {
  if (!OURS.test(url) || platformStore.getState().desktop?.chord !== "linux") {
    element.src = url;
    return () => {};
  }
  const leaving = new AbortController();
  const { signal } = leaving;
  let address: string | null = null;
  let wanted = false;
  reasons.delete(element);
  element.addEventListener("play", () => (wanted = true), { signal });
  element.addEventListener("pause", () => (wanted = false), { signal });
  const large = () =>
    new Promise<void>((goOn) => {
      if (!pressed || wanted) goOn();
      else element.addEventListener("play", () => goOn(), { signal, once: true });
    });
  read(url, signal, large).then(
    (blob) => {
      if (signal.aborted) return;
      address = URL.createObjectURL(blob);
      element.src = address;
      // A new source stops what was asked of the element before it had one.
      if (wanted) void Promise.resolve(element.play()).catch(logFailure("media.play"));
    },
    (cause: unknown) => {
      if (signal.aborted) return;
      reasons.set(element, cause instanceof TooLarge ? "too-large" : "unread");
      element.dispatchEvent(new Event("error"));
    },
  );
  return () => {
    leaving.abort();
    reasons.delete(element);
    if (address !== null) URL.revokeObjectURL(address);
  };
}
