/**
 * What starts a recording on the Recordings stone (graph-modules E03 S3): the act, and what it asks
 * first, the drive that keeps it, the microphone, the computer's sound and a title. The module's fill
 * of `node/create/v1`, a chunk of its own: it renders nothing and says what it has as data, which the
 * view (`recordings.tsx`) puts on the stone beside its rows.
 *
 * {@link newRecording} is the whole of what it says, over plain values; {@link RecordingsCreate} reads
 * them and starts.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import type { PlaceChoice } from "@/components/graph-journey/places/contract";
import { clearRecordingSessionMove } from "@/hooks/use-recording-session";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { logFailure } from "@/lib/failure";
import { recordingAudioStart } from "@/lib/ipc/client";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import { LID_ANYWAY_LABEL, LID_TITLE, lidSentence } from "@/lib/recording-lid";
import { syncErrorMessage } from "@/lib/stores/sync";
import type { DriveAsked, DriveFolder } from "./drive-folders";
import { type DriveHere, driveName } from "./drive-name";
import { giveCreate, type NodeCreate } from "./published";
import { sentence, trail } from "./recordings";
import {
  asksForOne,
  type RecordingsHere,
  readRecordingSetup,
  recordingsHere,
} from "./recordings-here";
import { useSeen } from "./views-here";

const ID = "recordings";
const WHERE = "Choose where it goes.";
const NO_MICROPHONE = "No microphone is connected.";
const ONLY_COMPUTER =
  "No microphone is connected. Choose the computer's sound to record that alone.";

/** How often a closed lid is looked at while the choices before Start name it. */
const LID_LOOK_MS = 3_000;

/** What the person has chosen so far for the recording they are about to start. */
export interface RecordingAsk {
  /** What it is called; it may stay empty. */
  title: string;
  /** `null`: none could be offered yet, so {@link chosenOffer} takes one. */
  profileId: string | null;
  /** `null`: the default microphone. */
  sourceId: string | null;
  systemAudio: boolean;
}

export interface NewRecordingState extends Pick<RecordingsHere, "setup" | "folders" | "drives"> {
  /** The node of the module `recordings` in each drive that has one. */
  at: NodeSlotProps["at"];
  ask: RecordingAsk | null;
  do: {
    ask(drive?: string | null): string | null;
    change(part: Partial<RecordingAsk>): void;
    cancel(): void;
    /** The question goes, as one runs now: nobody took it back. */
    close(): void;
    start(): Promise<string | null>;
  };
}

/** A drive of the stone: one that can take a recording now, or why it cannot. */
interface Offer {
  /** The id keeper keys the drive by; of one that cannot take any, only a key of its own. */
  id: string;
  name: string;
  domain: string;
  /** Its recordings folder, where it has one. */
  folder: string | null;
  off: string | null;
}

/**
 * Why a drive this device offers no recording for can take none. `here`: as keeper knows the drive;
 * its listing gives an id to write by (`profileId`) only where the drive has a folder on this device.
 */
function refusal(name: string, here: DriveAsked | undefined, folder: DriveFolder | null): string {
  if (here === undefined) return `keeper has not found ${name} on this device.`;
  // Rust's own words, which name no drive.
  if (!here.write.writable) return `${name}: ${here.write.reason ?? "it can only be read."}`;
  if (folder === null) {
    return `${name} has no recordings folder here that keeper can write into. Give it one in Files.`;
  }
  return folder.profileId === null
    ? `${name} keeps no files on this device. Choose a folder for it in Files.`
    : `keeper cannot write into the recordings folder of ${name} on this device.`;
}

/**
 * The drives of the stone. On nodes of the module that is every drive with one, and every drive still
 * found by its recordings folder; where no drive has such a node, every drive this device can record
 * into, as before there were any. The rest of the device's drives are not this stone's to offer.
 */
