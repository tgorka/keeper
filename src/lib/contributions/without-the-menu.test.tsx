/**
 * What only the menu held, with no menu mounted (all-in-river E04-REQ-03): keeper's real shell with the real River and Options, and
 * nothing where the menu stands. One test for each act of the menu's foot, as `account-acts.ts` lists them.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountVm } from "@/lib/ipc/client";

vi.mock("@/components/layout/sidebar-pane", async (original) => ({
  ...(await original<object>()),
  SidebarPane: () => null,
}));
vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

const kept = vi.hoisted(() => ({
  incognito: false,
  ofAccount: {} as Record<string, boolean | null>,
  dnd: false,
  refuses: false,
  /** An account's own incognito cannot be read. */
  unread: false,
  /** What the settings files decide. */
  layers: { tiers: [], faults: [], overrides: [] } as unknown,
}));
const write = async (now: Partial<typeof kept>) => {
  if (kept.refuses) throw { code: "x", message: "It was not kept.", retriable: false };
  Object.assign(kept, now);
};
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  encryptionPosture: async () => false,
  accountShare: async () => ({ link: "keeper://setup?descriptor=x", qrSvg: null }),
  filesSyncOverview: async () =>
    overviewFixture(domainFixture("garden", { drives: [driveFixture("main")] })),
  configLayers: async () => kept.layers,
  incognitoGetGlobal: async () => kept.incognito,
  incognitoSetGlobal: vi.fn((on: boolean) => write({ incognito: on })),
  incognitoGetAccount: async (id: string) => {
    if (kept.unread) throw { code: "x", message: "No answer.", retriable: false };
    return kept.ofAccount[id] ?? null;
  },
  incognitoSetAccount: vi.fn((id: string, on: boolean | null) =>
    write({ ofAccount: { ...kept.ofAccount, [id]: on } }),
  ),
  dndGetGlobal: async () => kept.dnd,
  dndSetGlobal: vi.fn((on: boolean) => write({ dnd: on })),
  signOut: vi.fn(async () => {}),
  deleteAccountArchive: vi.fn(async () => {}),
  windowFullscreenGet: async () => false,
  windowFullscreenSet: vi.fn(async (on: boolean) => on),
}));

