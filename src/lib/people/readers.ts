/**
 * What is written into a session's README, everyone with its drive reads, agents too. So before a room
 * or a person is added the person is told who that is and says yes (D-53), as before the companion keeps
 * a conversation there (CO/AD-13). keeper remembers a yes for the drive and exactly those readers: with
 * anyone else it asks again. Who they are, and the yes, are Rust's to know (`drive_readers`), of the
 * account this device is paired with alone; here nothing of them is kept but the question on screen.
 */
import { createStore } from "zustand/vanilla";
import type { DomainVm } from "@/lib/core/gen/operations";
import type { CompanionReaderVm } from "@/lib/ipc/gen/CompanionReaderVm";
import type { SessionLinkKey } from "@/lib/ipc/gen/SessionLinkKey";
import { driveReaders, driveReadersAgree } from "@/lib/ipc/messenger/drive-readers";
import { accountsStore } from "@/lib/stores/accounts";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { logCode } from "./people";

/** What would be written, and where. */
export interface Written {
  /** The drive's name in its domain. */
  drive: string;
  /** What the session is called. */
  session: string;
  key: SessionLinkKey;
  entry: string;
}

/** The question on screen. */
export interface ReadersQuestion extends Written {
  domain: string;
  /** Who reads the drive, or `null` when that could not be read. */
  readers: readonly CompanionReaderVm[] | null;
  /** They changed after the person had said yes to others. */
  moved: boolean;
  answer(yes: boolean): void;
}

export const readersStore = createStore<{ question: ReadersQuestion | null }>()(() => ({
  question: null,
}));

let hosts = 0;
/** Whoever shows the question says so while it can: without one nobody is asked, and nothing written. */
export function hostReaders(): () => void {
  hosts += 1;
  return () => {
    hosts -= 1;
    if (hosts === 0) readersStore.getState().question?.answer(false);
  };
}

let era = 0;
/** Whose drive it is may be another's now: no name stays on screen or comes there, and nothing is written. */
const takeBack = () => {
  era += 1;
  readersStore.getState().question?.answer(false);
};
shellRegistryStore.subscribe(takeBack);
accountsStore.subscribe((now, before) => {
  if (now.accounts !== before.accounts) takeBack();
});

const NOBODY_TO_ASK =
  "keeper could not ask you about who can read this drive, so nothing was written.";

function asked(question: Omit<ReadersQuestion, "answer">): Promise<boolean> {
  if (hosts === 0) return Promise.reject(new Error(NOBODY_TO_ASK));
  return new Promise((resolve) => {
    const answer = (yes: boolean) => {
      readersStore.setState({ question: null });
      resolve(yes);
    };
    readersStore.setState({ question: { ...question, answer } });
  });
}

/** Whether the person lets `what` be written into a drive of `target`, knowing who reads it there. */
export async function mayBeRead(target: DomainVm, what: Written): Promise<boolean> {
  const { server, domain } = target;
  const at = { server, domain, drive: what.drive };
  const asOf = era;
  for (let moved = false; ; moved = true) {
    const { readers, agreed } = await driveReaders(at).catch((raw: unknown) => {
      logCode("sessions.readers")(raw);
      return { readers: null, agreed: false };
    });
    if (era !== asOf) return false;
    if (agreed) return true;
    if (!(await asked({ ...what, domain, readers, moved }))) return false;
    // Nobody was named, so there is nobody to remember: it is asked each time.
    if (readers === null) return true;
    if (
      await driveReadersAgree(
        at,
        readers.map(({ id }) => id),
      )
    ) {
      return true;
    }
  }
}
