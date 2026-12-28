/** Home (makidrive home, E01-REQ-05, P1-REQ-01..08, INV-2, INV-3): every part of `HomeVm`, in a person's words. */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const openKeeperLink = vi.hoisted(() => vi.fn());
vi.mock("@/lib/links/open-link", () => ({ openKeeperLink }));

const homeChoose = vi.hoisted(() => vi.fn());
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return { ...actual, homeChoose };
});

import {
  HOME_DEVICE_HEADING,
  HOME_FAULTS_HEADING,
  HOME_VISIBILITY_NOTE,
} from "@/components/home/home-choices";
import { HOME_NO_DRIVES_SENTENCE, HomePane } from "@/components/home/home-pane";
import type { HomeVm } from "@/lib/ipc/client";
import { homeStore } from "@/lib/stores/home";
import { homeChoices, homeVm } from "@/test/home-vm";

const FULL = homeVm({
  channel: "nightly",
  channelFrom: { kind: "device", domain: "alpha" },
  drives: [
    {
      domain: "alpha",
      displayName: "Ana",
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

const FEATURES: HomeVm["features"] = [
  {
    id: "notes",
    title: "Notes",
    stage: "latest",
    shown: true,
    locked: false,
    from: { kind: "organisation", domain: "makidrive" },
  },
  {
    id: "graph",
    title: "Graph",
    stage: "nightly",
    shown: false,
    locked: false,
    from: { kind: "group", domain: "zebradrive" },
  },
  {
    id: "bridges",
    title: "Bridges",
    stage: "off",
    shown: false,
    locked: false,
    from: { kind: "you", domain: "alpha" },
  },
  {
    id: "settings",
    title: "Settings",
    stage: "latest",
    shown: true,
    locked: false,
    from: { kind: "default", domain: null },
  },
  {
    id: "messages",
    title: "Messages",
    stage: "off",
    shown: false,
    locked: true,
    from: { kind: "organisation", domain: "makidrive" },
  },
];

const EDITABLE = homeVm({
  ...FULL,
  channel: "latest",
  channelFrom: { kind: "organisation", domain: "makidrive" },
  features: FEATURES,
  choices: homeChoices({
    channels: { allowed: true, reason: null, status: null },
    features: { allowed: true, reason: null, status: null },
    featureOwn: [{ id: "bridges", all: "off", device: null }],
  }),
});

const show = (home: HomeVm) => {
  homeStore.getState().applyHome(home);
  return render(<HomePane />);
};

beforeEach(() => {
  homeStore.getState().reset();
  openKeeperLink.mockReset().mockResolvedValue(true);
  homeChoose.mockReset().mockResolvedValue({ accepted: true, sentence: null, file: null });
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
      features: FEATURES,
      hiddenViews: ["graph"],
      faults: [{ domain: "zebradrive", key: "keeper/features.toml", sentence: "Not read." }],
    });
    const names = [...container.querySelectorAll("[aria-label]")].map((node) =>
      node.getAttribute("aria-label"),
    );
    expect(`${container.textContent} ${names.join(" ")}`).not.toMatch(
      /alpha|zebradrive|antdrive|makidrive|\.toml|\.md|\bgraph\b/,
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
    fireEvent.click(screen.getByRole("button", { name: "Start here, Ana" }));
    await waitFor(() =>
      expect(openKeeperLink).toHaveBeenCalledExactlyOnceWith(
        "keeper://d/alpha/path/00-start/READ%20ME.md",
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
    const region = screen.getByRole("region", { name: HOME_DEVICE_HEADING });
    expect(region).toHaveTextContent("Nightly");
    expect(region).toHaveTextContent("Set for this device");
  });

  it.each<[HomeVm["channelFrom"], string]>([
    [{ kind: "default", domain: null }, "keeper's default"],
    [{ kind: "organisation", domain: "makidrive" }, "Set by Makispace"],
    [{ kind: "group", domain: "zebradrive" }, "Set by Zebra"],
    [{ kind: "group", domain: "gonedrive" }, "Set by one of your groups"],
    [{ kind: "you", domain: "alpha" }, "Set by you"],
  ])("%o", (from, words) => {
    const text = says(from);
    expect(text).toContain("Latest");
    expect(text).toContain(words);
  });
});

describe("choosing channel and features (P1-REQ-01..08, INV-2)", () => {
  it("shows plain-English stage words, sources, and INV-2 note (never latest/nightly/off)", () => {
    show(EDITABLE);
    const device = screen.getByRole("region", { name: HOME_DEVICE_HEADING });
    expect(device).toHaveTextContent(HOME_VISIBILITY_NOTE);
    // Stage labels in plain English (never raw latest/nightly/off tokens).
    const notesSelect = screen.getByRole("combobox", { name: "Notes" });
    expect(
      within(notesSelect)
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual(["Shown", "Shown on nightly only", "Hidden"]);
    expect(device.textContent).not.toMatch(/\blatest\b|\boff\b/);
    // Sources in plain English.
    expect(device).toHaveTextContent("Set by Makispace");
    expect(device).toHaveTextContent("Set by Zebra");
    expect(device).toHaveTextContent("Set by you");
  });

  it("lets the person choose scope (all devices vs this device) and calls homeChoose", async () => {
    show(EDITABLE);
    // Default scope is all devices.
    const allRadio = screen.getByRole("radio", { name: "All my devices" });
    const deviceRadio = screen.getByRole("radio", { name: "This device" });
    expect(allRadio).toBeChecked();
    expect(deviceRadio).not.toBeChecked();

    fireEvent.change(screen.getByRole("combobox", { name: "Channel" }), {
      target: { value: "nightly" },
    });
    await waitFor(() =>
      expect(homeChoose).toHaveBeenCalledWith({
        kind: "channel",
        scope: "all",
        channel: "nightly",
      }),
    );

    fireEvent.click(deviceRadio);
    expect(deviceRadio).toBeChecked();

    fireEvent.change(screen.getByRole("combobox", { name: "Notes" }), {
      target: { value: "off" },
    });
    await waitFor(() =>
      expect(homeChoose).toHaveBeenCalledWith({
        kind: "feature",
        feature: "notes",
        scope: "device",
        stage: "off",
      }),
    );
  });

  it("lets the person take a choice back (P1-REQ-04)", async () => {
    show({
      ...EDITABLE,
      channelFrom: { kind: "device", domain: "alpha" },
      choices: homeChoices({
        channels: { allowed: true, reason: null, status: null },
        features: { allowed: true, reason: null, status: null },
        channelDevice: "nightly",
        featureOwn: [{ id: "bridges", all: "off", device: null }],
      }),
    });

    fireEvent.click(screen.getByRole("button", { name: "Reset Bridges" }));
    await waitFor(() =>
      expect(homeChoose).toHaveBeenCalledWith({
        kind: "feature",
        feature: "bridges",
        scope: "all",
        stage: null,
      }),
    );

    fireEvent.click(screen.getByRole("radio", { name: "This device" }));
    fireEvent.click(screen.getByRole("button", { name: "Reset channel" }));
    await waitFor(() =>
      expect(homeChoose).toHaveBeenCalledWith({
        kind: "channel",
        scope: "device",
        channel: null,
      }),
    );
  });

  it("shows locked features, Settings, and disallowed channels without controls (P1-REQ-05)", () => {
    show({
      ...EDITABLE,
      channelsAllowed: ["latest"],
    });
    expect(screen.queryByRole("combobox", { name: "Channel" })).toBeNull();
    expect(screen.queryByRole("combobox", { name: "Messages" })).toBeNull();
    expect(screen.queryByRole("combobox", { name: "Settings" })).toBeNull();
    expect(screen.getByRole("combobox", { name: "Notes" })).toBeInTheDocument();
  });

  it("never passes this device's value off as the one for all devices", () => {
    const byDevice = { kind: "device", domain: "alpha" } as const;
    show({
      ...EDITABLE,
      channel: "nightly",
      channelFrom: byDevice,
      features: FEATURES.map((feature) =>
        feature.id === "notes" ? { ...feature, stage: "off", from: byDevice } : feature,
      ),
      choices: homeChoices({
        channels: { allowed: true, reason: null, status: null },
        features: { allowed: true, reason: null, status: null },
        channelDevice: "nightly",
        featureOwn: [{ id: "notes", all: null, device: "off" }],
      }),
    });
    expect(screen.getByRole("combobox", { name: "Channel" })).toHaveDisplayValue("Not chosen");
    expect(screen.getByRole("combobox", { name: "Notes" })).toHaveDisplayValue("Not chosen");
    expect(screen.getByText("Set for this device: Hidden")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("radio", { name: "This device" }));
    expect(screen.getByRole("combobox", { name: "Channel" })).toHaveDisplayValue("Nightly");
    expect(screen.getByRole("combobox", { name: "Notes" })).toHaveDisplayValue("Hidden");
  });

  it("leaves out a feature that has no view yet: choosing it would change nothing", () => {
    show({
      ...EDITABLE,
      features: FEATURES.map((feature) =>
        feature.id === "messages" ? { ...feature, locked: false } : feature,
      ),
    });
    expect(screen.queryByText("Messages")).toBeNull();
  });

  it("shows no delegation reason before trying and renders no controls (P1-REQ-06)", () => {
    show({
      ...EDITABLE,
      choices: homeChoices({
        channels: {
          allowed: false,
          reason:
            "You may not change your channel. The operator of your keeper server can allow it.",
          status: null,
        },
        features: {
          allowed: false,
          reason:
            "You may not change your features. The operator of your keeper server can allow it.",
          status: null,
        },
      }),
    });
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(screen.queryByRole("radio")).toBeNull();
    expect(screen.getByText(/You may not change your channel\. The operator/)).toBeInTheDocument();
    expect(screen.getByText(/You may not change your features\. The operator/)).toBeInTheDocument();
  });

  it("shows offline waiting and server refusal statuses (P1-REQ-07)", () => {
    const { unmount } = show({
      ...EDITABLE,
      choices: homeChoices({
        channels: { allowed: true, reason: null, status: null },
        features: {
          allowed: true,
          reason: null,
          status: {
            state: "waiting",
            sentence: "Waiting. It is published when this device is online.",
          },
        },
      }),
    });
    expect(
      screen.getByText("Waiting. It is published when this device is online."),
    ).toBeInTheDocument();
    unmount();

    show({
      ...EDITABLE,
      choices: homeChoices({
        channels: { allowed: true, reason: null, status: null },
        features: {
          allowed: true,
          reason: null,
          status: {
            state: "refused",
            sentence: "Not published. The server did not accept this change.",
          },
        },
      }),
    });
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Not published. The server did not accept this change.",
    );
  });

  it("points at the unpublished settings file and opens it on click (P1-REQ-08)", async () => {
    homeChoose.mockResolvedValueOnce({
      accepted: false,
      sentence:
        "Not changed. settings/alpha-features.toml has changes that are not published yet. Open it and save to publish them first.",
      file: { domain: "alpha", path: "settings/alpha-features.toml" },
    });
    show(EDITABLE);
    fireEvent.change(screen.getByRole("combobox", { name: "Notes" }), {
      target: { value: "off" },
    });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("settings/alpha-features.toml");
    fireEvent.click(screen.getByRole("button", { name: "Open settings file" }));
    await waitFor(() =>
      expect(openKeeperLink).toHaveBeenCalledExactlyOnceWith(
        "keeper://d/alpha/path/settings/alpha-features.toml",
      ),
    );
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
