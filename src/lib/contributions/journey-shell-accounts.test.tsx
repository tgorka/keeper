/** Which window's map is handed the person's accounts (all-in-river E04-REQ-03): by the real binding, with a map that only says what it got. */
import { render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { JourneyShell } from "@/components/graph-journey/shell-port";

const given = vi.hoisted(() => ({ shells: [] as unknown[] }));
vi.mock("@/lib/contributions/journey-view", async (original) => ({
  ...(await original<object>()),
  JourneyView: ({ shell }: { shell: unknown }) => {
    given.shells.push(shell);
    return null;
  },
}));
vi.mock("@/lib/places/feeds", () => ({ default: () => null, PhonePlaceFeeds: () => null }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  uiOpenFilesInWindowGet: async () => false,
}));

import { DesktopJourneyView } from "@/lib/contributions/journey-shell";
import { platformStore } from "@/lib/stores/platform";

const Accounts = () => null;
const atFirst = platformStore.getState();
const shells = () => given.shells as JourneyShell[];

afterEach(() => {
  given.shells = [];
  platformStore.setState(atFirst, true);
});

describe("the accounts in Options", () => {
  it("are handed on to the map of the app's window, which keeps one shell for as long as it stands", () => {
    const view = render(<DesktopJourneyView accounts={Accounts} />);
    view.rerender(<DesktopJourneyView accounts={Accounts} />);
    expect(shells().length).toBeGreaterThan(1);
    expect(new Set(shells()).size).toBe(1);
    expect(shells()[0].Accounts).toBe(Accounts);
    expect(shells()[0].placesList).toBeDefined();
  });

  it("are not a node's own window's, which has no dialog that asks", () => {
    render(<DesktopJourneyView detached accounts={Accounts} />);
    expect(shells()[0].Accounts).toBeUndefined();
  });

  it.each([
    ["phone", false],
    ["tablet", true],
  ])("are not a %s's, whose drawer has them", (_, tablet) => {
    platformStore.setState({ disclosure: {} as never, tablet });
    render(<DesktopJourneyView accounts={Accounts} />);
    expect(shells()[0].touch).toBe(true);
    expect(shells()[0].Accounts).toBeUndefined();
  });
});
