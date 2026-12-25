/** Test only: what every trial begins and ends with: a new page several people open, and the proof at its end. */
import { existsSync, writeFileSync } from "node:fs";
import { expect } from "vitest";
import { newPageText, parsePage } from "../format";
import type { PageTemplate } from "../types";
import { Ledger, type Someone, sitDown } from "./live-page";
import { RealCore, serverWaits, until } from "./real-core";

let pages = 0;
const run = Date.now().toString(36);

export interface Trial {
  readonly entryId: string;
  readonly ledger: Ledger;
  readonly people: Someone[];
  readonly path: string;
}

/** The empty page as a file; its rows are nobody's to lose. */
export const emptyPage = (bands = 6, template: PageTemplate = "ruled"): string =>
  newPageText({ title: "Trial", template, bands });

/** A page only its first person has made, open live for everybody named. */
export async function begin(actors: readonly string[], text = emptyPage()): Promise<Trial> {
  const cores = await Promise.all(actors.map((actor) => RealCore.open(actor)));
  pages += 1;
  const path = `notes/${run}-${pages}.page.html`;
  const made = await cores[0].put({ drive: "main", path, create: true }, text);
  expect(made.outcome).toBe("accepted");
  const entryId = String(made.entry_id);
  const ledger = new Ledger();
  await Promise.all(cores.map((core) => holds(core, entryId)));
  const people = await Promise.all(cores.map((core) => sitDown(core, entryId, ledger)));
  return { entryId, ledger, people, path };
}

export async function holds(core: RealCore, entry: string): Promise<void> {
  await until(`${core.actor} has the file`, () =>
    core.file({ entry }).then(
      () => true,
      () => false,
    ),
  );
}

/** Everybody has everything and shows the same. */
export async function together(people: readonly Someone[], withinMs = 45_000): Promise<number> {
  await Promise.all(people.map((page) => page.flush()));
  try {
    return await until(
      "everybody has the same page",
      () => people.every((page) => page.sent && page.text === people[0].text),
      withinMs,
    );
  } catch (error) {
    const told = people.map(
      (page) => `${page.core.actor}: ${page.text.length} letters, ${page.told}`,
    );
    throw new Error(`${String(error)}\n${told.join("\n")}`);
  }
}

/**
 * The proof (OKR-2): all replicas, the drive's file and a device that never saw the page show one page, which holds
 * all that somebody wrote and nobody removed, once.
 */
export async function prove(trial: Trial, people = trial.people): Promise<void> {
  await told(trial, () => proveNow(trial, people), people);
}

/** Runs `run`; if it fails, or is not over in time, what everybody said is written down before it is told. */
export async function told(
  trial: Trial,
  run: () => Promise<void>,
  people = trial.people,
  withinMs = 120_000,
): Promise<void> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`not in ${withinMs} ms: the whole case`)), withinMs);
  });
  try {
    await Promise.race([run(), late]);
  } catch (error) {
    const dir = process.env.KEEPERBOOK_TRACE;
    if (dir && !existsSync(`${dir}/${trial.entryId}.json`)) {
      // At once: a run that is cut off tells its reasons nowhere else.
      const lost = people.map((page) => trial.ledger.losses(page.text).join("\n"));
      const waits = String(error).includes("not in ") ? await everybodyWaits(trial) : "";
      const why = `${String(error)}\n${lost.join("\n--\n")}\n${waits}`;
      writeFileSync(`${dir}/${trial.entryId}.txt`, why);
      const all = trial.people.flatMap(({ core }) => core.trace).sort((a, b) => a.ms - b.ms);
      writeFileSync(`${dir}/${trial.entryId}.json`, JSON.stringify(all));
    }
    throw error;
  } finally {
    clearTimeout(timer);
  }
}

/** What every page, its core and the server wait for. */
async function everybodyWaits(trial: Trial): Promise<string> {
  const each = trial.people.map(async ({ core, step, told: how }) => {
    return `== ${core.actor}, at: ${step}; the page: ${how}\n${await core.inside()}`;
  });
  return (await Promise.all([...each, serverWaits().catch(String)])).join("\n");
}

async function proveNow(trial: Trial, people: readonly Someone[]): Promise<void> {
  await together(people);
  const { text } = people[0];
  expect(trial.ledger.losses(text)).toEqual([]);
  await saved(trial, people);
  // What the save itself merged in belongs to the page too.
  await together(people);
  await fresh(trial, people[0].text);
  for (const page of people) expect(page.doc).toEqual(parsePage(page.text));
}

/** Until the drive's file is the page as everybody has it. */
export async function saved({ entryId }: Trial, [page]: readonly Someone[]): Promise<void> {
  await until("the drive's file is the page", async () => {
    // Refused where nobody has it live any more: then it is the file already, or soon.
    await page.core.call("files.live_checkpoint", { entry_id: entryId }).catch(() => {});
    return (await page.core.file({ entry: entryId })).bytes.toString("utf8") === page.text;
  });
}

/** A new device reads the drive's file: it is `text`. */
export async function fresh(trial: Trial, text: string): Promise<void> {
  const device = await RealCore.open("cid");
  try {
    await holds(device, trial.entryId);
    await until(
      "a new device reads the page as it is",
      async () => (await device.file({ entry: trial.entryId })).bytes.toString("utf8") === text,
      15_000,
    );
  } finally {
    await device.end();
  }
}
