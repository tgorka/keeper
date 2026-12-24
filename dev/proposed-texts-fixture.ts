/**
 * Texts a model proposed for the folders of the fixture's drives (D-85), for `bun run dev` and the
 * tests: twenty for `study` of `tgdrive` with its deeper folder `knots`, three for `product` of the
 * team's drive (`?river=modules`). A viewing aid; which texts belong together, their order and the
 * sentences are Rust's (`keeper_graph::proposed_texts`).
 *
 * `?texts=none` has none, `?texts=offline` reads nothing, `?texts=refused` has the server refuse one.
 */
import type { ProposedAt } from "@/lib/ipc/client";
import type { ProposedFoldersVm } from "@/lib/ipc/gen/ProposedFoldersVm";
import type { ProposedTextsVm } from "@/lib/ipc/gen/ProposedTextsVm";
import type { ProposedTextVm } from "@/lib/ipc/gen/ProposedTextVm";
import type { TextDecidedVm } from "@/lib/ipc/gen/TextDecidedVm";
import type { TextPickVm } from "@/lib/ipc/gen/TextPickVm";
import { nodeLink } from "@/lib/links/keeper-link";
import { growRiver, RIVER_DOMAIN, TEAM_DOMAIN } from "./river-fixture";

const NOW = Date.now();

/** One text for `title`: a sentence where nothing stands. */
export function textFixture(id: string, over: Partial<ProposedTextVm> = {}): ProposedTextVm {
  return {
    proposalId: `p-${id}`,
    revision: "1",
    digest: id.padEnd(64, "0"),
    link: nodeLink(RIVER_DOMAIN.domain, id),
    title: id,
    folder: false,
    path: [],
    words: [{ level: "sentence", new: `What ${id} is.`, old: null, oldByPerson: false }],
    conversation: false,
    madeAtMs: NOW - 3_600_000,
    madeFrom: [],
    held: null,
    ...over,
  };
}

const member = ({ proposalId, title }: ProposedTextVm) => ({ proposalId, title });

const PAGES: [string, string][] = [
  ["Tides of the bay", "When the water turns along the pier, and how far it goes out in spring."],
  [
    "Reading a tide table",
    "How to find the hour and the height of a tide, with one day worked out.",
  ],
  ["Neap and spring", "Why some tides are small, told with the moon and the sun."],
  [
    "The harbor's own gauge",
    "Where the gauge stands, who reads it, and what its numbers left out.",
  ],
  [
    "Currents under the bridge",
    "The three places where the water runs back, and when to pass them.",
  ],
  ["Wind over tide", "What a wind against the current does to the waves near the wall."],
  ["Exam questions", "Twelve questions of last year with short answers."],
  ["Books on the sea", "Five books, what each is good for, and where they are lent."],
  ["Ropes and what they bear", "How much a rope of each kind holds, wet and dry."],
  ["Splicing", "An eye splice in eight steps."],
  ["What the teacher said", "Notes of the first evening: what to bring and what to practise."],
  ["Practice in winter", "A plan for ten evenings indoors."],
  ["Words of the sailors", "Forty words with their meaning."],
  ["Questions still open", "What was not answered in the course."],
];

const page = ([title, says]: [string, string], at: number): ProposedTextVm =>
  textFixture(`t-${at + 1}`, {
    title,
    words: [{ level: "sentence", new: says, old: null, oldByPerson: false }],
  });

/** The twenty of `study`, in the order they land. */
export function studyTexts(): ProposedTextVm[] {
  const knots = [
    textFixture("t-bowline", {
      title: "Bowline",
      path: ["knots"],
      words: [
        {
          level: "sentence",
          new: "A loop that does not slip, tied in four moves.",
          old: "A knot.",
          oldByPerson: false,
        },
      ],
    }),
    textFixture("t-hitch", { title: "Clove hitch", path: ["knots"] }),
  ];
  const pages = PAGES.map(page);
  const talk = textFixture("t-talk", {
    title: "Talk on the pier",
    conversation: true,
    words: [
      {
        level: "sentence",
        new: "Two people plan the course on knots and agree to begin in March.",
        old: null,
        oldByPerson: false,
      },
    ],
  });
  const moved = textFixture("t-moved", {
    title: "Dates of the course",
    held: "It was changed after this text was written.",
    words: [
      {
        level: "sentence",
        new: "The evenings from January to March.",
        old: "Moved to Thursdays from February on.",
        oldByPerson: true,
      },
    ],
  });
  const folder = textFixture("t-knots", {
    title: "knots",
    folder: true,
    madeFrom: knots.map(member),
    words: [
      {
        level: "sentence",
        new: "The knots of the course, each with how it is tied.",
        old: null,
        oldByPerson: false,
      },
    ],
  });
  const own = [...knots, folder, ...pages, talk, moved];
  const study = textFixture("m-study", {
    proposalId: "p-study",
    title: "study",
    folder: true,
    madeFrom: [folder, ...pages, talk, moved].map(member),
    words: [
      {
        level: "sentence",
        new: "What two courses teach, on the tides of the bay and on knots.",
        old: "Courses and languages.",
        oldByPerson: false,
      },
      {
        level: "overview",
        new: "Two courses are here. The one on tides begins with the table and the gauge and ends with the currents under the bridge; read “Reading a tide table” first.\n\nThe one on knots stands in its own folder. What was said in the evenings and what is still open is at the end.",
        old: "Notes of two courses, on tides and on knots.",
        oldByPerson: false,
      },
    ],
  });
  return [...own, study];
}

