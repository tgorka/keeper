import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  connectionsSubscribe: vi.fn(),
  connectionsUnsubscribe: vi.fn(async () => undefined),
  connectionChange: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/ipc/client", () => ipc);

import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { DriveConnectionsVm } from "@/lib/ipc/gen/DriveConnectionsVm";
import { clearPendingConnection, pendingConnectionStore } from "@/lib/stores/pending-connection";
import {
  connectionFixture,
  connectionsFixture,
  documentFixture,
  followingFixture,
  lateFixture,
} from "@/test/connections-fixture";
import CONNECTIONS from "../../../syncular/connections.vectors.json";
import { documentOf, keptBack, REFERENCE_ONLY, TOKEN_REFUSED } from "./connection-form";
import { CONNECTIONS_TITLE, ConnectionsSection } from "./connections-section";

let hear: (vm: ConnectionsVm) => void = () => {};

beforeEach(() => {
  clearPendingConnection();
  ipc.connectionsSubscribe.mockReset().mockImplementation(async (on: typeof hear) => {
    hear = on;
    return "s1";
  });
  ipc.connectionsUnsubscribe.mockClear();
  ipc.connectionChange.mockReset().mockResolvedValue(null);
});

const show = (...drives: DriveConnectionsVm[]) => {
  const drawn = render(<ConnectionsSection open />);
  act(() => hear(connectionsFixture(...drives)));
  return drawn;
};
const drive = (name = "Mine") =>
  within(screen.getByRole("heading", { name }).closest("section") as HTMLElement);
const mine = (
  connections = [connectionFixture()],
  more: Partial<DriveConnectionsVm> = {},
): DriveConnectionsVm => followingFixture("own", connections, { displayName: "Mine", ...more });
const type = (label: string | RegExp, value: string) =>
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
/** Choose one of a list, as the keys do. */
const choose = async (label: string, option: string) => {
  fireEvent.keyDown(screen.getByRole("combobox", { name: label }), { key: "ArrowDown" });
  fireEvent.click(await screen.findByRole("option", { name: option }));
};
/** All of this drive's texts on the screen and in the last calls: where a secret must not be. */
const everywhere = () =>
  JSON.stringify([
    document.body.innerHTML,
    [...document.querySelectorAll("input, textarea")].map(
      (field) => (field as HTMLInputElement).value,
    ),
    ipc.connectionChange.mock.calls,
  ]);

const TOKENS = [
  `ghp_${"a".repeat(36)}`,
  `ops_${"b".repeat(40)}`,
  `ya29.${"c".repeat(40)}`,
  "https://ada:hunter2@example.org",
];