import { SHARE_SHEET_TITLE } from "@/components/account/account-share-sheet";
import { PlacesList } from "@/components/graph-journey/places/places-list";
import { AppShell } from "@/components/layout/app-shell";
import NeedsLine from "@/lib/contributions/needs-line";
import {
  deleteAccountArchive,
  dndSetGlobal,
  incognitoSetAccount,
  incognitoSetGlobal,
  signOut,
  windowFullscreenSet,
} from "@/lib/ipc/client";
import { publishedStore } from "@/lib/places/published";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { accountDialogsStore } from "@/lib/stores/account-dialogs";
import { accountStatusStore } from "@/lib/stores/account-status";
import { accountsStore } from "@/lib/stores/accounts";
import { addAccountStore } from "@/lib/stores/add-account";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { configLayersStore } from "@/lib/stores/config-layers";
import { encryptionStatusStore } from "@/lib/stores/encryption-status";
import { fullscreenStore } from "@/lib/stores/fullscreen";
import { homeStore } from "@/lib/stores/home";
import { incognitoStore } from "@/lib/stores/incognito";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { verificationStore } from "@/lib/stores/verification";
import { accountVm } from "@/test/account-fixture";
import { domainFixture, driveFixture, overviewFixture } from "@/test/drives-sync-fixture";
import { homeVm } from "@/test/home-vm";
import { giveShell } from "@/test/map-in-shell";
import { onAWideMap } from "@/test/places-list-rig";
import { rig, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../dev/river-places-fixture";

const account = (name: string, provider: AccountVm["provider"] = "password"): AccountVm => ({
  accountId: `id-${name}`,
  userId: `@${name}:example.org`,
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider,
});
const [alice, bob, carol] = [account("alice"), account("bob"), account("carol", "beeper")];

onAWideMap();
beforeEach(() => {
  Object.assign(kept, {
    incognito: false,
    ofAccount: {},
    dnd: false,
    refuses: false,
    unread: false,
    layers: { tiers: [], faults: [], overrides: [] },
  });
  vi.mocked(signOut).mockClear();
  vi.mocked(deleteAccountArchive).mockClear();
});
afterEach(() => {
  accountsStore.setState({ accounts: [], filterAccountId: null });
  accountStatusStore.getState().reset();
  encryptionStatusStore.getState().reset();
  accountStore.setState({ vm: NO_ACCOUNT, entryOpen: false });
  accountDialogsStore.getState().close();
  addAccountStore.getState().closeAddAccount();
  verificationStore.getState().close();
  settingsUiStore.getState().setSettingsOpen(false);
  incognitoStore.getState().clear();
  configLayersStore.setState({ layers: null, error: null });
  fullscreenStore.getState().setFullscreen(false);
});

/** The shell on the River, on a desktop; `hides` as this device's home has it. */
async function open(accounts: AccountVm[] = [alice, bob], hides: string[] = []) {
  accountsStore.getState().hydrateAll(accounts);
  for (const { accountId } of accounts)
    accountStatusStore.getState().setStatus(accountId, "online");
  rig();
  const [recorded, ...others] = placesFixture(0);
  // An ordinary day: the fixture's recording would have the line.
  const places = [
    { ...recorded, reading: { tone: "quiet" as const, text: "10 saved" } },
    ...others,
  ];
  giveShell({
    ...shellWith(placesPort(places, docFixture(0))),
    placesList: async () => PlacesList,
    Line: NeedsLine,
  });
  publishedStore.setState({ places });
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true },
    hydrated: true,
  });
  homeStore.getState().applyHome(homeVm({ hiddenViews: hides }));
  primaryViewStore.setState({ view: RIVER_VIEW });
  render(<AppShell />);
  await screen.findByRole("list", { name: "All drives entries" });
  expect(screen.queryByRole("navigation", { name: "Views" })).toBeNull();
  await settle();
}
const options = () => screen.getByRole("button", { name: /^Options/ });
const openOptions = async () => {
  options().focus();
  fireEvent.click(options());
  await screen.findByRole("menu");
  await settle(0);
};
const group = () => within(screen.getByRole("group", { name: "Accounts" }));
const item = (name: string | RegExp) => group().getByRole("menuitem", { name });
/** What the row of `of` unfolds into. */
const under = (name: string) => within(group().getByRole("group", { name }));
const unfold = async (of: AccountVm) => {
  await openOptions();
  fireEvent.click(item(new RegExp(`^${of.userId}`)));
  return under(of.userId);
};
const names = () =>
  [...screen.getByRole("group", { name: "Accounts" }).querySelectorAll("button")].map(
    (one) => one.getAttribute("aria-label") ?? one.textContent,
  );

