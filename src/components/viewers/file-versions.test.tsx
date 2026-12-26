/**
 * A file's versions (graph-modules E09 S1) against a stand-in for `files.versions`, `files.compare` and
 * `files.restore`: the pages, what a row says, what is said when there is no list, two versions
 * compared as lines or as facts, and one put back.
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { CompareAnswer, FileVersion } from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import {
  COMPARE_UNREACHABLE,
  comparedSentence,
  type FileVersionsProps,
  lineEndsSentence,
  NOT_TEXT_SENTENCE,
  RESTORE_CHANGED_SENTENCE,
  RESTORE_FORBIDDEN_SENTENCE,
  RESTORE_GONE_SENTENCE,
  RESTORE_UNANSWERED,
  RESTORE_UNREACHABLE,
  RESTORE_UNSENT_SENTENCE,
  RESTORED_SENTENCE,
  removedSentence,
  TOO_LARGE_SENTENCE,
  VERSION_BACK_LABEL,
  VERSION_COMPARE_NOW_LABEL,
  VERSION_NOW_LABEL,
  VERSION_RESTORE_CONFIRM,
  VERSION_RESTORE_LABEL,
  VERSIONS_CLOSE_LABEL,
  VERSIONS_FORBIDDEN,
  VERSIONS_LABEL,
  VERSIONS_MORE_LABEL,
  VERSIONS_NAMED_LABEL,
  VERSIONS_OUTSIDE_LABEL,
  VERSIONS_UNREACHABLE,
  versionBy,
  versionTime,
} from "./file-versions";
import { HTML_PANE_TESTID } from "./raw-rendered-view";
import { VERSION_UNREADABLE } from "./version-body";
import {
  stillNamed,
  VERSION_NAME_CHANGE,
  VERSION_NAME_GIVE,
  VERSION_NAME_LABEL,
  VERSION_NAME_TAKE,
  VERSION_NAME_TAKE_CONFIRM,
  VERSION_UNNAMED_NOW,
  VERSION_UNNAMED_OLD,
} from "./version-name";
import { WithVersions } from "./with-versions";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
}));

const TARGET = { server: "https://hq.example", domain: "tgdrive" };
const DAY = 86_400_000;
const FILE = "The file itself";

function version(revision: number, more: Partial<FileVersion> = {}): FileVersion {
  return {
    revision: String(revision),
    event_id: `ev-${revision}`,
    at_ms: Date.UTC(2026, 0, 1, 12) + revision * DAY,
    by: "ana",
    origin: "human",
    change: revision === 1 ? "created" : "changed",
    size: 1_000 + revision,
    content_id: `sha256:${String(revision).padStart(64, "0")}`,
    ...more,
  };
}

const failure = (code: string, reason: string, message = reason) => ({
  code,
  reason,
  message,
  retryable: code === "UNAVAILABLE",
});

let held: FileVersion[];
/** Whether the drive's profile knows names for versions. */
let canName: boolean;
let calls: { operation: string; input: Record<string, unknown> }[];
/** What stands in for one operation's answer: a value, or a thrown refusal. */
let stands: Record<string, (input: Record<string, unknown>) => unknown>;

const client = {
  async call(operation: string, input: Record<string, unknown>) {
    calls.push({ operation, input });
    const stand = stands[operation];
    if (stand !== undefined) return stand(input);
    if (operation === "app.domains") return { domains: [TARGET] };
    if (operation === "files.versions") {
      const end =
        input.before === undefined
          ? held.length
          : held.findIndex((one) => one.revision === input.before);
      const start = Math.max(0, end - Number(input.limit));
      return {
        entry: { id: "e-1" },
        versions: held.slice(start, end).reverse(),
        next: start === 0 ? null : held[start].revision,
        newest: held[held.length - 1]?.revision ?? null,
        can_name: canName,
        ...(input.named === true
          ? { versions: held.filter((one) => one.names !== undefined).reverse(), next: null }
          : {}),
      };
    }
    throw failure("NOT_FOUND", "unknown_operation");
  },
  watch: () => ({ started: Promise.resolve(), stop() {} }),
  describe: () => Promise.reject(new Error("not in this test")),
};

function open(props: Partial<FileVersionsProps> = {}) {
  return render(
    <WithVersions
      versions={{
        file: { ...TARGET, at: { entry: "e-1" }, name: "plan.md", kind: "file" },
        canRestore: true,
        ...props,
      }}
    >
      <p>{FILE}</p>
    </WithVersions>,
  );
}

