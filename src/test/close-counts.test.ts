/** What a page holds that is not safe on this disk (`src/lib/close-edits.ts`): the close check and the quit question go by it. */
import { beforeEach, describe, expect, it } from "vitest";
import { editCounts } from "@/lib/close-edits";
import { resetKeptTextsForTest, setOffers } from "@/lib/kept-texts";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { keepUnsent } from "@/lib/stores/outbox";

const [ANA, BO] = [3, 4];

beforeEach(() => {
  resetKeptTextsForTest();
  setOffers({ turn: ANA, texts: [] });
});

describe("once somebody else works here", () => {
  const nothing = { files: 0, drafts: 0, kinds: [] };
  const boArrives = () => setOffers({ turn: BO, texts: [], resetEditors: true });

  it("counts nothing of a new session that the last person began", () => {
    agentSessionsStore
      .getState()
      .keepNewDraft({ agentActor: "a", database: "d", body: "half a thought" });
    expect(editCounts()).toEqual({ files: 0, drafts: 1, kinds: ["session"] });
    boArrives();
    expect(editCounts()).toEqual(nothing);
  });

  it("counts nothing of what the last person wrote in a thread", () => {
    keepUnsent("01A", "!r:h", "thread-0", "half an answer", []);
    expect(editCounts()).toEqual({ files: 0, drafts: 1, kinds: ["thread"] });
    boArrives();
    expect(editCounts()).toEqual(nothing);
  });
});
