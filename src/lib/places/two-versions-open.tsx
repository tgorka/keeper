/**
 * A file in two versions, opened by `Compare` on the stone of Sync: the one that kept its name and a conflict
 * copy, line by line, by what compares every two texts (D-95). Each is the newest content its own entry has.
 * Nothing is chosen here: the copy goes by the map's own `Delete…`, once what is wanted of it was taken.
 */
import { useEffect, useState } from "react";
import { TwoTexts, type TwoWords } from "@/components/files/outside-conflict";
import { COPY_WORDS } from "@/components/viewers/compared-words";
import { versionBy, versionTime } from "@/components/viewers/file-versions";
import { coreClient, isCoreError } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { leafViewerKind } from "@/lib/viewers/leaf-kind";
import { fileName } from "./sync-state";
import type { VersionPair } from "./version-pair";

const log = logFailure("places.sync.versions");

export const PAIR_WORDS: TwoWords = {
  compared: COPY_WORDS,
  read: { here: "Read the file", outside: "Read the copy" },
  which: { here: "The file", outside: "The copy" },
  missing: "The copy is not in this drive any more.",
};
export const PAIR_UNREACHABLE =
  "The server cannot be reached, so the two versions cannot be compared now. Each opens by itself.";
export const PAIR_NOT_READ = "keeper could not find both versions. One of them may be gone.";

interface Newest {
  drive: DomainVm;
  kept: string;
  copy: string;
}

/** The newest revision of either entry: a comparison is asked between two revisions. */
async function newestOf({ domain, kept, copy }: VersionPair): Promise<Newest> {
  const client = coreClient();
  const { domains } = await client.call("app.domains", {});
  const drive = domains.find((one) => one.domain === domain);
  if (drive === undefined) {
    throw { code: "UNAVAILABLE", reason: "not_held", message: "", retryable: true };
  }
  const target = { server: drive.server, domain };
  const newest = async (entry: string) => {
    const answer = await client.call("files.versions", { target, entry, limit: 1 });
    if (answer.newest == null) throw new Error("no version is known of an entry");
    return answer.newest;
  };
  const [first, second] = await Promise.all([newest(kept.entryId), newest(copy.entryId)]);
  return { drive, kept: first, copy: second };
}

export function TwoVersions({ pair }: { pair: VersionPair }) {
  const [read, setRead] = useState<Newest | string | null>(null);
  useEffect(() => {
    let here = true;
    newestOf(pair).then(
      (newest) => {
        if (here) setRead(newest);
      },
      (error: unknown) => {
        log(error);
        const away = isCoreError(error) && error.code === "UNAVAILABLE";
        if (here) setRead(away ? PAIR_UNREACHABLE : PAIR_NOT_READ);
      },
    );
    return () => {
      here = false;
    };
  }, [pair]);
  if (read === null || typeof read === "string") {
    return (
      <p role={read === null ? "status" : "alert"} className="p-4 text-sm">
        {read ?? "Looking for both versions…"}
      </p>
    );
  }
  const name = fileName(pair.kept.path);
  return (
    <TwoTexts
      {...read.drive}
      name={name}
      kind={leafViewerKind(name, null)}
      here={{ entryId: pair.kept.entryId, revision: read.kept }}
      outside={{ entryId: pair.copy.entryId, revision: read.copy }}
      words={PAIR_WORDS}
      head={(answer) => (
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 text-sm">
          <dt className="text-muted-foreground">The file</dt>
          <dd>
            Kept its name
            {answer && `. Changed ${versionTime(answer.from)} by ${versionBy(answer.from)}`}
          </dd>
          <dt className="text-muted-foreground">The copy</dt>
          <dd>
            {pair.from}
            {answer && `. Changed ${versionTime(answer.to)} by ${versionBy(answer.to)}`}
          </dd>
        </dl>
      )}
    />
  );
}
