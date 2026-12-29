/**
 * What opening a recording asks for `bun run dev` (graph-modules E03 S5): the folder of a recording as
 * its drive's rows list it, the fetch of its sound, its transcript, and a sound to hear, since the
 * page has no `keeper-…://` scheme. A viewing aid; what is where is Rust's word.
 *
 * `?recordings=refused`: the first fetch of each sound fails.
 */
import type { ReadOnlyGetVm } from "@/lib/ipc/gen/ReadOnlyGetVm";
import type { ReadOnlyListingVm } from "@/lib/ipc/gen/ReadOnlyListingVm";
import { TRANSCRIPT_FIXTURE } from "./transcription-fixture";

type Entry = ReadOnlyListingVm["entries"][number];

/** How long a sound of the rig is, in seconds: as long as the fixture's transcript. */
const SECONDS = TRANSCRIPT_FIXTURE.transcript.duration;
const FETCH_MS = 2_500;
const TRANSCRIPT = "transcript of ";

const cached = new Set<string>();
const refused = new Set<string>();

const entry = (id: string, path: string, parts: Partial<Entry>): Entry => ({
  id,
  name: path.split("/").pop() ?? path,
  path,
  revision: "1",
  kind: "file",
  size: 900,
  mediaType: null,
  mtimeMs: null,
  local: { state: { kind: "virtual" }, pinned: "none", releaseAtMs: null, arriving: false },
  node: null,
  tags: [],
  ...parts,
});

/** The files of a recording's folder: `here` lies in the drive's folder, `said` has a transcript. */
export const recordingEntries = (
  folder: string,
  {
    mediaIds,
    sizeBytes,
    here,
    said,
  }: { mediaIds: string[]; sizeBytes: number; here: boolean; said: boolean },
): Entry[] => [
  entry(`manifest of ${folder}`, `${folder}/manifest.json`, {}),
  ...mediaIds.map((id) =>
    entry(id, `${folder}/audio-0000.m4a`, {
      kind: "audio",
      size: sizeBytes,
      mediaType: "audio/mp4",
      ...(here
        ? {
            local: {
              state: { kind: "materialized" },
              pinned: "none",
              releaseAtMs: null,
              arriving: false,
            },
          }
        : {}),
    }),
  ),
  ...(said ? [entry(`${TRANSCRIPT}${folder}`, `${folder}/transcript.json`, { size: 40_000 })] : []),
];

/** Whether `id` is a file of a recording here. */
export const isOfRecording = (id: string) => id.startsWith(TRANSCRIPT) || id.startsWith("sound-");

export async function fetchOfRecording(id: string): Promise<ReadOnlyGetVm> {
  const sound = id.startsWith("sound-");
  if (sound && !cached.has(id)) await new Promise((done) => setTimeout(done, FETCH_MS));
  const refuses = new URLSearchParams(window.location.search).get("recordings") === "refused";
  if (sound && refuses && !refused.has(id)) {
    refused.add(id);
    throw { code: "internal", message: "the server did not answer in time", retriable: true };
  }
  cached.add(id);
  return { name: id, media_type: null, size_bytes: null, fetched: true, drive_id: null };
}

/** `files_readonly_text` of a sound: refused as no text once it is here, else as not here. */
export const textOfRecording = (id: string) =>
  Promise.reject({
    code: cached.has(id) ? "INVALID_ARGUMENT" : "UNAVAILABLE",
    reason: cached.has(id) ? "not_text" : "not_cached",
    message: "This file is not text keeper can show here.",
    retryable: !cached.has(id),
  });

/** Its transcript, whose one part is the sound of {@link recordingEntries}. */
export function bytesOfRecording(): ArrayBuffer {
  const { transcript } = TRANSCRIPT_FIXTURE;
  const [part] = transcript.source.parts;
  const source = { ...transcript.source, parts: [{ ...part, file: "audio-0000.m4a" }] };
  return new TextEncoder().encode(JSON.stringify({ ...transcript, source })).buffer;
}

/** A quiet tone as a WAV file of eight-bit samples. */
function tone(): string {
  const rate = 8_000;
  const samples = rate * SECONDS;
  const view = new DataView(new ArrayBuffer(44 + samples));
  const text = (at: number, word: string) => {
    for (const [i, letter] of [...word].entries()) view.setUint8(at + i, letter.charCodeAt(0));
  };
  text(0, "RIFF");
  view.setUint32(4, 36 + samples, true);
  text(8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, rate, true);
  view.setUint32(28, rate, true);
  view.setUint16(32, 1, true);
  view.setUint16(34, 8, true);
  text(36, "data");
  view.setUint32(40, samples, true);
  for (let i = 0; i < samples; i += 1) {
    view.setUint8(44 + i, 128 + Math.round(12 * Math.sin((i / rate) * 2 * Math.PI * 220)));
  }
  return URL.createObjectURL(new Blob([view], { type: "audio/wav" }));
}

let sound: string | null = null;

/** In the page every sound of keeper's own schemes is one tone: a player there has something to play. */
export function serveSounds(): void {
  const own = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "src");
  if (own?.set === undefined) return;
  const { set } = own;
  Object.defineProperty(HTMLMediaElement.prototype, "src", {
    ...own,
    set(this: HTMLMediaElement, url: string) {
      if (!(this instanceof HTMLAudioElement) || !/^(keeper-|https?:\/\/keeper-)/.test(url)) {
        set.call(this, url);
        return;
      }
      sound ??= tone();
      set.call(this, sound);
    },
  });
}
