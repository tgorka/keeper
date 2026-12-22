/** Home (makidrive home, E01-REQ-05, INV-3): every part of the `HomeVm`, in a person's words. */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const openKeeperLink = vi.hoisted(() => vi.fn());
vi.mock("@/lib/links/open-link", () => ({ openKeeperLink }));

import {
  HOME_DEVICE_HEADING,
  HOME_FAULTS_HEADING,
  HOME_NO_DRIVES_SENTENCE,
  HomePane,
} from "@/components/home/home-pane";
import type { HomeVm } from "@/lib/ipc/client";
import { homeStore } from "@/lib/stores/home";
import { homeVm } from "@/test/home-vm";

const FULL = homeVm({
  channel: "nightly",
  channelFrom: { kind: "device", domain: "tgdrive" },
  drives: [
    {
      domain: "tgdrive",
      displayName: "Tomasz",
      kind: "personal",
      purpose: "Your own files.",
      links: [{ title: "Start here", path: "00-start/READ ME.md" }],
    },
    {
      domain: "zebradrive",
      displayName: "Zebra",
      kind: "group",
      purpose: "Ordered before Ant.",
      links: [{ title: "Start here", path: "a.md" }],
    },
    { domain: "antdrive", displayName: "Ant", kind: "group", purpose: null, links: [] },
    { domain: "makidrive", displayName: "Everyone", kind: "general", purpose: null, links: [] },
  ],
});

const show = (home: HomeVm) => {
  homeStore.getState().applyHome(home);
  return render(<HomePane />);
};

beforeEach(() => {
  homeStore.getState().reset();
  openKeeperLink.mockReset().mockResolvedValue(true);
});

it("draws nothing before a home (INV-3)", () => {
  expect(render(<HomePane />).container).toBeEmptyDOMElement();
});

describe("the drives (E01-REQ-05)", () => {
  it("groups every drive by kind under a heading, in the order received", () => {
    show(FULL);
    expect(screen.getAllByRole("heading", { level: 2 }).map((h) => h.textContent)).toEqual([
      "Yours",
      "Your groups",
      "Everyone at Makispace",
      HOME_DEVICE_HEADING,
    ]);
    const groups = screen.getByRole("region", { name: "Your groups" });
    expect(
      within(groups)
        .getAllByRole("heading", { level: 3 })
        .map((h) => h.textContent),
    ).toEqual(["Zebra", "Ant"]);
    expect(screen.getAllByRole("article")).toHaveLength(FULL.drives.length);
  });

  it("draws nothing in place of a missing purpose or links", () => {
    show(FULL);
    expect(screen.getByRole("article", { name: "Ant" })).toHaveTextContent(/^Ant$/);
  });

  it("shows no id, key, view id or path", () => {
    const { container } = show({
      ...FULL,
      hiddenViews: ["graph"],
      faults: [{ domain: "zebradrive", key: "keeper/features.toml", sentence: "Not read." }],
    });
    const names = [...container.querySelectorAll("[aria-label]")].map((node) =>
      node.getAttribute("aria-label"),
    );
    expect(`${container.textContent} ${names.join(" ")}`).not.toMatch(
      /tgdrive|zebradrive|antdrive|makidrive|\.toml|\.md|graph/,
    );
  });

  it("says one sentence with no drives", () => {
    show(homeVm());
    expect(screen.getByText(HOME_NO_DRIVES_SENTENCE)).toBeInTheDocument();
  });
});

describe("a drive's links", () => {
  it("opens the link of its own domain and path", async () => {
    show(FULL);
    fireEvent.click(screen.getByRole("button", { name: "Start here, Tomasz" }));
    await waitFor(() =>
      expect(openKeeperLink).toHaveBeenCalledExactlyOnceWith(
        "keeper://d/tgdrive/path/00-start/READ%20ME.md",
      ),
    );
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("says beside its drive that a link did not open", async () => {
    openKeeperLink.mockResolvedValue(false);
    show(FULL);
    fireEvent.click(screen.getByRole("button", { name: "Start here, Zebra" }));
    const zebra = screen.getByRole("article", { name: "Zebra" });
    expect(await within(zebra).findByRole("alert")).toHaveTextContent(
      "“Start here” could not be opened.",
    );
    expect(screen.getAllByRole("alert")).toHaveLength(1);
  });

  it("are text where Files is hidden", () => {
    show({ ...FULL, hiddenViews: ["files"] });
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.getAllByText("Start here")).toHaveLength(2);
  });
});

describe("this device's channel", () => {
  const says = (from: HomeVm["channelFrom"]) => {
    const { unmount } = show({ ...FULL, channel: "latest", channelFrom: from });
    const text = screen.getByRole("region", { name: HOME_DEVICE_HEADING }).textContent;
    unmount();
    return text;
  };

  it("names it and where it was set", () => {
    show(FULL);
    expect(screen.getByRole("region", { name: HOME_DEVICE_HEADING })).toHaveTextContent(
      "NightlySet for this device",
    );
  });

  it.each<[HomeVm["channelFrom"], string]>([
    [{ kind: "default", domain: null }, "keeper's default"],
    [{ kind: "organisation", domain: "makidrive" }, "Set by Makispace"],
    [{ kind: "group", domain: "zebradrive" }, "Set by Zebra"],
    [{ kind: "group", domain: "gonedrive" }, "Set by one of your groups"],
    [{ kind: "you", domain: "tgdrive" }, "Set by you"],
  ])("%o", (from, words) => {
    expect(says(from)).toBe(`${HOME_DEVICE_HEADING}Latest${words}`);
  });
});

describe("the faults", () => {
  it("names each by its drive and Rust's sentence, and draws no heading without one", () => {
    const { unmount } = show(FULL);
    expect(screen.queryByRole("heading", { name: HOME_FAULTS_HEADING })).toBeNull();
    unmount();
    show({
      ...FULL,
      faults: [
        { domain: "zebradrive", key: "drive/card.toml", sentence: "The card is too long." },
        { domain: "gonedrive", key: "drive/card.toml", sentence: "The card is not readable." },
      ],
    });
    const faults = screen.getByRole("region", { name: HOME_FAULTS_HEADING });
    expect(
      within(faults)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["Zebra: The card is too long.", "The card is not readable."]);
  });

  it("keeps two faults of one document apart", () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    const fault = { domain: "zebradrive", key: "keeper/features.toml" };
    show({
      ...FULL,
      faults: [
        { ...fault, sentence: "“chat” is not a feature." },
        { ...fault, sentence: "“beta” is not a stage." },
      ],
    });
    const faults = screen.getByRole("region", { name: HOME_FAULTS_HEADING });
    expect(within(faults).getAllByRole("listitem")).toHaveLength(2);
    expect(error).not.toHaveBeenCalled();
    error.mockRestore();
  });
});