describe("connections in Settings (E11-REQ-24)", () => {
  it("shows what each says and how it stands, by drive", () => {
    const secret = documentFixture({
      provider: "google",
      include: ["contacts", "folder:1"],
      branch: null,
      secret: "op://connections/ada",
      target: "files/ada",
      runner: "runner-2",
    });
    show(
      mine(),
      followingFixture("crew", [connectionFixture({ document: secret, runs: lateFixture() })], {
        displayName: "Crew",
      }),
    );
    expect(drive().getByRole("listitem")).toHaveTextContent(
      "codeGitHub, ada: ada/* into files/code, every day, by runner-1Next run",
    );
    const crew = drive("Crew").getByRole("listitem");
    expect(crew).toHaveTextContent("Google, ada: 2 sources into files/ada, every day, by runner-2");
    expect(crew).toHaveTextContent("Its secret is at op://connections/ada");
    expect(crew).toHaveTextContent("runner-2 has not started it");
  });

  it("adds one: the whole document goes, and the form closes", async () => {
    show(mine([]));
    fireEvent.click(drive().getByRole("button", { name: "Connect a source to Mine" }));
    expect(screen.getByLabelText("Name")).toHaveFocus();
    type("Name", "code");
    type("Account", " ada ");
    type("Repositories, one a line", "ada/*\n\n byte-works/site@release \n");
    await choose("How often", "Every hour");
    type("Runner", "runner-1");
    type("Folder of the drive", "files/code/");
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(screen.queryByRole("form")).toBeNull());
    expect(ipc.connectionChange.mock.calls).toEqual([
      [
        "own",
        {
          kind: "add",
          name: "code",
          document: documentFixture({
            include: ["ada/*", "byte-works/site@release"],
            every: "1h",
            keepDays: null,
          }),
        },
      ],
    ]);
  });

  it("changes how often one runs, over what it said when the form opened", async () => {
    show(mine());
    fireEvent.click(drive().getByRole("button", { name: "Change code" }));
    expect(screen.queryByLabelText("Name")).toBeNull();
    await choose("How often", "Every 15 minutes");
    // It moved elsewhere meanwhile: what is typed stays, and Rust hears what it began with.
    const elsewhere = connectionFixture({ document: documentFixture({ runner: "runner-9" }) });
    act(() => hear(connectionsFixture(mine([elsewhere]))));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("form")).toBeNull());
    expect(ipc.connectionChange).toHaveBeenLastCalledWith("own", {
      kind: "replace",
      name: "code",
      was: documentFixture(),
      document: documentFixture({ every: "15m" }),
    });
  });

  it("removes one once it was asked, and puts it back", async () => {
    show(mine());
    fireEvent.click(drive().getByRole("button", { name: "Remove code" }));
    const asked = drive().getByRole("group", { name: "Remove code?" });
    expect(asked).toHaveTextContent("The files it brought stay in files/code.");
    expect(ipc.connectionChange).not.toHaveBeenCalled();
    fireEvent.click(within(asked).getByRole("button", { name: "Remove it" }));
    await waitFor(() =>
      expect(ipc.connectionChange).toHaveBeenLastCalledWith("own", {
        kind: "remove",
        name: "code",
      }),
    );
    act(() => hear(connectionsFixture(mine([]))));
    expect(await drive().findByRole("status")).toHaveTextContent("code was removed.");
    fireEvent.click(drive().getByRole("button", { name: "Put it back" }));
    await waitFor(() =>
      expect(ipc.connectionChange).toHaveBeenLastCalledWith("own", {
        kind: "add",
        name: "code",
        document: documentFixture(),
      }),
    );
  });

  it("keeps what was removed until it is back, and what was typed until it is taken", async () => {
    show(mine());
    fireEvent.click(drive().getByRole("button", { name: "Remove code" }));
    expect(drive().getByRole("group", { name: "Remove code?" })).toHaveFocus();
    fireEvent.click(drive().getByRole("button", { name: "Keep it" }));
    await waitFor(() => expect(drive().getByRole("button", { name: "Remove code" })).toHaveFocus());
    fireEvent.click(drive().getByRole("button", { name: "Remove code" }));
    fireEvent.click(drive().getByRole("button", { name: "Remove it" }));
    act(() => hear(connectionsFixture(mine([]))));
    await drive().findByText("code was removed.");
    ipc.connectionChange.mockResolvedValue({ key: null, sentence: "Not now." });
    fireEvent.click(drive().getByRole("button", { name: "Put it back" }));
    expect(await drive().findByText("Not now.")).toBeVisible();
    expect(drive().getByRole("button", { name: "Put it back" })).toBeEnabled();

    // The server says that they are no owner while they are at a new one.
    fireEvent.click(drive().getByRole("button", { name: "Connect a source to Mine" }));
    type("Account", "ada");
    act(() => hear(connectionsFixture(mine([], { fixed: "Only an owner.", again: true }))));
    expect(screen.getByLabelText("Account")).toHaveValue("ada");
  });

  it("does not say an older refusal of what was changed since", async () => {
    show(mine());
    ipc.connectionChange.mockResolvedValueOnce({ key: null, sentence: "Not saved." });
    fireEvent.click(drive().getByRole("button", { name: "Remove code" }));
    fireEvent.click(drive().getByRole("button", { name: "Remove it" }));
    expect(await drive().findByText("Not saved.")).toBeVisible();
    fireEvent.click(drive().getByRole("button", { name: "Change code" }));
    fireEvent.click(drive().getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("form")).toBeNull());
    expect(drive().queryByText("Not saved.")).toBeNull();
  });

  it("takes Escape for the form alone, before a dialog around it hears it", () => {
    show(mine());
    fireEvent.click(drive().getByRole("button", { name: "Change code" }));
    // As Radix hears it: on the document, on its way down.
    const claimed: boolean[] = [];
    const dialog = (event: KeyboardEvent) => claimed.push(event.defaultPrevented);
    document.addEventListener("keydown", dialog, true);
    fireEvent.keyDown(screen.getByLabelText("Runner"), { key: "Escape" });
    expect(screen.queryByRole("form")).toBeNull();
    fireEvent.keyDown(document.body, { key: "Escape" });
    document.removeEventListener("keydown", dialog, true);
    expect(claimed).toEqual([true, false]);
  });

  it("leaves Escape to a list that is open over the form", async () => {
    show(mine());
    fireEvent.click(drive().getByRole("button", { name: "Change code" }));
    fireEvent.keyDown(screen.getByRole("combobox", { name: "How often" }), { key: "ArrowDown" });
    const option = await screen.findByRole("option", { name: "Every hour" });
    fireEvent.keyDown(option, { key: "Escape" });
    expect(screen.getByLabelText("Runner")).toBeInTheDocument();
  });

  it("says at its field what Rust refuses, and keeps what was typed", async () => {
    show(mine([]));
    fireEvent.click(drive().getByRole("button", { name: "Connect a source to Mine" }));
    type("Name", "code");
    type("Folder of the drive", "files/code");
    ipc.connectionChange.mockResolvedValue({
      key: "target",
      sentence: "Another connection already writes this folder.",
    });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Another connection already");
    const target = screen.getByLabelText("Folder of the drive");
    expect(target).toHaveValue("files/code");
    expect(target).toHaveAttribute("aria-invalid", "true");
    // The focus moves in an effect after the sentence is drawn.
    await waitFor(() => expect(target).toHaveFocus());
    ipc.connectionChange.mockResolvedValue({ key: null, sentence: "Only an owner." });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Only an owner."));
    ipc.connectionChange.mockRejectedValue(new Error("no answer"));
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("no answer"));
    expect(screen.getByRole("button", { name: "Connect" })).toBeEnabled();
  });

  it("is read-only for who may not change it, with the reason", () => {
    const fixed = "Only an owner of this drive changes its connections, and you are none.";
    show(mine(undefined, { fixed, again: true }));
    expect(drive().getByText(fixed)).toBeVisible();
    expect(drive().getByRole("listitem")).toHaveTextContent("by runner-1");
    const buttons = () => drive().getAllByRole("button");
    expect(buttons().map((one) => one.textContent)).toEqual(["I am now, try again"]);
    // A role may change: the server is asked anew by the next change alone.
    fireEvent.click(buttons()[0]);
    expect(buttons().map((one) => one.textContent)).toEqual([
      "Change",
      "Remove",
      "Connect a source",
    ]);
  });

  it("has no way around what only the operator changes", () => {
    const { container } = show(mine(undefined, { fixed: "Only the operator." }));
    expect(drive().queryAllByRole("button")).toEqual([]);
    act(() => hear(connectionsFixture(mine([], { fixed: "Only the operator." }))));
    expect(container).toBeEmptyDOMElement();
  });

  it("shows a kind it does not know as it stands, to be removed and never written", () => {
    const sentence = "This keeper does not know this kind of source.";
    const text = 'version = 1\nprovider = "notebook"\n';
    show(mine([connectionFixture({ document: null, unread: { sentence, text } })]));
    const one = drive().getByRole("listitem");
    expect(one).toHaveTextContent(sentence);
    expect(one.querySelector("pre")?.textContent).toBe(text);
    expect(within(one).queryByRole("button", { name: "Change code" })).toBeNull();
    fireEvent.click(within(one).getByRole("button", { name: "Remove code" }));
    expect(one).toHaveTextContent("cannot be put back from here");
  });

  it("follows the stream while it is open, and leaves it then", async () => {
    const { rerender, container } = show(mine());
    expect(screen.getByRole("heading", { name: CONNECTIONS_TITLE })).toBeVisible();
    await act(async () => {});
    rerender(<ConnectionsSection open={false} />);
    expect(ipc.connectionsUnsubscribe).toHaveBeenCalledWith("s1");
    expect(container).toBeEmptyDOMElement();
  });
});