export function offersOf({
  at,
  setup,
  folders,
  drives,
}: Pick<NewRecordingState, "at" | "setup" | "folders" | "drives">): Offer[] {
  const open = setup?.destinations ?? [];
  const called = (one: DriveHere) => driveName(one, [...drives, ...open]);
  const same = (one: DriveHere) => (other: DriveHere) =>
    one.domain === other.domain && one.drive === other.drive;
  const takes = (one: (typeof open)[number]): Offer => ({
    id: one.profileId,
    name: called(one),
    domain: one.domain,
    folder: one.folder,
    off: null,
  });
  const refuses = (one: DriveHere, name: string, folder: DriveFolder | null): Offer => ({
    id: `off:${one.domain}/${one.drive}`,
    name,
    domain: one.domain,
    folder: folder?.path ?? null,
    off: refusal(name, drives.find(same(one)), folder),
  });
  const closedOf = (one: DriveFolder) => refuses(one, called(one), one);
  const closed = folders.filter((one) => !open.some(same(one)));
  if (at.length === 0) {
    return [...open.map(takes), ...closed.map(closedOf)];
  }
  const domains = new Set([...at, ...folders].map(({ domain }) => domain));
  return [...domains].flatMap((domain) => {
    const its = (one: DriveHere) => one.domain === domain;
    const offers = [...open.filter(its).map(takes), ...closed.filter(its).map(closedOf)];
    if (offers.length > 0) return offers;
    // The graph has the node and no drive of the domain says where recordings go. Which of several
    // the node is in is not known, so the domain alone is named.
    const here = drives.filter(its);
    const one = here.find(({ write }) => write.writable) ?? here[0] ?? { domain, drive: "" };
    return [refuses(one, domain, null)];
  });
}

/**
 * The drive a start records into: the one the person chose, else the one recorded into last, else the
 * stone's first. One they chose that can take none any more is never swapped for another.
 */
export function chosenOffer(
  offers: readonly Offer[],
  ask: Pick<RecordingAsk, "profileId">,
  lastProfileId: string | null,
): Offer | undefined {
  const open = offers.filter(({ off }) => off === null);
  const by = (id: string | null) => open.find((one) => one.id === id);
  return ask.profileId === null ? (by(lastProfileId) ?? open[0]) : by(ask.profileId);
}

/** Why nothing can be recorded from this stone now, or `null`. */
function offOf(setup: RecordingAudioSetupVm | null, offers: readonly Offer[]): string | null {
  if (setup === null) return "Asking this device what it can record.";
  if (!setup.available) return sentence(setup.sentence ?? "This device cannot record audio");
  // What the computer plays can be recorded alone.
  if (setup.sources.length === 0 && !setup.systemAudio) return NO_MICROPHONE;
  if (offers.some(({ off }) => off === null)) return null;
  if (offers.length === 0) {
    return "No drive here keeps recordings. Give one a recordings folder in Files.";
  }
  const why = offers.map(({ off }) => off).join(" ");
  return offers.length === 1 ? why : `No drive here can take a recording now. ${why}`;
}

/** The microphone a start takes: the chosen one, else the default, else the first. */
function microphoneOf(setup: RecordingAudioSetupVm, ask: Pick<RecordingAsk, "sourceId">) {
  const { sources } = setup;
  return (
    sources.find(({ id }) => id === ask.sourceId) ??
    sources.find(({ isDefault }) => isDefault) ??
    sources[0]
  );
}

