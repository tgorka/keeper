/**
 * A recording opened from the map (graph-modules E03 S5, D-77): the module's fill of `node/open/v1`. It
 * plays in keeper's own player beside its transcript, in the frame every module opens in
 * (`node-open.tsx`). A chunk of its own, which comes with the press.
 *
 * - One that the index plays is on this disk: Rust says what there is to play and where its transcript
 *   lies, as it does for a note's block, and the transcript may be corrected here as in Recordings. Where
 *   Rust refuses that, as for a transcript it cannot read, one of a drive is opened as any other.
 * - Any other is opened by the entries of its folder in the drive: its sound may be on the server alone,
 *   or in a folder the index does not cover. The transcript is read at once, for it is small. The sound
 *   is fetched when the person says so, with its size said before, into keeper's cache on this device;
 *   what is there already is not asked about again.
 */
import { Download, LoaderCircle } from "lucide-react";
import {
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { TranscriptPlayer } from "@/components/transcription/transcript-player";
import {
  TranscriptViewer,
  type TranscriptViewerHandle,
} from "@/components/transcription/transcript-viewer";
import { Button } from "@/components/ui/button";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import {
  filesReadonlyBytes,
  filesReadonlyGet,
  filesReadonlyText,
  type MediaRef,
  mediaBlockResolve,
  type TranscriptMediaVm,
} from "@/lib/ipc/client";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import type { Transcript } from "@/lib/ipc/gen/Transcript";
import { formatSize } from "@/lib/recording-format";
import { syncErrorMessage } from "@/lib/stores/sync";
import { fileAssetUrl, readOnlyFileUrl } from "@/lib/viewers/file-asset-url";
import type { SavedRecording } from "./recordings";
import { recordingsHere, sentence } from "./recordings-here";

export const NO_TRANSCRIPT = "No transcript yet";

/** The newest transcript this keeper reads (`TRANSCRIPT_VERSION` in Rust). */
export const TRANSCRIPT_VERSION = 1;
const TRANSCRIPT = "transcript.json";
/** What the recorder calls its parts: `screen-0001.mov` or `audio-0001.m4a`, and `camera-0001.mov` beside one. */
const PART = /^(screen|audio)-/;
const CAMERA = "camera-";

const NOTHING_TO_PLAY: TranscriptMediaVm = { parts: [], hasCamera: false, hasScreen: false };

// ── What it asks ─────────────────────────────────────────────────────────────────────────────

/** `null` until there is an answer. */
type Answer<T> = { value: T } | { refusal: string } | null;

/** What `ask` answers, asked as this mounts and again by the press that is given back. */
function useAnswer<T>(ask: () => Promise<T>, otherwise: string): [Answer<T>, () => void] {
  const [answer, setAnswer] = useState<Answer<T>>(null);
  const [turn, setTurn] = useState(0);
  const latest = useRef({ ask, otherwise });
  // biome-ignore lint/correctness/useExhaustiveDependencies: `turn` is the request to ask again.
  useEffect(() => {
    let here = true;
    setAnswer(null);
    const { ask, otherwise } = latest.current;
    ask().then(
      (value) => {
        if (here) setAnswer({ value });
      },
      (raw: unknown) => {
        logFailure("places.recordings.open")(raw);
        if (here) setAnswer({ refusal: sentence(syncErrorMessage(raw, otherwise)) });
      },
    );
    return () => {
      here = false;
    };
  }, [turn]);
  return [answer, useCallback(() => setTurn((n) => n + 1), [])];
}

/** What is on its way, by entry: it comes to its end though nobody waits, so none is asked for twice. */
const onItsWay = new Map<string, Promise<unknown>>();

/** Bring one file of a drive into keeper's cache on this device. */
function bring(domain: string, id: string): Promise<unknown> {
  const key = `${domain}/${id}`;
  const coming =
    onItsWay.get(key) ?? filesReadonlyGet(domain, id).finally(() => onItsWay.delete(key));
  onItsWay.set(key, coming);
  return coming;
}

/**
 * Whether a sound or a picture of a drive is in keeper's cache. Asked for as a text, one that is there
 * is refused as none; only one that is not there is refused as that, and nothing is fetched.
 */
async function isCached(domain: string, id: string): Promise<boolean> {
  try {
    await filesReadonlyText(domain, id);
    return true;
  } catch (raw) {
    return isCoreError(raw) && (raw.reason === "not_text" || raw.reason === "too_large");
  }
}

const byNumber = (a: ReadOnlyEntryVm, b: ReadOnlyEntryVm) =>
  a.name.localeCompare(b.name, undefined, { numeric: true });

/** A recording's folder, as its drive's rows have it. */
interface InDrive {
  domain: string;
  media: readonly ReadOnlyEntryVm[];
  transcript: ReadOnlyEntryVm | null;
  /** Which of `media` have to be fetched before it plays. */
  missing: readonly ReadOnlyEntryVm[];
  srcOf(ref: MediaRef): string;
}

type Kept = SavedRecording & Required<Pick<SavedRecording, "domain" | "inDrive">>;

async function readFolder({ domain, inDrive, profileId, elsewhere }: Kept): Promise<InDrive> {
  const { entries } = await filesReadonlyListAll(domain, inDrive.drive, inDrive.folder);
  const sounds = entries.filter(({ id }) => inDrive.media.includes(id)).sort(byNumber);
  // Of keeper's own recording its parts alone: a file somebody put beside them is not of it.
  const media = sounds.some(({ name }) => PART.test(name))
    ? sounds.filter(({ name }) => PART.test(name) || name.startsWith(CAMERA))
    : sounds;
  /**
   * Served from the drive's folder on this device, else from the cache. The list asked the disk (D-61);
   * what a listing says of one file is keeper's record of it.
   */
  const onDisk = ({ local }: ReadOnlyEntryVm) =>
    profileId !== null && elsewhere === false && local.state.kind === "materialized";
  const away = await Promise.all(
    media.map(async (file) => !onDisk(file) && !(await isCached(domain, file.id))),
  );
  const byPath = new Map(media.map((file) => [file.path, file]));
  return {
    domain,
    media,
    transcript: entries.find(({ name }) => name === TRANSCRIPT) ?? null,
    missing: media.filter((_, at) => away[at]),
    srcOf: ({ relativePath }) => {
      const file = byPath.get(relativePath);
      return file === undefined || onDisk(file)
        ? fileAssetUrl(profileId ?? "", relativePath)
        : readOnlyFileUrl(domain, file.id);
    },
  };
}

async function readTranscript(domain: string, { id }: ReadOnlyEntryVm): Promise<Transcript> {
  await bring(domain, id);
  const text = new TextDecoder().decode(await filesReadonlyBytes(domain, id));
  let said: Partial<Transcript> | null = null;
  try {
    said = JSON.parse(text);
  } catch (raw) {
    logFailure("places.recordings.open.transcript")(raw);
  }
  const { version = 0, utterances, speakers, engine, source } = said ?? {};
  if (
    version > TRANSCRIPT_VERSION ||
    !Array.isArray(utterances) ||
    !Array.isArray(speakers) ||
    !engine
  ) {
    throw new Error("keeper cannot read its transcript here: a newer keeper may have written it.");
  }
  return {
    ...(said as Transcript),
    source: { ...(source as Transcript["source"]), parts: source?.parts ?? [] },
  };
}

/** What there is to play: the parts its transcript was heard from, on its timeline, or else all of them. */
function mediaOf({ media }: InDrive, transcript: Transcript | null): TranscriptMediaVm {
  const cameras = media.filter(({ name }) => name.startsWith(CAMERA));
  const others = media.filter((file) => !cameras.includes(file));
  const said = others.filter(({ name }) =>
    transcript?.source.parts.some((part) => part.file === name),
  );
  const main = said.length > 0 ? said : others.length > 0 ? others : cameras;
  const ref = ({ path, kind }: ReadOnlyEntryVm): MediaRef => ({
    via: "file",
    profileId: "",
    relativePath: path,
    kind: kind === "video" ? "video" : "audio",
  });
  const numbered = (name: string) => /-(\d+)\.[^.]+$/.exec(name)?.[1];
  const parts = main
    .map((file) => {
      const heard = transcript?.source.parts.find((part) => part.file === file.name);
      const beside = cameras.find(
        ({ name }) => file.name.startsWith("screen-") && numbered(name) === numbered(file.name),
      );
      return {
        file: file.name,
        offset: heard?.offset ?? 0,
        // Not known: the player reads it off the file.
        duration: heard?.duration ?? 0,
        screen: ref(file),
        camera: beside === undefined ? null : ref(beside),
        audioTracks: (heard?.tracks ?? []).flatMap(({ track, origin }) =>
          track === null ? [] : [{ index: track, origin }],
        ),
        here: true,
      };
    })
    .sort((a, b) => a.offset - b.offset);
  return {
    parts,
    hasCamera: parts.some(({ camera }) => camera !== null),
    hasScreen: parts.some(({ screen }) => screen.kind === "video"),
  };
}

/** How large they are together; `null` where the drive does not say. */
function sizeOf(files: readonly ReadOnlyEntryVm[]): string | null {
  if (files.some(({ size }) => size === null)) return null;
  const bytes = files.reduce((sum, { size }) => sum + (size ?? 0), 0);
  return bytes < 1_000_000 ? "less than 1 MB" : formatSize(bytes);
}

// ── What it shows ────────────────────────────────────────────────────────────────────────────

function Says({ children }: { children: ReactNode }) {
  return (
    <p role="status" className="text-muted-foreground">
      {children}
    </p>
  );
}

function Refused({ says, again }: { says: string; again: () => void }) {
  return (
    <div role="alert" className="flex flex-wrap items-center gap-2">
      <p className="min-w-0 break-words text-destructive">{says}</p>
      <Button size="sm" variant="outline" onClick={again}>
        Try again
      </Button>
    </div>
  );
}

/** How far it was heard, and whether it plays. */
interface Heard {
  seconds: number;
  playing: boolean;
}

interface PlayerProps extends Pick<Partial<InDrive>, "srcOf"> {
  media: TranscriptMediaVm;
  /** Kept up for whoever goes on with it. */
  heard?: RefObject<Heard>;
  children: ReactNode;
}

/** The player alone, and under it what is to be said of the transcript. */
function Player({ media, srcOf, heard, children }: PlayerProps) {
  const [follow, setFollow] = useState(true);
  return (
    <div className="min-h-0 space-y-3 overflow-auto">
      {media.parts.length > 0 && (
        <TranscriptPlayer
          media={media}
          srcOf={srcOf}
          follow={follow}
          onFollowChange={setFollow}
          onTime={(seconds) => {
            if (heard) heard.current.seconds = seconds;
          }}
          onPlayingChange={(playing) => {
            if (heard) heard.current.playing = playing;
          }}
          onJump={() => {}}
        />
      )}
      {children}
    </div>
  );
}

/** One the index plays. */
function OnThisDisk({ recording }: { recording: SavedRecording }) {
  const { sessionId, profileId } = recording;
  const [answer, again] = useAnswer(
    () => mediaBlockResolve(null, `session = ${JSON.stringify(sessionId)}`),
    "keeper could not open this recording.",
  );
  if (answer === null) return <Says>Opening the recording.</Says>;
  if ("refusal" in answer) {
    // Its sound plays all the same, and what is wrong with the transcript is said there.
    if (isKept(recording)) return <ByEntries recording={recording} />;
    return <Refused says={answer.refusal} again={again} />;
  }
  const { transcribed, transcriptPath, media } = answer.value;
  return transcribed && transcriptPath !== null ? (
    <TranscriptViewer path={transcriptPath} profileId={profileId} title={null} />
  ) : (
    <Player media={media}>
      <Says>{NO_TRANSCRIPT}</Says>
    </Player>
  );
}

/** What has to come before it plays, how large that is, and how it is coming. */
function FetchFirst({
  of: { domain },
  missing,
  onCame,
}: {
  of: InDrive;
  missing: readonly ReadOnlyEntryVm[];
  onCame(id: string): void;
}) {
  const [now, setNow] = useState<
    | { is: "offered" | "stopped" }
    | { is: "coming"; file: number; files: number; size: string | null }
    | { is: "refused"; says: string }
  >({ is: "offered" });
  /** Another press: what the one before still waits for is not gone on with. */
  const turn = useRef(0);
  const closed = useRef(false);
  useEffect(() => {
    closed.current = false;
    return () => {
      closed.current = true;
    };
  }, []);
  const stop = () => {
    turn.current += 1;
    setNow({ is: "stopped" });
  };
  /** Nothing is on its way any more after a Stop. */
  const settle = () => setNow((last) => (last.is === "stopped" ? { is: "offered" } : last));
  const fetchAll = async () => {
    turn.current += 1;
    const mine = turn.current;
    const goesOn = () => mine === turn.current && !closed.current;
    const size = sizeOf(missing);
    for (const [at, { id }] of missing.entries()) {
      setNow({ is: "coming", file: at + 1, files: missing.length, size });
      try {
        await bring(domain, id);
      } catch (raw) {
        logFailure("places.recordings.fetch")(raw);
        const says = sentence(syncErrorMessage(raw, "keeper could not fetch it"));
        if (goesOn()) setNow({ is: "refused", says });
        else settle();
        return;
      }
      // It is here, though somebody pressed Stop meanwhile.
      onCame(id);
      if (!goesOn()) {
        settle();
        return;
      }
    }
  };

  const pictures = missing.some(({ kind }) => kind === "video");
  const size = sizeOf(missing);
  const what = `${pictures ? "Its picture and sound are" : "Its sound is"} on the server`;
  return (
    <section aria-label="Fetch the recording" className="space-y-2 rounded-md border p-3">
      {now.is === "coming" ? (
        <div className="flex flex-wrap items-center gap-2">
          <LoaderCircle className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />
          <p role="status" className="min-w-0">
            Fetching{now.size === null ? " it" : ` ${now.size}`}
            {now.files > 1 ? `, file ${now.file} of ${now.files}` : ""}.
          </p>
          <Button size="sm" variant="outline" onClick={stop}>
            Stop
          </Button>
        </div>
      ) : (
        <>
          {now.is === "refused" && (
            <p role="alert" className="break-words text-destructive">
              {now.says}
            </p>
          )}
          <div className="flex flex-wrap items-center gap-2">
            <p className="min-w-0">
              {what}
              {size === null ? "" : `: ${size}`}.
            </p>
            <Button size="sm" onClick={() => void fetchAll()}>
              <Download aria-hidden />
              {now.is === "refused" ? "Fetch again" : "Fetch"}
            </Button>
          </div>
          {now.is === "stopped" && (
            <p role="status" className="text-muted-foreground">
              Stopped. The file that was on its way still comes.
            </p>
          )}
        </>
      )}
    </section>
  );
}

const NO_CLIP =
  "keeper's index on this device does not play this recording, so no clip of it can be copied here.";

function OfDrive({ of }: { of: InDrive }) {
  const [came, setCame] = useState<readonly string[]>([]);
  const missing = of.missing.filter(({ id }) => !came.includes(id));
  const file = of.transcript;
  const [answer, again] = useAnswer(
    async () => (file === null ? null : readTranscript(of.domain, file)),
    "keeper could not read its transcript.",
  );
  const transcript = answer !== null && "value" in answer ? answer.value : null;
  // The sound does not wait for the transcript, whose viewer goes on where the player alone was.
  const heard = useRef<Heard>({ seconds: 0, playing: false });
  const goOn = useCallback((viewer: TranscriptViewerHandle | null) => {
    const { seconds, playing } = heard.current;
    if (seconds > 0 || playing) viewer?.seek(seconds, playing);
  }, []);
  const away = missing.length > 0;
  const media = useMemo(
    () => (away ? NOTHING_TO_PLAY : mediaOf(of, transcript)),
    [away, of, transcript],
  );
  return (
    <>
      {away && (
        <FetchFirst of={of} missing={missing} onCame={(id) => setCame((now) => [...now, id])} />
      )}
      {of.media.length === 0 && <Says>There is nothing to play in it.</Says>}
      {transcript !== null && file !== null ? (
        <TranscriptViewer
          ref={goOn}
          readOnly
          path={file.path}
          title={null}
          transcript={transcript}
          media={media}
          srcOf={of.srcOf}
          composeClip={() => Promise.reject(new Error(NO_CLIP))}
        />
      ) : (
        <Player media={media} srcOf={of.srcOf} heard={heard}>
          {answer === null ? (
            <Says>Opening its transcript.</Says>
          ) : "refusal" in answer ? (
            <Refused says={answer.refusal} again={again} />
          ) : (
            <Says>{NO_TRANSCRIPT}</Says>
          )}
        </Player>
      )}
    </>
  );
}

/** One the index does not play, by the entries of its folder. */
function ByEntries({ recording }: { recording: Kept }) {
  const [answer, again] = useAnswer(
    () => readFolder(recording),
    "keeper could not read this recording's folder.",
  );
  if (answer === null) return <Says>Opening the recording.</Says>;
  if ("refusal" in answer) return <Refused says={answer.refusal} again={again} />;
  return <OfDrive of={answer.value} />;
}

const isKept = (one: SavedRecording): one is Kept =>
  one.domain !== undefined && one.inDrive !== undefined;

export function RecordingsOpen({ opened }: Partial<NodeSlotProps>) {
  // As it was when it was opened: the list is read again under it, and may have let go of it.
  const [recording] = useState(() => {
    const { found, listed } = recordingsHere.getState();
    // What the stone lists is read anew; what `Find` opened is as it was found, perhaps long ago.
    return [...listed, ...(found === null ? [] : [found])].find(
      ({ sessionId }) => sessionId === opened?.id,
    );
  });
  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col gap-3 overflow-auto p-3 text-sm">
      {recording === undefined ? (
        <Says>This recording is not in the list any more.</Says>
      ) : !recording.elsewhere && recording.playablePath !== null ? (
        <OnThisDisk recording={recording} />
      ) : isKept(recording) ? (
        <ByEntries recording={recording} />
      ) : (
        <Says>keeper does not know where its files are.</Says>
      )}
    </div>
  );
}