const list = () => screen.findByRole("region", { name: VERSIONS_LABEL });
const rows = async () => within(await list()).findAllByRole("listitem");
const row = (one: FileVersion) =>
  screen.findByRole("button", { name: (name) => name.startsWith(versionTime(one)) });
const tick = async (one: FileVersion) =>
  fireEvent.click(
    await screen.findByRole("checkbox", { name: `Compare the version of ${versionTime(one)}` }),
  );
const fileIsShown = () =>
  waitFor(() => expect(screen.getByText(FILE).closest(".hidden")).toBeNull());
const asked = (operation: string) => calls.filter((call) => call.operation === operation);

beforeEach(() => {
  held = [1, 2, 3].map((n) => version(n));
  canName = true;
  calls = [];
  stands = {};
  resetCoreClientForTest(client as unknown as CoreClient);
  vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
  vi.mocked(filesReadonlyText).mockReset().mockResolvedValue({ text: "# Old", truncated: false });
});

afterEach(() => resetCoreClientForTest());

describe("the list (E09-REQ-01)", () => {
  it("shows fifty, the newest first, and more on asking", async () => {
    held = Array.from({ length: 118 }, (_, n) => version(n + 1));
    held[117] = version(118, { change: "reversed" });
    open();
    expect(await rows()).toHaveLength(50);
    const [first] = await rows();
    expect(first).toHaveTextContent(versionTime(held[117]));
    expect(first).toHaveTextContent(VERSION_NOW_LABEL);
    expect(first).toHaveTextContent("A change taken back · ana · 1.1 kB");
    fireEvent.click(screen.getByRole("button", { name: VERSIONS_MORE_LABEL }));
    await waitFor(async () => expect(await rows()).toHaveLength(100));
    fireEvent.click(screen.getByRole("button", { name: VERSIONS_MORE_LABEL }));
    await waitFor(async () => expect(await rows()).toHaveLength(118));
    expect(screen.queryByRole("button", { name: VERSIONS_MORE_LABEL })).toBeNull();
    expect((await rows()).pop()).toHaveTextContent("Created");
    expect(asked("files.versions").map(({ input }) => input.before)).toEqual([
      undefined,
      "69",
      "19",
    ]);
    await fileIsShown();
  });

  it("says who made a version, and who approved it", () => {
    expect(versionBy(version(1))).toBe("ana");
    expect(versionBy(version(1, { by: "harbor-bot", origin: "agent" }))).toBe("harbor-bot (agent)");
    expect(versionBy(version(1, { by: "sync", origin: "tool", approved_by: "ana" }))).toBe(
      "sync (tool), approved by ana",
    );
    expect(versionBy(version(1, { by: "someone", origin: null }))).toBe("someone");
  });

  it("asks for the server where the host does not know it, and names the file by its path", async () => {
    open({
      file: {
        domain: TARGET.domain,
        at: { drive: "notes", path: "Docs/plan.md" },
        name: "plan.md",
        kind: "file",
      },
    });
    await rows();
    expect(asked("files.versions")[0].input).toEqual({
      target: TARGET,
      drive: "notes",
      path: "Docs/plan.md",
      limit: 50,
    });
  });

  it("shows a save made beside it", async () => {
    const versions = (saves: number) => ({
      file: { ...TARGET, at: { entry: "e-1" }, name: "plan.md", kind: "file" as const },
      canRestore: true,
      saves,
    });
    const { rerender } = render(<WithVersions versions={versions(0)}>{FILE}</WithVersions>);
    expect(await rows()).toHaveLength(3);
    held.push(version(4));
    rerender(<WithVersions versions={versions(1)}>{FILE}</WithVersions>);
    await waitFor(async () => expect(await rows()).toHaveLength(4));
  });
});