describe("each act of the menu's foot, from Options", () => {
  it("signs out only by the answer to today's question, about the account that was pressed", async () => {
    await open();
    const acts = await unfold(bob);
    const all = names();
    expect(all.indexOf("Sign out…")).toBe(all.indexOf("Add account") - 1);
    fireEvent.click(acts.getByRole("menuitem", { name: "Sign out…" }));
    expect(screen.queryByRole("menu")).toBeNull();
    const dialog = await screen.findByRole("alertdialog", { name: "Sign out, keep local archive" });
    expect(dialog).toHaveTextContent(`You'll be signed out of ${bob.userId} on this device.`);
    act(() => accountsStore.getState().removeAccount(alice.accountId));
    expect(signOut).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Sign out, keep local archive" }));
    await waitFor(() => expect(signOut).toHaveBeenCalledExactlyOnceWith(bob.accountId));
    expect(deleteAccountArchive).not.toHaveBeenCalled();
    await waitFor(() => expect(accountsStore.getState().accounts).toEqual([]));
  });

  it("deletes an archive only once the account's name was typed; Escape ends it, and the focus is on Options", async () => {
    await open();
    const ask = async () => {
      fireEvent.click((await unfold(alice)).getByRole("menuitem", { name: "Sign out…" }));
      const dialog = await screen.findByRole("alertdialog");
      fireEvent.click(
        within(dialog).getByRole("button", { name: "…and delete this Account's archive" }),
      );
      return within(dialog);
    };
    let dialog = await ask();
    fireEvent.change(dialog.getByRole("textbox"), { target: { value: bob.userId } });
    expect(dialog.getByRole("button", { name: "Sign out and delete archive" })).toBeDisabled();
    fireEvent.keyDown(dialog.getByRole("textbox"), { key: "Escape" });
    // The focus goes back once the key is let go, so that nothing there hears it.
    fireEvent.keyUp(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    await waitFor(() => expect(options()).toHaveFocus());
    expect(signOut).not.toHaveBeenCalled();

    dialog = await ask();
    fireEvent.change(dialog.getByRole("textbox"), { target: { value: alice.userId } });
    fireEvent.click(dialog.getByRole("button", { name: "Sign out and delete archive" }));
    await waitFor(() =>
      expect(deleteAccountArchive).toHaveBeenCalledExactlyOnceWith(alice.accountId),
    );
  });

  it("shows what keeper can sync of a Beeper account, and offers it for no other", async () => {
    await open([alice, carol]);
    const acts = await unfold(carol);
    fireEvent.click(item(/^@alice/));
    expect(under(alice.userId).queryByRole("menuitem", { name: "Beeper coverage" })).toBeNull();
    fireEvent.click(acts.getByRole("menuitem", { name: "Beeper coverage" }));
    expect(await screen.findByRole("dialog", { name: "Beeper coverage" })).toBeInTheDocument();
  });

  it("shares this setup, where a keeper account is signed in", async () => {
    await open();
    await openOptions();
    expect(names()).not.toContain("Share this setup");
    act(() => accountStore.getState().setVm(accountVm({ name: "Acme" })));
    fireEvent.click(item("Share this setup"));
    expect(await screen.findByRole("dialog", { name: SHARE_SHEET_TITLE })).toBeInTheDocument();
  });

  it("verifies this device for the account that needs it, and says so on its row", async () => {
    await open();
    act(() => encryptionStatusStore.getState().setStatus(bob.accountId, "unverified"));
    act(() => encryptionStatusStore.getState().setStatus(alice.accountId, "verified"));
    await openOptions();
    fireEvent.click(item(`${bob.userId}, needs verification`));
    fireEvent.click(item(alice.userId));
    expect(under(alice.userId).queryByRole("menuitem", { name: /^Verify/ })).toBeNull();
    fireEvent.click(under(`${bob.userId}`).getByRole("menuitem", { name: "Verify this device…" }));
    expect(verificationStore.getState()).toMatchObject({
      modalOpen: true,
      activeAccountId: bob.accountId,
    });
  });

  it("adds an account of either kind, and changes the keeper account once there is one", async () => {
    await open([]);
    await openOptions();
    fireEvent.click(item("Add account"));
    fireEvent.click(under("Add account").getByRole("menuitem", { name: "Matrix account…" }));
    expect(addAccountStore.getState().open).toBe(true);
    act(() => accountStore.getState().setVm(accountVm({ name: "Acme", identity: null })));
    await openOptions();
    fireEvent.click(item("Add account"));
    fireEvent.click(under("Add account").getByRole("menuitem", { name: "Change keeper account…" }));
    expect(accountStore.getState().entryOpen).toBe(true);
  });

  it("sets incognito for one account, of its three kinds, and takes back what was not kept", async () => {
    kept.ofAccount[bob.accountId] = false;
    await open();
    const acts = await unfold(bob);
    fireEvent.click(await acts.findByRole("menuitem", { name: "Incognito, Off" }));
    const of = (name: string) => acts.getByRole("menuitemradio", { name });
    expect(of("Off")).toBeChecked();
    fireEvent.click(of("On"));
    expect(of("On")).toBeChecked();
    expect(incognitoSetAccount).toHaveBeenLastCalledWith(bob.accountId, true);
    await settle(0);
    kept.refuses = true;
    fireEvent.click(of("As by default"));
    await waitFor(() => expect(of("On")).toBeChecked());
    expect(acts.getByRole("menuitem", { name: "Incognito, On" })).toBeInTheDocument();
  });

  it("says in an account's folded row where its own incognito differs from the default", async () => {
    kept.ofAccount[bob.accountId] = true;
    kept.ofAccount[alice.accountId] = false;
    await open([alice, bob, carol]);
    await openOptions();
    // Not incognito is what the default says too, and one without a setting of its own says nothing.
    expect(names().slice(0, 3)).toEqual([alice.userId, `${bob.userId}, incognito`, carol.userId]);
    fireEvent.click(group().getByRole("menuitemcheckbox", { name: "Incognito by default" }));
    await waitFor(() =>
      expect(names().slice(0, 3)).toEqual([
        `${alice.userId}, not incognito`,
        bob.userId,
        carol.userId,
      ]),
    );
    // Chosen here, the row follows, beside how else the account stands.
    act(() => accountStatusStore.getState().setStatus(bob.accountId, "offline"));
    fireEvent.click(item(/^@bob/));
    fireEvent.click(under(bob.userId).getByRole("menuitem", { name: "Incognito, On" }));
    fireEvent.click(under(bob.userId).getByRole("menuitemradio", { name: "Off" }));
    expect(item(/^@bob/)).toHaveAccessibleName(`${bob.userId}, offline, not incognito`);
  });

  it("says that an account's own incognito could not be read, and marks none of its choices", async () => {
    kept.incognito = true;
    kept.unread = true;
    kept.ofAccount[bob.accountId] = false;
    await open();
    await openOptions();
    await waitFor(() => expect(names()[1]).toBe(`${bob.userId}, incognito not read`));
    fireEvent.click(item(/^@bob/));
    const acts = under(bob.userId);
    fireEvent.click(acts.getByRole("menuitem", { name: "Incognito, not read" }));
    for (const one of acts.getAllByRole("menuitemradio")) expect(one).not.toBeChecked();
    // Chosen anew it is known again.
    fireEvent.click(acts.getByRole("menuitemradio", { name: "As by default" }));
    expect(incognitoSetAccount).toHaveBeenLastCalledWith(bob.accountId, null);
    await waitFor(() => expect(names()[1]).toBe(bob.userId));
  });

  it("marks incognito by default as it stands, wherever it was turned", async () => {
    kept.incognito = true;
    await open();
    await openOptions();
    const mark = () => group().getByRole("menuitemcheckbox", { name: "Incognito by default" });
    await waitFor(() => expect(mark()).toBeChecked());
    kept.incognito = false;
    act(() => incognitoStore.getState().applyGlobal(false));
    expect(mark()).not.toBeChecked();
  });

  it("turns incognito on by default in place, and the line says it as soon as it is kept", async () => {
    await open();
    await openOptions();
    const everyone = () => group().getByRole("menuitemcheckbox", { name: "Incognito by default" });
    expect(everyone()).not.toBeChecked();
    fireEvent.click(everyone());
    expect(everyone()).not.toBeChecked();
    expect(incognitoSetGlobal).toHaveBeenLastCalledWith(true);
    await waitFor(() => expect(everyone()).toBeChecked());
    const line = document.querySelector(".journey-topline > .needs-line") as HTMLElement;
    const told = line.querySelector("[aria-live]");
    expect(told).toHaveTextContent("Incognito by default");

    // It is off only once that was kept: until then, and where it was not, it is said.
    await settle(0);
    kept.refuses = true;
    fireEvent.click(everyone());
    expect(told).toHaveTextContent("Incognito by default");
    await waitFor(() => expect(everyone()).toBeChecked());
    expect(told).toHaveTextContent("Incognito by default");
    kept.refuses = false;
    fireEvent.click(everyone());
    await waitFor(() => expect(told).toHaveTextContent(/^$/));
    expect(kept.incognito).toBe(false);
  });

  it("offers no change of incognito by default that a settings file decides, and says why", async () => {
    kept.incognito = true;
    kept.layers = {
      tiers: [],
      faults: [],
      overrides: [
        {
          key: "incognito.global",
          tier: "userGlobal",
          source: "keeper.toml",
          path: "/etc/keeper.toml",
        },
      ],
    };
    await open();
    await openOptions();
    const everyone = await group().findByRole("menuitemcheckbox", {
      name: "Incognito by default, Set by a file",
    });
    expect(everyone).toBeChecked();
    vi.mocked(incognitoSetGlobal).mockClear();
    fireEvent.click(everyone);
    expect(incognitoSetGlobal).not.toHaveBeenCalled();
    expect(everyone).toBeChecked();
  });

  it("turns Do not disturb on and off, and shows how it stands", async () => {
    kept.dnd = true;
    await open();
    await openOptions();
    const dnd = () => group().getByRole("menuitemcheckbox", { name: "Do not disturb" });
    await waitFor(() => expect(dnd()).toBeChecked());
    fireEvent.click(dnd());
    expect(dndSetGlobal).toHaveBeenLastCalledWith(false);
    expect(dnd()).not.toBeChecked();
  });

  it("filters the chats by an account, and says which way it is", async () => {
    await open();
    const acts = await unfold(bob);
    fireEvent.click(acts.getByRole("menuitemcheckbox", { name: `Filter inbox to ${bob.userId}` }));
    expect(accountsStore.getState().filterAccountId).toBe(bob.accountId);
    const clear = acts.getByRole("menuitemcheckbox", { name: `Clear filter for ${bob.userId}` });
    expect(clear).toBeChecked();
    fireEvent.click(clear);
    expect(accountsStore.getState().filterAccountId).toBeNull();
  });

  it("leads to Settings", async () => {
    await open();
    fireEvent.click((await unfold(alice)).getByRole("menuitem", { name: "Settings" }));
    await waitFor(() => expect(primaryViewStore.getState().view).toBe("settings"));
  });

  it("leaves full screen, and offers it only there", async () => {
    await open();
    await openOptions();
    expect(names()).not.toContain("Exit full screen");
    act(() => fullscreenStore.getState().setFullscreen(true));
    fireEvent.click(item("Exit full screen"));
    expect(windowFullscreenSet).toHaveBeenLastCalledWith(false);
  });

  it("opens Settings as a dialog for whoever asks its store", async () => {
    await open();
    act(() => settingsUiStore.getState().setSettingsOpen(true));
    expect(await screen.findByRole("dialog", { name: "Settings" })).toBeInTheDocument();
  });
});

describe("the group Accounts", () => {
  it("has each account with how it stands, as that changes, and then what is for all", async () => {
    await open();
    act(() => accountStatusStore.getState().removeAccount(alice.accountId));
    act(() => accountStatusStore.getState().setStatus(bob.accountId, "offline"));
    await openOptions();
    expect(names()).toEqual([
      `${alice.userId}, syncing`,
      `${bob.userId}, offline`,
      "Add account",
      "Incognito by default",
      "Do not disturb",
    ]);
    act(() => accountStatusStore.getState().setStatus(alice.accountId, "online"));
    expect(item(alice.userId)).toBeInTheDocument();
  });

  it("keeps its rows where they are while accounts come and go", async () => {
    await open();
    await openOptions();
    act(() => accountsStore.getState().removeAccount(alice.accountId));
    act(() => accountsStore.getState().addAccount(carol));
    act(() => accountStatusStore.getState().setStatus(bob.accountId, "online"));
    expect(names().slice(0, 3)).toEqual([`${alice.userId}, signed out`, bob.userId, "Add account"]);
    expect(item(/^@alice/)).toBeDisabled();
  });

  it("has what there is: one account, none, and a device without Chats", async () => {
    await open([]);
    await openOptions();
    expect(names()).toEqual(["Add account"]);
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] })));
    fireEvent.click(options());
    act(() => accountsStore.getState().hydrateAll([alice]));
    const acts = await unfold(alice);
    expect(acts.queryByRole("menuitemcheckbox", { name: /^Filter inbox/ })).toBeNull();
    expect(acts.getByRole("menuitem", { name: "Sign out…" })).toBeInTheDocument();
  });

  it("does not hear the second press of two, which was meant for the row that unfolded", async () => {
    await open();
    const acts = await unfold(bob);
    fireEvent.click(acts.getByRole("menuitem", { name: "Sign out…" }), { detail: 2 });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    await settle(520);
    fireEvent.click(acts.getByRole("menuitem", { name: "Sign out…" }), { detail: 1 });
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
  });

  it("hears no second press either where rows went: one that folded, or an account that is gone", async () => {
    await open([alice, bob, carol]);
    const acts = await unfold(carol);
    fireEvent.click(acts.getByRole("menuitem", { name: /^Incognito/ }));
    const row = item(/^@alice/);
    await settle(520);
    // What was under it goes, and the account's own rows with it.
    fireEvent.click(item(/^@carol/), { detail: 1 });
    expect(item(/^@carol/)).toHaveAttribute("aria-expanded", "false");
    vi.mocked(dndSetGlobal).mockClear();
    const dnd = group().getByRole("menuitemcheckbox", { name: "Do not disturb" });
    fireEvent.click(dnd, { detail: 2 });
    expect(dndSetGlobal).not.toHaveBeenCalled();
    await settle(520);
    fireEvent.click(dnd, { detail: 1 });
    expect(dndSetGlobal).toHaveBeenCalledOnce();

    fireEvent.click(row, { detail: 1 });
    await settle(520);
    act(() => accountsStore.getState().removeAccount(alice.accountId));
    fireEvent.click(item(/^@bob/), { detail: 1 });
    expect(item(/^@bob/)).toHaveAttribute("aria-expanded", "false");
    await settle(520);
    fireEvent.click(item(/^@bob/), { detail: 1 });
    expect(item(/^@bob/)).toHaveAttribute("aria-expanded", "true");
  });

  it("hears the first press at once: the rows the menu begins with moved nothing", async () => {
    await open();
    await openOptions();
    fireEvent.click(item(/^@bob/), { detail: 1 });
    expect(item(/^@bob/)).toHaveAttribute("aria-expanded", "true");
  });

  it.each(["Enter", " "])("turns a switch once while a key (%j) is held on it", async (key) => {
    await open();
    await openOptions();
    const dnd = group().getByRole("menuitemcheckbox", { name: "Do not disturb" });
    vi.mocked(dndSetGlobal).mockClear();
    dnd.focus();
    // As a browser does: each repeat presses the button, unless the key was taken.
    for (let n = 0; n < 6; n += 1)
      if (fireEvent.keyDown(dnd, { key, repeat: n > 0 })) fireEvent.click(dnd, { detail: 0 });
    fireEvent.keyUp(dnd, { key });
    expect(vi.mocked(dndSetGlobal).mock.calls).toEqual([[true]]);
  });

  it("hangs from the button however long the menu is, so that the second press of two closes it", async () => {
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(5_000);
    await open();
    options().getBoundingClientRect = () => new DOMRect(1_000, 14, 90, 34);
    await openOptions();
    const menu = screen.getByRole("menu");
    expect(menu.style.top).toBe("54px");
    expect(menu.style.maxHeight).toContain("62px");
    fireEvent.click(options(), { detail: 2 });
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("unfolds and folds with the arrows, and the focus stays on it", async () => {
    await open();
    await openOptions();
    const row = item(alice.userId);
    row.focus();
    fireEvent.keyDown(row, { key: "ArrowRight" });
    expect(row).toHaveAttribute("aria-expanded", "true");
    fireEvent.keyDown(row, { key: "ArrowDown" });
    const first = under(alice.userId).getByRole("menuitemcheckbox", { name: /^Filter inbox/ });
    expect(first).toHaveFocus();
    fireEvent.keyDown(first, { key: "ArrowLeft" });
    expect(row).toHaveFocus();
    expect(row).toHaveAttribute("aria-expanded", "false");
  });
});