const productTexts = (): ProposedTextVm[] => [
  textFixture("t-start", { title: "Start here" }),
  textFixture("t-review", { title: "Weekly review" }),
  textFixture("mt-product", {
    proposalId: "p-product",
    title: "product",
    folder: true,
    madeFrom: [
      { proposalId: "p-t-start", title: "Start here" },
      { proposalId: "p-t-review", title: "Weekly review" },
    ],
  }),
];

/** What Rust answers, over `folders`; `refuses` names texts the server takes no approval for. */
export function proposedTextsFake(folders: ProposedTextsVm[], refuses: readonly string[] = []) {
  let events = 0;
  const landed = new Map<string, ProposedTextVm>();
  const find = ({ domain, folder }: Pick<ProposedAt, "domain" | "folder">) =>
    folders.find((one) => one.domain === domain && one.id === folder);
  const stays = (proposalId: string, sentence: string): TextDecidedVm => ({
    proposalId,
    fate: "open",
    eventId: null,
    sentence,
  });
  return {
    folders(): ProposedFoldersVm {
      const waiting = folders.filter(({ texts }) => texts.length > 0);
      return {
        folders: waiting.map(({ server, domain, id, title, texts }) => ({
          server,
          domain,
          id,
          link: nodeLink(domain, id),
          title,
          count: texts.length,
          newest: "job-1",
          newestAtMs: Math.max(...texts.map(({ madeAtMs }) => madeAtMs)),
        })),
        elsewhere: 0,
        unread: [],
      };
    },
    texts(at: Pick<ProposedAt, "domain" | "folder">): ProposedTextsVm {
      const found = find(at);
      if (found === undefined) {
        throw { code: "internal", message: "this folder is not on the map of this device" };
      }
      return { ...found, texts: [...found.texts] };
    },
    decide(
      at: Pick<ProposedAt, "domain" | "folder">,
      picks: readonly TextPickVm[],
      approve: boolean,
    ): TextDecidedVm[] {
      const found = find(at);
      const picked = (text: ProposedTextVm) =>
        picks.some(({ proposalId }) => proposalId === text.proposalId);
      return (found?.texts ?? []).filter(picked).map((text) => {
        const { proposalId } = text;
        if (approve && text.held !== null) return stays(proposalId, text.held);
        if (approve && refuses.includes(proposalId)) {
          return stays(proposalId, "The server takes no text made from this any more.");
        }
        if (found !== undefined) found.texts = found.texts.filter((one) => one !== text);
        if (!approve) return { proposalId, fate: "refused", eventId: null, sentence: null };
        landed.set(proposalId, text);
        events += 1;
        return { proposalId, fate: "approved", eventId: `event-${events}`, sentence: null };
      });
    },
    /** What became of a text that went from the list. */
    fate(proposalId: string): TextDecidedVm | null {
      return landed.has(proposalId)
        ? { proposalId, fate: "approved", eventId: `event-of-${proposalId}`, sentence: null }
        : null;
    },
    undo(proposalId: string): TextDecidedVm {
      const text = landed.get(proposalId);
      if (text === undefined) throw { code: "internal", message: "Nothing landed for it." };
      landed.delete(proposalId);
      return { proposalId, fate: "undone", eventId: null, sentence: null };
    },
  };
}

export const studyFixture = (): ProposedTextsVm => ({
  server: RIVER_DOMAIN.server,
  domain: RIVER_DOMAIN.domain,
  id: "m-study",
  title: "study",
  texts: studyTexts(),
});
export const productFixture = (): ProposedTextsVm => ({
  server: TEAM_DOMAIN.server,
  domain: TEAM_DOMAIN.domain,
  id: "mt-product",
  title: "product",
  texts: productTexts(),
});

const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
type Payload = Record<string, unknown>;

/** The five commands over the fixture, a little slow, as a server is. */
export function proposedTextsMockHandlers(river: string | null, moved: () => void) {
  const param = new URLSearchParams(window.location.search).get("texts");
  const none = river !== "modules" || param === "none";
  const fake = proposedTextsFake(
    none ? [] : [studyFixture(), productFixture()],
    param === "refused" ? ["p-t-4"] : [],
  );
  const reached = () => {
    if (param === "offline") {
      throw { code: "internal", message: "keeper could not reach the agents server." };
    }
  };
  const at = ({ domain, folder }: Payload) => ({
    domain: String(domain),
    folder: String(folder),
  });
  return {
    proposed_text_folders: () => {
      reached();
      return fake.folders();
    },
    proposed_texts: (payload: Payload) => {
      reached();
      return fake.texts(at(payload));
    },
    proposed_texts_decide: async (payload: Payload) => {
      reached();
      const picks = payload.picks as TextPickVm[];
      const heard = payload.heard as { onmessage?: (one: TextDecidedVm) => void };
      const all: TextDecidedVm[] = [];
      // One after another, in the order they land.
      for (const { proposalId } of fake.texts(at(payload)).texts) {
        const pick = picks.filter((one) => one.proposalId === proposalId);
        for (const one of fake.decide(at(payload), pick, payload.approve === true)) {
          await wait(80);
          heard.onmessage?.(one);
          all.push(one);
        }
      }
      if (payload.folder === "m-study" && payload.approve === true) {
        const [sentence, overview] = studyTexts().reverse()[0].words;
        growRiver.say("m-study", {
          description: sentence.new ?? undefined,
          overview: overview.new ?? undefined,
          model: {},
        });
        moved();
      }
      return all;
    },
    proposed_text_fate: (payload: Payload) => fake.fate(String(payload.proposalId)),
    proposed_text_undo: async (payload: Payload) => {
      await wait(200);
      return fake.undo(String(payload.proposalId));
    },
  };
}