describe("no list (E09-REQ-02)", () => {
  it.each([
    ["UNAVAILABLE", "offline", VERSIONS_UNREACHABLE],
    ["REFUSED", "forbidden", VERSIONS_FORBIDDEN],
  ])("says so in one sentence and leaves the file: %s", async (code, reason, sentence) => {
    stands["files.versions"] = () => {
      throw failure(code, reason, `${reason}: raw words`);
    };
    open();
    const said = await screen.findByRole("alert");
    expect(within(said).getByText(sentence)).toBeInTheDocument();
    expect(screen.queryByText(/raw words/)).toBeNull();
    await fileIsShown();
    delete stands["files.versions"];
    fireEvent.click(within(said).getByRole("button", { name: "Try again" }));
    expect(await rows()).toHaveLength(3);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("keeps what it has when an older page does not come", async () => {
    held = Array.from({ length: 60 }, (_, n) => version(n + 1));
    open();
    await rows();
    stands["files.versions"] = () => {
      throw failure("UNAVAILABLE", "offline");
    };
    fireEvent.click(screen.getByRole("button", { name: VERSIONS_MORE_LABEL }));
    await screen.findByRole("alert");
    expect(await rows()).toHaveLength(50);
    delete stands["files.versions"];
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(async () => expect(await rows()).toHaveLength(60));
  });
});

describe("an older version (E09-REQ-03)", () => {
  it("is fetched by its revision, read by its content, and stands in the file's place", async () => {
    open();
    fireEvent.click(await row(held[0]));
    const shown = await screen.findByRole("region", {
      name: `The version of ${versionTime(held[0])}`,
    });
    expect(within(shown).getByText("An older version, read only")).toBeInTheDocument();
    await waitFor(() =>
      expect(filesReadonlyText).toHaveBeenCalledWith("tgdrive", "e-1", held[0].content_id),
    );
    expect(filesReadonlyGet).toHaveBeenCalledWith("tgdrive", "e-1", "1");
    expect(within(shown).queryByRole("button", { name: /save/i })).toBeNull();
    expect(screen.getByText(FILE).closest(".hidden")).not.toBeNull();
    fireEvent.click(within(shown).getByRole("button", { name: VERSION_BACK_LABEL }));
    await fileIsShown();
  });

  it("that did not come says so, and is asked for again", async () => {
    vi.mocked(filesReadonlyGet).mockRejectedValueOnce({ message: "offline: raw words" });
    open();
    fireEvent.click(await row(held[1]));
    expect(await screen.findByText(VERSION_UNREADABLE)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(filesReadonlyText).toHaveBeenCalled());
  });

  it("the newest is the file itself, and Escape leads back a step at a time", async () => {
    const onClose = vi.fn();
    open({ onClose });
    fireEvent.click(await row(held[1]));
    const shown = await screen.findByRole("region", {
      name: `The version of ${versionTime(held[1])}`,
    });
    fireEvent.keyDown(shown, { key: "Escape" });
    await fileIsShown();
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(await row(held[1]));
    fireEvent.click(await row(held[2]));
    await fileIsShown();
    fireEvent.keyDown(await list(), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: VERSIONS_CLOSE_LABEL }));
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("closed, the list gives the focus back to where it was opened from", async () => {
    function Host() {
      const [on, setOn] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOn(true)}>
            Open
          </button>
          <WithVersions
            versions={
              on
                ? {
                    file: { ...TARGET, at: { entry: "e-1" }, name: "plan.md", kind: "file" },
                    canRestore: true,
                    onClose: () => setOn(false),
                  }
                : null
            }
          >
            {FILE}
          </WithVersions>
        </>
      );
    }
    render(<Host />);
    const button = screen.getByRole("button", { name: "Open" });
    button.focus();
    fireEvent.click(button);
    expect(await list()).toHaveFocus();
    stands["files.compare"] = () => ({ from: held[0], to: held[2], not_compared: "not_text" });
    fireEvent.click(await row(held[0]));
    const now = await screen.findByRole("button", { name: VERSION_COMPARE_NOW_LABEL });
    now.focus();
    fireEvent.click(now);
    expect(await list()).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: VERSIONS_CLOSE_LABEL }));
    await waitFor(() => expect(button).toHaveFocus());
  });

  it("does not follow a link of its page", async () => {
    vi.mocked(filesReadonlyText).mockResolvedValue({
      text: '<a href="https://x.example/">away</a>',
      truncated: false,
    });
    open({ file: { ...TARGET, at: { entry: "e-1" }, name: "page.html", kind: "file" } });
    fireEvent.click(await row(held[0]));
    const link = await waitFor(() => {
      const page = document.querySelector(`[data-testid="${HTML_PANE_TESTID}"]`);
      const found = page?.shadowRoot?.querySelector("a");
      expect(found).toBeInstanceOf(HTMLAnchorElement);
      return found as HTMLAnchorElement;
    });
    const click = new MouseEvent("click", { bubbles: true, cancelable: true, composed: true });
    link.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(true);
  });
});

