import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { SessionRowMenu } from "@/components/agents/session-row-menu";
import type * as Ipc from "@/lib/ipc/client";
import type { AgentSessionRowVm } from "@/lib/ipc/client";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";

const rename = vi.hoisted(() => vi.fn());
const command = vi.hoisted(() => vi.fn());
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof Ipc>()),
  agentSessionRename: rename,
  agentCommand: command,
}));
const row: AgentSessionRowVm = {
  database: "alpha",
  sessionId: "device.1",
  title: "plan",
  titleWrite: { state: "confirmed" },
  displayName: "nixi · plan",
  handle: "jolly-pigeon",
  createdAtMs: 1700000000000,
  trust: "native",
  instances: ["nixi@electra"],
  agentActor: "nixi",
  agentName: "Nixi",
  agentMark: "N",
  archived: false,
  lastActivityMs: 1700000000000,
  choosesDrives: false,
  choosesModel: false,
};
beforeEach(() => {
  rename.mockReset();
  command.mockReset();
});

it("retains the proposed title after a refused rename and permits a successful retry", async () => {
  rename.mockRejectedValueOnce(new Error("This device cannot write."));
  rename.mockResolvedValueOnce(undefined);
  render(
    <ul>
      <li>
        <SessionRowMenu row={row}>
          <button type="button">{row.displayName}</button>
        </SessionRowMenu>
      </li>
    </ul>,
  );
  fireEvent.contextMenu(screen.getByRole("button", { name: row.displayName }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "Rename…" }));
  const editor = await screen.findByRole("textbox", { name: "Session title" });
  fireEvent.change(editor, { target: { value: "hej" } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("This device cannot write.");
  expect(editor).toHaveValue("hej");
  await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(screen.queryByRole("textbox")).not.toBeInTheDocument());
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
});

// Typing as a browser does: the keys replace whatever is selected, or go in at
// the caret when nothing is.
function type(field: HTMLInputElement, text: string) {
  const start = field.selectionStart ?? field.value.length;
  const end = field.selectionEnd ?? field.value.length;
  fireEvent.change(field, {
    target: { value: field.value.slice(0, start) + text + field.value.slice(end) },
  });
}

it("saves exactly the title typed into a freshly opened rename editor", async () => {
  rename.mockResolvedValue(undefined);
  render(
    <ul>
      <li>
        <SessionRowMenu row={row}>
          <button type="button">{row.displayName}</button>
        </SessionRowMenu>
      </li>
    </ul>,
  );
  fireEvent.contextMenu(screen.getByRole("button", { name: row.displayName }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "Rename…" }));
  const editor = await screen.findByRole<HTMLInputElement>("textbox", { name: "Session title" });
  await waitFor(() => expect(editor).toHaveFocus());
  expect(editor).toHaveValue("plan");
  type(editor, "hej");
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(rename).toHaveBeenCalledTimes(1));
  expect(rename).toHaveBeenCalledWith(row, "hej");
});

it("shows a later server refusal after local success and recovers the proposal on a fresh mount", async () => {
  rename.mockResolvedValue(undefined);
  const view = (session: AgentSessionRowVm) => (
    <ul>
      <li>
        <SessionRowMenu row={session}>
          <button type="button">{session.displayName}</button>
        </SessionRowMenu>
      </li>
    </ul>
  );
  const mounted = render(view(row));
  fireEvent.contextMenu(screen.getByRole("button", { name: row.displayName }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "Rename…" }));
  fireEvent.change(await screen.findByRole("textbox", { name: "Session title" }), {
    target: { value: "hej" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(screen.queryByRole("textbox")).not.toBeInTheDocument());
  const pending: AgentSessionRowVm = {
    ...row,
    title: "hej",
    displayName: "nixi · hej",
    titleWrite: { state: "pending" },
  };
  mounted.rerender(view(pending));
  expect(screen.getByRole("status")).toHaveTextContent("waiting for the server");
  const refused: AgentSessionRowVm = {
    ...row,
    titleWrite: {
      state: "refused",
      title: "hej",
      sentence: "The server refused this rename: you are no longer a member of this chat.",
    },
  };
  mounted.rerender(view(refused));
  expect(screen.getByRole("alert")).toHaveTextContent(
    "The server refused this rename: you are no longer a member of this chat.",
  );
  expect(screen.getByRole("button", { name: "Retry rename" })).toBeVisible();
  mounted.unmount();
  const reopened = render(view(refused));
  fireEvent.contextMenu(screen.getByRole("button", { name: row.displayName }));
  const menu = await screen.findByRole("menu");
  expect(
    within(menu).getByText(
      refused.titleWrite.state === "refused" ? refused.titleWrite.sentence : "",
    ),
  ).toBeVisible();
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Retry rename…" }));
  expect(await screen.findByRole("textbox", { name: "Session title" })).toHaveValue("hej");
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  fireEvent.click(screen.getByRole("button", { name: "Retry rename" }));
  expect(await screen.findByRole("textbox", { name: "Session title" })).toHaveValue("hej");
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(screen.queryByRole("textbox")).not.toBeInTheDocument());
  reopened.rerender(view(pending));
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  expect(screen.getByRole("status")).toHaveTextContent("waiting for the server");
  reopened.rerender(view({ ...pending, titleWrite: { state: "confirmed" } }));
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Retry rename" })).not.toBeInTheDocument();
});