describe("no secret is typed into keeper (E11-REQ-02)", () => {
  const google = async () => {
    show(mine([]));
    fireEvent.click(drive().getByRole("button", { name: "Connect a source to Mine" }));
    await choose("Source", "Google");
  };
  const FIELDS = [
    "Name",
    "Account",
    "Where its secret is kept",
    "What to bring, one a line",
    "Runner",
    "Folder of the drive",
  ];

  it.each(FIELDS)("refuses a token pasted into %s, and holds it nowhere", async (label) => {
    await google();
    for (const token of TOKENS) {
      type(label, token);
      expect(screen.getByRole("alert")).toHaveTextContent(TOKEN_REFUSED);
      expect(screen.getByLabelText(label)).toHaveValue("");
      expect(everywhere()).not.toContain(token);
    }
    expect(ipc.connectionChange).not.toHaveBeenCalled();
  });

  it("takes the place of a secret alone: a password of no known shape is not sent", async () => {
    await google();
    type("Name", "docs");
    type("Where its secret is kept", "correct horse battery");
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    expect(screen.getByRole("alert")).toHaveTextContent(REFERENCE_ONLY);
    expect(ipc.connectionChange).not.toHaveBeenCalled();
    // The way to one field of an item is not where the item is.
    type("Where its secret is kept", "op://connections/ada/token");
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    expect(screen.getByRole("alert")).toHaveTextContent(REFERENCE_ONLY);
    type("Where its secret is kept", "op://connections/ada");
    expect(screen.queryByRole("alert")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(ipc.connectionChange).toHaveBeenCalledTimes(1));
    expect(ipc.connectionChange.mock.calls[0][1].document.secret).toBe("op://connections/ada");
  });

  it("goes by every shape the contract has, as Rust does", () => {
    const shapes = connectionsFixture().shapes.map((shape) => new RegExp(shape));
    const draft = { name: "", secret: "", branch: "", runner: "", target: "", include: "" };
    const kept = (account: string) =>
      keptBack({ ...draft, account, provider: "github", keep_days: "" } as never, shapes);
    // Every token of the vectors, whichever key it stands at there.
    const tokens = CONNECTIONS.documents.flatMap(
      ({ text }) => text.match(/\b(?:gh[a-z]_|ops_|ya29\.)A{16,}/g) ?? [],
    );
    expect(tokens.length).toBeGreaterThan(4);
    for (const token of tokens) expect(kept(token)?.sentence, token).toBe(TOKEN_REFUSED);
    expect(kept("ada")).toBeNull();
  });
});