describe("two versions (E09-REQ-04, E09-REQ-05)", () => {
  const ends = { lines: "lf", last: true } as const;
  const text = {
    added: 1,
    removed: 1,
    cut: false,
    from_ends: ends,
    to_ends: { lines: "crlf", last: true } as const,
    parts: [
      {
        from_line: 4,
        to_line: 5,
        lines: [
          { change: "same", text: "milk" },
          { change: "removed", text: "eggs" },
          { change: "added", text: "bread" },
          { change: "same", text: "tea" },
        ],
      },
    ],
  } satisfies CompareAnswer["text"];

  it("of a text show the lines that differ and name the line ends", async () => {
    stands["files.compare"] = () => ({ from: held[0], to: held[2], text });
    open();
    await tick(held[2]);
    await tick(held[0]);
    const shown = await screen.findByRole("region", { name: "Two versions compared" });
    await within(shown).findByText("1 line added, 1 line removed.");
    expect(asked("files.compare")[0].input).toMatchObject({ from: "1", to: "3" });
    expect(within(shown).getByText(/The line ends changed from LF/)).toBeInTheDocument();
    const lines = [...shown.querySelectorAll("[data-change]")];
    expect(lines.map((line) => line.textContent)).toEqual([
      "5 milk",
      "5−Removed: eggs",
      "6+Added: bread",
      "7 tea",
    ]);
    // A third one ticked takes the place of the first.
    await tick(held[1]);
    await waitFor(() => expect(asked("files.compare")).toHaveLength(2));
    expect(asked("files.compare")[1].input).toMatchObject({ from: "1", to: "2" });
    // One of them let go: the file is back.
    await tick(held[1]);
    await fileIsShown();
  });

  it.each([
    ["not_text", NOT_TEXT_SENTENCE],
    ["too_large", TOO_LARGE_SENTENCE],
  ] as const)("of a file that is %s show two columns of facts", async (why, sentence) => {
    const [from, , to] = held;
    stands["files.compare"] = () => ({ from, to, not_compared: why });
    open({ file: { ...TARGET, at: { entry: "e-1" }, name: "clip.mp4", kind: "video" } });
    fireEvent.click(await row(from));
    fireEvent.click(await screen.findByRole("button", { name: VERSION_COMPARE_NOW_LABEL }));
    expect(await screen.findByText(sentence)).toBeInTheDocument();
    const table = screen.getByRole("table");
    expect(within(table).getByRole("columnheader", { name: "Older" })).toBeInTheDocument();
    expect(within(table).getByRole("row", { name: /^Time/ })).toHaveTextContent(
      `Time${versionTime(from)}${versionTime(to)}`,
    );
    expect(within(table).getByRole("row", { name: /^By/ })).toHaveTextContent("Byanaana");
    expect(within(table).getByRole("row", { name: /^Size/ })).toHaveTextContent("Size1.0 kB1.0 kB");
    expect(screen.getByText("They hold different bytes.")).toBeInTheDocument();
  });

  it("that cannot be compared now say so", async () => {
    stands["files.compare"] = () => {
      throw failure("UNAVAILABLE", "offline");
    };
    open();
    await tick(held[0]);
    await tick(held[1]);
    expect(await screen.findByText(COMPARE_UNREACHABLE)).toBeInTheDocument();
  });

  it("say what differs beside the lines", () => {
    const nothing = { ...text, added: 0, removed: 0, parts: [] };
    expect(comparedSentence(nothing)).toBe("No line differs.");
    expect(comparedSentence({ ...nothing, added: 2 })).toBe("2 lines added, 0 lines removed.");
    expect(lineEndsSentence({ ...nothing, to_ends: ends })).toBeNull();
    expect(lineEndsSentence({ ...nothing, to_ends: { lines: "lf", last: false } })).toBe(
      "The last line has no line end any more.",
    );
  });
});