/** Start's choices, and the one act that needs them. Taking it back is the stone's to offer. */
function asking(
  state: NewRecordingState,
  ask: RecordingAsk,
  setup: RecordingAudioSetupVm,
  offers: readonly Offer[],
): NonNullable<NodeCreate["asks"]> {
  const { change } = state.do;
  const into = chosenOffer(offers, ask, setup.lastProfileId);
  const { sources } = setup;
  const microphone = microphoneOf(setup, ask);
  const choices: PlaceChoice[] = [
    {
      id: "drive",
      label: "Keep it in",
      value: into?.id ?? null,
      options: offers.map(({ id, name, domain, off }) => ({
        id,
        label: name,
        drive: { domain },
        off,
      })),
      choose: (profileId) => change({ profileId }),
    },
  ];
  if (sources.length > 1) {
    choices.push({
      id: "microphone",
      label: "Microphone",
      value: microphone?.id ?? null,
      options: sources.map(({ id, name }) => ({ id, label: name })),
      choose: (sourceId) => change({ sourceId }),
    });
  }
  if (setup.systemAudio) {
    choices.push({
      id: "computer-sound",
      label: "The computer's sound too",
      value: ask.systemAudio ? "yes" : "no",
      options: [
        { id: "no", label: "No" },
        { id: "yes", label: "Yes" },
      ],
      choose: (id) => change({ systemAudio: id === "yes" }),
    });
  }
  const silent = sources.length === 0 && !ask.systemAudio ? ONLY_COMPUTER : null;
  const off = offOf(setup, offers) ?? (into === undefined ? WHERE : silent);
  // Nobody is refused: they may open the lid when somebody speaks. The stone has two lines, and
  // the drive is read below them.
  const lid = microphone?.isOff ? `${LID_TITLE}. ${lidSentence(microphone.name)}` : null;
  return {
    // Why Start is off is read on the stone, as with every act of it.
    lead: off ?? lid ?? `It goes into ${trail(into?.name ?? "", into?.folder ?? "")}.`,
    fields: [
      {
        id: "title",
        label: "Title",
        value: ask.title,
        placeholder: "May stay empty",
        change: (title) => change({ title }),
      },
    ],
    choices,
    cancel: state.do.cancel,
    close: state.do.close,
    acts: [
      {
        id: "start",
        label: lid === null ? "Start" : LID_ANYWAY_LABEL,
        icon: "mic",
        main: true,
        off,
        run: state.do.start,
      },
    ],
  };
}

/** How a bar command's drive name matched the stone's offers (`recordings::new::<drive>`). */
export type DriveMatch =
  | { kind: "found"; offer: Offer }
  | { kind: "ambiguous"; message: string }
  | { kind: "missing"; message: string }
  | { kind: "refused"; message: string };

/** Match a drive name typed in the command bar against this stone's offers (C3-REQ-03). */
export function matchDriveOffer(offers: readonly Offer[], drive: string): DriveMatch {
  const wanted = drive.trim();
  const needle = wanted.toLowerCase();
  const byName = offers.filter((offer) => offer.name.toLowerCase() === needle);
  if (byName.length === 1) {
    return byName[0].off === null
      ? { kind: "found", offer: byName[0] }
      : { kind: "refused", message: byName[0].off };
  }
  if (byName.length > 1) {
    return { kind: "ambiguous", message: `More than one drive matches “${wanted}”.` };
  }
  const byDomain = offers.filter((offer) => offer.domain.toLowerCase() === needle);
  if (byDomain.length === 1) {
    return byDomain[0].off === null
      ? { kind: "found", offer: byDomain[0] }
      : { kind: "refused", message: byDomain[0].off };
  }
  if (byDomain.length > 1) {
    return { kind: "ambiguous", message: `More than one drive matches “${wanted}”.` };
  }
  return { kind: "missing", message: `No drive “${wanted}” takes recordings here.` };
}

/** What can be started on the stone now, and what that asks. */
export function newRecording(state: NewRecordingState): NodeCreate {
  const { setup, ask, at } = state;
  const offers = offersOf(state);
  const off = offOf(setup, offers);
  const drives =
    setup === null
      ? [...new Set(at.map(({ domain }) => domain))]
      : offers.filter((offer) => offer.off === null).map((offer) => offer.name);
  return {
    act: {
      id: "new",
      label: "New recording",
      icon: "mic",
      main: true,
      off,
      run: () => state.do.ask(),
    },
    why: setup === null ? null : off,
    asks: ask === null || setup === null ? null : asking(state, ask, setup, offers),
    drives,
    open: (drive?: string | null) => state.do.ask(drive),
  };
}

const NEW_ASK: RecordingAsk = { title: "", profileId: null, sourceId: null, systemAudio: false };