describe("a form's document", () => {
  const draft = {
    name: "x",
    provider: "omi" as const,
    account: "ada",
    secret: "",
    include: "left/over",
    branch: "main",
    direction: "both" as const,
    every: "manual" as const,
    runner: "runner-1",
    target: "recordings",
    keep_days: "0",
    trusted: true,
  };

  it("leaves out what its kind of source has no word for", () => {
    const common = { account: "ada", every: "manual", runner: "runner-1", target: "recordings" };
    expect(documentOf(draft)).toEqual({
      ...common,
      provider: "omi",
      secret: null,
      include: ["*"],
      branch: null,
      direction: "in",
      keepDays: 0,
      trusted: true,
    });
    expect(documentOf({ ...draft, provider: "google" })).toMatchObject({
      direction: "both",
      branch: null,
      include: ["left/over"],
    });
    expect(documentOf({ ...draft, provider: "github", secret: "op://a/b" })).toMatchObject({
      direction: "in",
      branch: "main",
      secret: null,
    });
  });

  it("holds back a number of days that is none", () => {
    expect(keptBack({ ...draft, keep_days: "ten" }, [])?.key).toBe("keep_days");
    expect(keptBack({ ...draft, keep_days: "" }, [])).toBeNull();
  });
});

describe("Google connection hand-off from inbox (Story 4.2, C4-REQ-07, C4-REQ-08)", () => {
  it("opens a new Google connection form with the kept address and picker note when led from the inbox", async () => {
    pendingConnectionStore.setState({
      draft: {
        domain: "own",
        provider: "google",
        include: "file:1docAbc_99",
        address: "https://docs.google.com/document/d/1docAbc_99/edit",
        googleKind: "file",
      },
    });
    show(mine([]));
    await waitFor(() =>
      expect(screen.getByLabelText("What to bring, one a line")).toHaveValue("file:1docAbc_99"),
    );
    expect(
      screen.getByText(/From inbox: https:\/\/docs\.google\.com\/document\/d\/1docAbc_99\/edit/),
    ).toBeVisible();
    expect(screen.getByText(/Google's own picker must still allow this file/)).toBeVisible();
    expect(pendingConnectionStore.getState().draft).toBeNull();

    type("Name", "papers");
    type("Account", "ada");
    type("Where its secret is kept", "op://connections/ada");
    type("Runner", "runner-1");
    type("Folder of the drive", "files/papers");
    expect(screen.getByText(/when signing in for op:\/\/connections\/ada/)).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(ipc.connectionChange).toHaveBeenCalledTimes(1));
    expect(ipc.connectionChange).toHaveBeenCalledWith("own", {
      kind: "add",
      name: "papers",
      document: expect.objectContaining({
        provider: "google",
        account: "ada",
        secret: "op://connections/ada",
        include: ["file:1docAbc_99"],
        runner: "runner-1",
        target: "files/papers",
      }),
    });
  });

  it("shows the folder picker note when a Google connection lists folder:<id>", async () => {
    show(mine([]));
    fireEvent.click(drive().getByRole("button", { name: "Connect a source to Mine" }));
    await choose("Source", "Google");
    type("What to bring, one a line", "folder:1folderId_9");
    expect(
      screen.getByText(/Picking a folder in Google's picker may still need you to pick the files/),
    ).toBeVisible();
  });
});