describe("a version put back (E09-REQ-06)", () => {
  const restoreFirst = async () => {
    fireEvent.click(await row(held[0]));
    fireEvent.click(await screen.findByRole("button", { name: VERSION_RESTORE_LABEL }));
    expect(asked("files.restore")).toHaveLength(0);
    fireEvent.click(await screen.findByRole("button", { name: VERSION_RESTORE_CONFIRM }));
  };

  it("takes a second press, and is the newest of the list then", async () => {
    const onAnother = vi.fn();
    stands["files.restore"] = () => {
      held = [...held, version(4, { change: "restored", content_id: held[0].content_id })];
      return { outcome: "restored" };
    };
    open({ onAnother });
    await restoreFirst();
    expect(await screen.findByText(RESTORED_SENTENCE)).toBeInTheDocument();
    expect(asked("files.restore")[0].input).toEqual({
      target: TARGET,
      entry: "e-1",
      revision: "1",
      over: "3",
    });
    await waitFor(async () => expect(await rows()).toHaveLength(4));
    expect((await rows())[0]).toHaveTextContent("Restored");
    expect(onAnother.mock.calls).toEqual([[true]]);
    await fileIsShown();
    // What the file holds now is nothing to restore.
    fireEvent.click(await row(held[0]));
    expect(await screen.findByRole("button", { name: VERSION_RESTORE_LABEL })).toBeDisabled();
  });

  it("is refused when the file changed meanwhile, and the new row is shown", async () => {
    const onAnother = vi.fn();
    stands["files.restore"] = () => {
      held = [...held, version(4, { by: "bea" })];
      return { outcome: "changed" };
    };
    open({ onAnother });
    await restoreFirst();
    expect(await screen.findByText(RESTORE_CHANGED_SENTENCE)).toBeInTheDocument();
    await waitFor(async () => expect((await rows())[0]).toHaveTextContent("bea"));
    expect(onAnother.mock.calls).toEqual([[false]]);
  });

  it("is asked over the newest version that was shown, whatever an older page knows", async () => {
    held = Array.from({ length: 60 }, (_, n) => version(n + 1));
    open();
    await rows();
    held.push(version(61, { by: "bea" }));
    fireEvent.click(screen.getByRole("button", { name: VERSIONS_MORE_LABEL }));
    await waitFor(async () => expect(await rows()).toHaveLength(60));
    stands["files.restore"] = () => ({ outcome: "changed" });
    await restoreFirst();
    await screen.findByText(RESTORE_CHANGED_SENTENCE);
    expect(asked("files.restore")[0].input).toMatchObject({ revision: "1", over: "60" });
    await waitFor(async () => expect((await rows())[0]).toHaveTextContent("bea"));
  });

  it("reads the list from its beginning when that did not come after it", async () => {
    held = Array.from({ length: 60 }, (_, n) => version(n + 1));
    open();
    fireEvent.click(await row(held[20]));
    stands["files.restore"] = () => {
      stands["files.versions"] = () => {
        throw failure("UNAVAILABLE", "offline");
      };
      return { outcome: "restored" };
    };
    fireEvent.click(await screen.findByRole("button", { name: VERSION_RESTORE_LABEL }));
    fireEvent.click(await screen.findByRole("button", { name: VERSION_RESTORE_CONFIRM }));
    await screen.findByRole("alert");
    delete stands["files.versions"];
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(asked("files.versions").pop()?.input.before).toBeUndefined();
    expect(await rows()).toHaveLength(50);
  });

  it.each([
    [() => ({ outcome: "unsent" }), RESTORE_UNSENT_SENTENCE],
    [
      () => {
        throw failure("UNAVAILABLE", "offline", "offline: raw words");
      },
      RESTORE_UNREACHABLE,
    ],
    [
      () => {
        throw failure("UNAVAILABLE", "unanswered", "sent; no receipt yet");
      },
      RESTORE_UNANSWERED,
    ],
    [
      () => {
        throw failure("REFUSED", "content_absent", "refused: ContentAbsent");
      },
      RESTORE_GONE_SENTENCE,
    ],
    [
      () => {
        throw failure("REFUSED", "forbidden", "refused: Forbidden");
      },
      RESTORE_FORBIDDEN_SENTENCE,
    ],
    [
      () => {
        throw failure("REFUSED", "marked", "This note was written in keeper.");
      },
      "This note was written in keeper.",
    ],
  ])("that did not go through says why", async (answer, sentence) => {
    stands["files.restore"] = answer;
    open();
    await restoreFirst();
    expect(await screen.findByText(sentence)).toBeInTheDocument();
    await fileIsShown();
  });

  it("takes no name where nothing may be named, though its drive has names", async () => {
    canName = true;
    const { unmount } = open();
    expect(await screen.findAllByRole("button", { name: /^Name / })).not.toHaveLength(0);
    unmount();
    open({ canName: false });
    await rows();
    expect(screen.queryByRole("button", { name: /^Name / })).toBeNull();
  });

  it("is not offered where the file cannot be saved, nor over unsaved text", async () => {
    const { unmount } = open({ canRestore: false });
    fireEvent.click(await row(held[0]));
    await screen.findByRole("button", { name: VERSION_BACK_LABEL });
    expect(screen.queryByRole("button", { name: VERSION_RESTORE_LABEL })).toBeNull();
    unmount();
    open({ restoreOff: "Save your changes first." });
    fireEvent.click(await row(held[0]));
    expect(await screen.findByRole("button", { name: VERSION_RESTORE_LABEL })).toBeDisabled();
    expect(screen.getByText("Save your changes first.")).toBeInTheDocument();
  });
});

