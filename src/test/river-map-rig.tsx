/**
 * The real River over the fixture's three drives, with places from a port in memory: what the tests
 * of `graph-journey/places` drive (epic-journey-places).
 */
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { vi } from "vitest";
import type { PlacesDoc } from "@/components/graph-journey/places/contract";
import RiverView from "@/components/graph-journey/river-view";
import type { JourneyShell } from "@/components/graph-journey/shell-port";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { RIVER_DRIVES, RIVER_IDS } from "../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../dev/river-places-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../dev/river-transport";

export const NOTES = nodeLink("tgdrive", RIVER_IDS.notes);

export function rig(options: RiverTransportOptions = {}) {
  const transport = riverTransport({
    domains: RIVER_DRIVES,
    ...options,
    answer: (operation, input) => {
      const own = options.answer?.(operation, input);
      if (own !== undefined || operation !== "link.resolve") return own;
      const [, domain, node] =
        /^keeper:\/\/d\/([^/]+)\/node\/(.+)$/.exec((input as { link: string }).link) ?? [];
      return { kind: "node", server: RIVER_DRIVES[0].server, domain, node };
    },
  });
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

export const NO_PINS: PlacesDoc = { pins: [null, null, null, null, null], searches: [], seen: {} };

export function shellWith(port: ReturnType<typeof placesPort> | undefined): JourneyShell {
  return {
    openWindow: vi.fn(async () => "opened"),
    LeafViewer: () => null,
    places: port,
  };
}

export async function opened({
  places = placesFixture(0),
  doc = docFixture(0) as PlacesDoc | null,
  port = placesPort(places, doc) as ReturnType<typeof placesPort> | undefined,
  shell = {} as Partial<JourneyShell>,
} = {}) {
  const view = render(<RiverView shell={{ ...shellWith(port), ...shell }} />);
  await screen.findByRole("list", { name: "All drives entries" });
  return { port: port as ReturnType<typeof placesPort>, view };
}

export const river = () =>
  document.querySelector<HTMLElement>('[data-place="river"]') as HTMLElement;
export const crumbs = () =>
  within(screen.getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((item) => item.textContent);
export const flags = () => screen.getByRole("group", { name: "Pinned places" });
export const goTo = (name: string) =>
  fireEvent.click(within(flags()).getByRole("button", { name: new RegExp(`^Go to ${name}`) }));
/** The two arrows before the path: the left bank may say `Back to` as well. */
const steps = () =>
  document.querySelectorAll<HTMLButtonElement>(
    ".journey-visits .journey-visit",
  ) as NodeListOf<HTMLButtonElement>;
export const back = () => steps()[0];
export const forward = () => steps()[1];
export const enter = async (name: string) => {
  const stone = [...document.querySelectorAll<HTMLElement>('[data-place="right"]')].find(
    (el) => el.querySelector(".journey-title-text")?.textContent === name,
  );
  fireEvent.click(stone?.querySelector("[data-stone-button]") as HTMLElement);
  await screen.findByRole("list", { name: `${name} entries` });
};

/** Let what is under way go on for a moment. */
export const settle = (ms = 60) =>
  act(async () => {
    await new Promise((done) => setTimeout(done, ms));
  });

export const pressStone = (name: string) => {
  const stone = [...document.querySelectorAll<HTMLElement>('[data-place="right"]')].find(
    (el) => el.querySelector(".journey-title-text")?.textContent === name,
  );
  fireEvent.click(stone?.querySelector("[data-stone-button]") as HTMLElement);
};
export const goHome = async () => {
  const path = screen.getByRole("navigation", { name: "Breadcrumb" });
  fireEvent.click(within(path).getByRole("button", { name: "All drives" }));
  await screen.findByRole("list", { name: "All drives entries" });
};
export const answer = () => document.querySelector<HTMLElement>("[data-search-answer]");
export const altLeft = (from: Element = river()) =>
  fireEvent.keyDown(from, { key: "ArrowLeft", code: "ArrowLeft", altKey: true });

type Asked = Record<string, unknown> & { focus?: string; budget?: number };

/** Holds back the answers `held` names from `shut` until `open`: keeper on a slow day. */
export function gate(held: (operation: string, input: Asked) => boolean) {
  let closed = false;
  let waiting: (() => void)[] = [];
  let through: RiverTransport | null = null;
  return {
    /** The rig over this gate. */
    rig(options: RiverTransportOptions = {}) {
      through = rig({
        ...options,
        answer: (operation, input) => {
          if (!closed || !held(operation, input as Asked))
            return options.answer?.(operation, input);
          return new Promise((resolve, reject) => {
            waiting.push(() => {
              through?.call(operation, input).then(resolve, reject);
            });
          });
        },
      });
      return through;
    },
    shut() {
      closed = true;
    },
    held: () => waiting.length,
    async open() {
      closed = false;
      const all = waiting;
      waiting = [];
      for (const go of all) go();
      await settle();
    },
  };
}
