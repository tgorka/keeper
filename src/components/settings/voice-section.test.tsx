/** The Voice section until its first question is answered (all-in-river, Story 4.5): absent only where keeper said so. */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

const ask = vi.hoisted(() => ({ availability: async (): Promise<unknown> => null }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  voiceAvailability: () => ask.availability(),
  voiceWakeGet: async () => {
    throw new Error("no wake here");
  },
}));

import { VOICE_SECTION_NOTE, VoiceSection } from "@/components/settings/voice-section";
import { voiceStore } from "@/lib/stores/voice";

const atFirst = voiceStore.getState();
afterEach(() => voiceStore.setState(atFirst, true));

it("says that it is being read, then that it could not be, and asks again", async () => {
  let fail = () => {};
  ask.availability = () =>
    new Promise((_, no) => {
      fail = () => no(new Error("no answer"));
    });
  const { container } = render(<VoiceSection open />);
  expect(container).toBeEmptyDOMElement();
  expect(await screen.findByText("Reading Voice…")).toBeInTheDocument();
  await act(async () => fail());
  expect(screen.getByRole("alert")).toHaveTextContent("Voice could not be read.");
  ask.availability = async () => null;
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  });
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.getByText(VOICE_SECTION_NOTE)).toBeInTheDocument();
});

it("is not there where this build has no voice", async () => {
  ask.availability = async () => ({ kind: "unsupported" });
  const { container } = render(<VoiceSection open />);
  await act(async () => {});
  expect(container).toBeEmptyDOMElement();
});