describe("a version whose content was removed (E09-REQ-16, E09-REQ-17)", () => {
  const GONE = Date.UTC(2027, 2, 3, 12);
  const day = new Date(GONE).toLocaleDateString(undefined, { dateStyle: "medium" });

  it("says so with its date, keeps who, when and how large, and has nothing to press", async () => {
    held[0] = version(1, {
      removed_at_ms: GONE,
      names: [{ revision: "1", name: "sent" }],
    });
    open();
    const last = (await rows()).pop() as HTMLElement;
    expect(last).toHaveTextContent(`Content removed on ${day}`);
    expect(last).toHaveTextContent(versionTime(held[0]));
    expect(last).toHaveTextContent("Created · ana · 1.0 kB");
    expect(last).toHaveTextContent("sent");
    expect(within(last).queryByRole("button")).toBeNull();
    expect(within(last).queryByRole("checkbox")).toBeNull();
    // The two that are there are read and compared as ever.
    expect(screen.getAllByRole("checkbox")).toHaveLength(2);
    fireEvent.click(await row(held[1]));
    expect(await screen.findByRole("button", { name: VERSION_RESTORE_LABEL })).toBeInTheDocument();
  });

  it("leaves one version alone with nothing to compare it with", async () => {
    held = [version(1, { removed_at_ms: GONE }), version(2)];
    open();
    expect(await rows()).toHaveLength(2);
    expect(screen.queryByRole("checkbox")).toBeNull();
  });

  it("wanted back by a window that did not know yet: the sentence with the date, and the row then", async () => {
    open();
    fireEvent.click(await row(held[0]));
    stands["files.restore"] = () => {
      held[0] = version(1, { removed_at_ms: GONE });
      return { outcome: "removed", removed_at_ms: GONE };
    };
    fireEvent.click(await screen.findByRole("button", { name: VERSION_RESTORE_LABEL }));
    fireEvent.click(screen.getByRole("button", { name: VERSION_RESTORE_CONFIRM }));
    expect(await screen.findByText(removedSentence(GONE))).toHaveTextContent(`removed on ${day}`);
    await waitFor(async () =>
      expect((await rows()).pop()).toHaveTextContent(`Content removed on ${day}`),
    );
    expect(asked("files.restore")).toHaveLength(1);
    await fileIsShown();
  });
});