it("offers Drives… only where Rust says this person has the control, and opens that session's", async () => {
  const draw = (drives: boolean) =>
    render(
      <SessionRowMenu row={{ ...row, choosesDrives: drives }}>
        <button type="button">{`${row.displayName} ${drives}`}</button>
      </SessionRowMenu>,
    );
  draw(false);
  fireEvent.contextMenu(screen.getByRole("button", { name: `${row.displayName} false` }));
  await screen.findByRole("menuitem", { name: "Rename…" });
  expect(screen.queryByRole("menuitem", { name: "Drives…" })).toBeNull();
  fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());

  draw(true);
  fireEvent.contextMenu(screen.getByRole("button", { name: `${row.displayName} true` }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "Drives…" }));
  const { selected, drivesFor } = agentSessionsStore.getState();
  const target = { database: "alpha", sessionId: "device.1" };
  expect(selected).toEqual(target);
  expect(drivesFor).toEqual(target);
});

it("offers Model… only where Rust says there is a model to choose, and opens that session's picker", async () => {
  const draw = (model: boolean) =>
    render(
      <SessionRowMenu row={{ ...row, choosesModel: model }}>
        <button type="button">{`${row.displayName} ${model}`}</button>
      </SessionRowMenu>,
    );
  draw(false);
  fireEvent.contextMenu(screen.getByRole("button", { name: `${row.displayName} false` }));
  await screen.findByRole("menuitem", { name: "Rename…" });
  expect(screen.queryByRole("menuitem", { name: "Model…" })).toBeNull();
  fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());

  draw(true);
  fireEvent.contextMenu(screen.getByRole("button", { name: `${row.displayName} true` }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "Model…" }));
  const { selected, modelFor, drivesFor } = agentSessionsStore.getState();
  const target = { database: "alpha", sessionId: "device.1" };
  expect(selected).toEqual(target);
  expect(modelFor).toEqual(target);
  expect(drivesFor).toBeNull();
});

function openMenu(patch: Partial<AgentSessionRowVm> = {}) {
  render(
    <SessionRowMenu row={{ ...row, ...patch }}>
      <button type="button">{row.displayName}</button>
    </SessionRowMenu>,
  );
  fireEvent.contextMenu(screen.getByRole("button", { name: row.displayName }));
}

it("leads every item with its icon (R-HQ-86)", async () => {
  openMenu({ choosesDrives: true, choosesModel: true });
  await screen.findByRole("menu");
  const items = screen.getAllByRole("menuitem");
  expect(items.map((item) => item.textContent)).toEqual([
    "Rename…",
    "Copy id",
    "Copy name",
    "Details",
    "Context…",
    "Drives…",
    "Model…",
    "Always allowed…",
    "Start fresh (trusted)",
    "Archive",
  ]);
  for (const item of items) {
    expect(item.firstElementChild?.tagName.toLowerCase(), item.textContent ?? "").toBe("svg");
    expect(item.firstElementChild).toHaveAttribute("aria-hidden", "true");
  }
});

it("asks for that session's Details sheet from Context…", async () => {
  openMenu();
  fireEvent.click(await screen.findByRole("menuitem", { name: "Context…" }));
  const { selected, contextFor, modelFor } = agentSessionsStore.getState();
  const target = { database: "alpha", sessionId: "device.1" };
  expect(selected).toEqual(target);
  expect(contextFor).toEqual(target);
  expect(modelFor).toBeNull();
});

it("deep-links Always allowed… to Settings › Agents › Always allowed", async () => {
  primaryViewStore.getState().setView("agents");
  settingsUiStore.getState().clearReveal();
  openMenu();
  fireEvent.click(await screen.findByRole("menuitem", { name: "Always allowed…" }));
  expect(settingsUiStore.getState().reveal).toEqual({ section: "always-allowed", focusId: null });
  expect(primaryViewStore.getState().view).toBe("settings");
});

it("starts fresh with `/clean` as the composer sends it, and opens the new session", async () => {
  const fresh = { database: "alpha", sessionId: "device.2" };
  command.mockResolvedValue({ session: fresh, surface: null, message: "", pick: null });
  openMenu();
  fireEvent.click(await screen.findByRole("menuitem", { name: "Start fresh (trusted)" }));
  await waitFor(() => expect(agentSessionsStore.getState().selected).toEqual(fresh));
  expect(command).toHaveBeenCalledWith(
    { database: "alpha", sessionId: "device.1" },
    "/clean",
    null,
    [],
  );
});

it("offers no Start fresh on an archived session, where `/clean` is refused", async () => {
  openMenu({ archived: true });
  await screen.findByRole("menuitem", { name: "Unarchive" });
  expect(screen.queryByRole("menuitem", { name: "Start fresh (trusted)" })).toBeNull();
});

it("shows the refusal sentence and only read-only actions for a refused new conversation", async () => {
  const sentence =
    "Not sent. The agents server could not tell at that moment whether you may write here. Copy the text to send it again.";
  openMenu({ notSent: sentence });
  const menu = await screen.findByRole("menu");
  expect(within(menu).getByText(sentence)).toBeVisible();
  const items = within(menu).getAllByRole("menuitem");
  expect(items.map((item) => item.textContent)).toEqual(["Copy id", "Copy name", "Details"]);
});