/** Says what can be started while the map is on screen, and starts it. */
export function RecordingsCreate({ at }: Pick<NodeSlotProps, "at">) {
  const { setup, folders, drives } = useStore(recordingsHere);
  const [ask, setAsk] = useState<RecordingAsk | null>(null);
  // A press starts what was chosen last, though the stone was not drawn again since.
  const asked = useRef(ask);
  const put = useCallback((next: RecordingAsk | null) => {
    asked.current = next;
    setAsk(next);
  }, []);
  // A Cancel while the recording starts: it runs all the same, which is said then.
  const turn = useRef(0);
  const stone = useRef({ at, setup, folders, drives });
  stone.current = { at, setup, folders, drives };

  const act = useMemo<NewRecordingState["do"]>(
    () => ({
      ask(drive?: string | null) {
        // A microphone may have been plugged in since: asked again as the choices open.
        readRecordingSetup();
        const offers = offersOf(stone.current);
        if (drive != null && drive.trim() !== "") {
          if (stone.current.setup === null) return "Asking this device what it can record.";
          const matched = matchDriveOffer(offers, drive);
          if (matched.kind !== "found") return matched.message;
          put({ ...NEW_ASK, profileId: matched.offer.id });
          return null;
        }
        // What is offered first is kept as if chosen: what is read later never moves it to another drive.
        const last = stone.current.setup?.lastProfileId ?? null;
        const first = chosenOffer(offers, NEW_ASK, last);
        put({ ...NEW_ASK, profileId: first?.id ?? null });
        return null;
      },
      change: (part) => put(asked.current === null ? null : { ...asked.current, ...part }),
      cancel() {
        turn.current += 1;
        put(null);
      },
      close: () => put(null),
      async start() {
        asksForOne();
        turn.current += 1;
        const mine = turn.current;
        const [choice, { setup }] = [asked.current, stone.current];
        if (choice === null || setup === null) return null;
        const into = chosenOffer(offersOf(stone.current), choice, setup.lastProfileId);
        if (into === undefined) return WHERE;
        try {
          const started = await recordingAudioStart({
            profileId: into.id,
            title: choice.title.trim() || null,
            sourceId: choice.sourceId,
            systemAudio: setup.systemAudio && choice.systemAudio,
          });
          // The session before this one may have been renamed: that has nothing to say of this one.
          clearRecordingSessionMove();
          recordingsHere.setState({ started });
          if (turn.current !== mine) {
            return "The recording had already started when you cancelled, and it runs. Stop it here.";
          }
          put(null);
          return null;
        } catch (raw) {
          logFailure("places.recordings.start")(raw);
          return sentence(syncErrorMessage(raw, "keeper could not start the recording"));
        }
      },
    }),
    [put],
  );

  const create = useMemo(
    () => newRecording({ at, setup, folders, drives, ask, do: act }),
    [at, setup, folders, drives, ask, act],
  );
  useEffect(() => giveCreate(ID, create), [create]);
  useEffect(() => () => giveCreate(ID, null), []);

  // The map's Recordings went, as when the home hides them: so does the question.
  useEffect(() => {
    if (setup === null) put(null);
  }, [setup, put]);

  // Somebody looks again, or the drives came after the answer: what could not record may by now.
  const seen = useSeen(ID);
  const short = useRef(false);
  short.current =
    setup !== null &&
    (create.act.off !== null ||
      offersOf({ at, setup, folders, drives }).some(({ off }) => off !== null));
  // biome-ignore lint/correctness/useExhaustiveDependencies: other drives are a moment to ask again.
  useEffect(() => {
    if (seen && short.current) readRecordingSetup();
  }, [seen, folders, drives]);

  // The question speaks of a closed lid: no longer than it is closed.
  const isMicrophoneOff =
    ask !== null && setup !== null && microphoneOf(setup, ask)?.isOff === true;
  useEffect(() => {
    if (!isMicrophoneOff) return;
    const timer = setInterval(readRecordingSetup, LID_LOOK_MS);
    return () => clearInterval(timer);
  }, [isMicrophoneOff]);
  return null;
}