describe("the name of a version (E09-REQ-18, E09-REQ-19)", () => {
  const sent = (revision = "2") => [{ revision, name: "sent" }];
  const nameButton = (one: FileVersion) =>
    screen.findByRole("button", {
      name: (name) => /^(Name|Change the name)/.test(name) && name.endsWith(versionTime(one)),
    });
  const field = () => screen.findByRole("textbox", { name: VERSION_NAME_LABEL });
  /** Rust's part: the name on the version, or why not. */
  const names = (input: Record<string, unknown>) => {
    const edit = input.edit as { revision: string; name?: string };
    held = held.map((one) =>
      one.revision !== edit.revision
        ? one
        : {
            ...one,
            names: edit.name === undefined ? undefined : [{ revision: "2", name: edit.name }],
          },
    );
    return { ok: true, kept: true, sentence: "Saved.", note: edit.name ? null : "It may go." };
  };

  it("is given in its row, and the list says it", async () => {
    stands["graph.edit_version"] = names;
    open();
    fireEvent.click(await nameButton(held[1]));
    expect(await field()).toHaveFocus();
    const give = screen.getByRole("button", { name: VERSION_NAME_GIVE });
    expect(give).toBeDisabled();
    fireEvent.change(await field(), { target: { value: " sent " } });
    fireEvent.click(give);
    await waitFor(async () => expect(await row(held[1])).toHaveTextContent("sent"));
    expect(asked("graph.edit_version")[0].input).toEqual({
      target: TARGET,
      edit: { kind: "name", entry_id: "e-1", revision: "2", name: " sent " },
    });
    expect(screen.queryByRole("textbox", { name: VERSION_NAME_LABEL })).toBeNull();
    expect(screen.getByText("Named “sent”.")).toBeInTheDocument();
    await fileIsShown();
  });

  it("keeps what was typed where it is refused, and reads the list again", async () => {
    const why = "Another version of this file has the name “sent” already.";
    stands["graph.edit_version"] = () => ({ ok: false, kept: false, sentence: why });
    held[2] = version(3, { names: sent("3") });
    open();
    fireEvent.click(await nameButton(held[1]));
    fireEvent.change(await field(), { target: { value: "Sent" } });
    fireEvent.click(screen.getByRole("button", { name: VERSION_NAME_GIVE }));
    expect(await screen.findByRole("alert")).toHaveTextContent(why);
    expect(await field()).toHaveValue("Sent");
    await waitFor(() => expect(asked("files.versions")).toHaveLength(2));
    // Another device was quicker: what it did is in the list, and the same press gives this one.
    stands["graph.edit_version"] = names;
    fireEvent.click(screen.getByRole("button", { name: VERSION_NAME_GIVE }));
    await waitFor(async () => expect(await row(held[1])).toHaveTextContent("Sent"));
  });

  it("is taken away by a second press, after it is said what that means", async () => {
    stands["graph.edit_version"] = names;
    held[1] = version(2, { names: sent() });
    open();
    fireEvent.click(await nameButton(held[1]));
    expect(await field()).toHaveValue("sent");
    expect(screen.queryByText(VERSION_UNNAMED_OLD)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: VERSION_NAME_TAKE }));
    expect(screen.getByText(VERSION_UNNAMED_OLD)).toBeInTheDocument();
    expect(asked("graph.edit_version")).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: VERSION_NAME_TAKE_CONFIRM }));
    expect(await screen.findByText("It may go.")).toBeInTheDocument();
    expect(asked("graph.edit_version")[0].input.edit).toEqual({
      kind: "name",
      entry_id: "e-1",
      revision: "2",
    });
    await waitFor(async () => expect(await row(held[1])).not.toHaveTextContent("sent"));
  });

  it("says of the version the file holds now that it goes only once another came", async () => {
    held[2] = version(3, { names: sent("3") });
    open();
    fireEvent.click(await nameButton(held[2]));
    fireEvent.click(await screen.findByRole("button", { name: VERSION_NAME_TAKE }));
    expect(screen.getByText(VERSION_UNNAMED_NOW)).toBeInTheDocument();
  });

  it("changes the one that stands at another revision of the version, and each by itself", async () => {
    stands["graph.edit_version"] = names;
    held[1] = version(2, { names: [...sent("5"), { revision: "2", name: "first" }] });
    open();
    expect(await row(held[1])).toHaveTextContent("sent, first");
    fireEvent.click(await nameButton(held[1]));
    const [one] = await screen.findAllByRole("textbox", { name: VERSION_NAME_LABEL });
    fireEvent.change(one, { target: { value: "sent to Ana" } });
    fireEvent.click(screen.getAllByRole("button", { name: VERSION_NAME_CHANGE })[0]);
    await waitFor(() => expect(asked("graph.edit_version")).toHaveLength(1));
    expect(asked("graph.edit_version")[0].input.edit).toMatchObject({
      revision: "5",
      name: "sent to Ana",
    });
  });

  it("finds a version by its name and compares it by that", async () => {
    held = Array.from({ length: 70 }, (_, n) => version(n + 1));
    held[1] = version(2, { names: sent() });
    stands["files.compare"] = (): CompareAnswer =>
      ({ from: held[1], to: held[69], not_compared: "not_text" }) as unknown as CompareAnswer;
    open();
    expect(await rows()).toHaveLength(50);
    fireEvent.click(screen.getByRole("button", { name: VERSIONS_NAMED_LABEL }));
    await waitFor(async () => expect(await rows()).toHaveLength(1));
    fireEvent.click(await row(held[1]));
    expect(
      await screen.findByRole("heading", { name: `sent · ${versionTime(held[1])}` }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: VERSION_COMPARE_NOW_LABEL }));
    expect(
      await screen.findByRole("heading", {
        name: `sent · ${versionTime(held[1])} → ${versionTime(held[69])}`,
      }),
    ).toBeInTheDocument();
    expect(asked("files.compare")[0].input).toMatchObject({ from: "2", to: "70" });
    expect(screen.getByRole("rowheader", { name: "Name" })).toBeInTheDocument();
  });

  it("keeps a version from further down in sight, with why it was refused, and the focus", async () => {
    held = Array.from({ length: 118 }, (_, n) => version(n + 1));
    stands["graph.edit_version"] = () => ({ ok: false, kept: false, sentence: "In use." });
    open();
    await rows();
    fireEvent.click(screen.getByRole("button", { name: VERSIONS_MORE_LABEL }));
    await waitFor(async () => expect(await rows()).toHaveLength(100));
    fireEvent.click(await nameButton(held[40]));
    fireEvent.change(await field(), { target: { value: "Sent" } });
    fireEvent.click(screen.getByRole("button", { name: VERSION_NAME_GIVE }));
    expect(await screen.findByRole("alert")).toHaveTextContent("In use.");
    await waitFor(() => expect(asked("files.versions")).toHaveLength(3));
    await waitFor(async () => expect(await list()).toHaveAttribute("aria-busy", "false"));
    expect(await rows()).toHaveLength(100);
    expect(await field()).toHaveValue("Sent");
    expect(await field()).toHaveFocus();
  });

  it("does not close the form of another version when its answer comes", async () => {
    let answer: (value: unknown) => void = () => {};
    stands["graph.edit_version"] = () =>
      new Promise((resolve) => {
        answer = resolve;
      });
    open();
    fireEvent.click(await nameButton(held[1]));
    fireEvent.change(await field(), { target: { value: "sent" } });
    fireEvent.click(screen.getByRole("button", { name: VERSION_NAME_GIVE }));
    await waitFor(() => expect(asked("graph.edit_version")).toHaveLength(1));
    fireEvent.click(await nameButton(held[0]));
    fireEvent.change(await field(), { target: { value: "first" } });
    answer({ ok: false, kept: false, sentence: "In use." });
    // The form it was asked in is gone, so it is said over the list.
    expect(await screen.findByText("In use.")).toBeInTheDocument();
    expect(await field()).toHaveValue("first");
  });

  it("says that a version stays while it has another name", async () => {
    stands["graph.edit_version"] = names;
    held[1] = version(2, { names: [...sent("5"), { revision: "2", name: "first" }] });
    open();
    fireEvent.click(await nameButton(held[1]));
    fireEvent.click((await screen.findAllByRole("button", { name: VERSION_NAME_TAKE }))[0]);
    expect(screen.getByText(stillNamed("first"))).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: VERSION_NAME_TAKE_CONFIRM }));
    await waitFor(() => expect(asked("graph.edit_version")).toHaveLength(1));
    expect(await screen.findByText(stillNamed("first"))).toBeInTheDocument();
    expect(screen.queryByText("It may go.")).toBeNull();
  });

  it("is nowhere where the drive does not know names", async () => {
    canName = false;
    open();
    await rows();
    expect(screen.queryByRole("button", { name: /^Name the version/ })).toBeNull();
    expect(screen.queryByRole("button", { name: VERSIONS_NAMED_LABEL })).toBeNull();
  });
});

describe("the texts from outside (E12-REQ-13)", () => {
  const TEXT = version(1, { at_ms: Date.UTC(2026, 5, 1, 12), by: "connection", origin: "tool" });
  const outside = (now: boolean) => {
    stands["files.versions"] = () => ({
      entry: { id: "e-1" },
      versions: [...held].reverse(),
      next: null,
      newest: "3",
      outside: [{ entry_id: "e-outside", now, version: TEXT }],
    });
  };

  it("list the one that was not chosen, read it by its own entry and compare it with now", async () => {
    outside(false);
    stands["files.compare"] = () => ({ from: held[2], to: TEXT, not_compared: "not_text" });
    open();
    const part = await screen.findByRole("region", { name: VERSIONS_OUTSIDE_LABEL });
    expect(part).toHaveTextContent("Stood beside the file · 1.0 kB");
    fireEvent.click(within(part).getByRole("button"));
    await waitFor(() =>
      expect(filesReadonlyText).toHaveBeenCalledWith("tgdrive", "e-outside", TEXT.content_id),
    );
    // It is no version of this file, so it is not put back as one.
    expect(screen.queryByRole("button", { name: VERSION_RESTORE_LABEL })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: VERSION_COMPARE_NOW_LABEL }));
    expect(await screen.findByRole("columnheader", { name: "Outside" })).toBeVisible();
    expect(asked("files.compare")[0].input).toEqual({
      target: TARGET,
      entry: "e-1",
      from: "3",
      to: "1",
      to_entry: "e-outside",
    });
    fireEvent.click(screen.getByRole("button", { name: VERSION_BACK_LABEL }));
    await fileIsShown();
  });

  it("say that one stands there now, and nothing where none ever did", async () => {
    outside(true);
    const { unmount } = open();
    const part = await screen.findByRole("region", { name: VERSIONS_OUTSIDE_LABEL });
    expect(part).toHaveTextContent("Beside the file now");
    unmount();
    stands = {};
    open();
    await rows();
    expect(screen.queryByRole("region", { name: VERSIONS_OUTSIDE_LABEL })).toBeNull();
  });
});
