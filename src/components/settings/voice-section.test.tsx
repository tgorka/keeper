/** The Voice section until its first question is answered (all-in-river, Story 4.5): absent only where keeper said so. */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

const ask = vi.hoisted(() => ({ availability: async (): Promise<unknown> => null }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  voiceAvailability: () => ask.availability(),
  voiceWakeGet: async () => ({
    enabled: false,
    phrase: "hey keeper",
    stopPhrase: "stop",
    locale: "en-US",
    target: "default",
    active: false,
    error: null,
    onDeviceLocales: [],
  }),
  voiceWatch: async () => "sub-1",
  voiceUnwatch: async () => undefined,
  listenVoiceWake: async () => () => {},
  frontendErrorReport: async () => undefined,
}));

import { VOICE_SECTION_NOTE, VoiceSection } from "@/components/settings/voice-section";
import { voiceStore } from "@/lib/stores/voice";

const atFirst = voiceStore.getState();
const settle = () =>
  act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
afterEach(() => {
  cleanup();
  voiceStore.setState(atFirst, true);
});

it("says that it is being read, then that it could not be, and asks again", async () => {
  let fail = () => {};
  ask.availability = () =>
    new Promise((_, no) => {
      fail = () => no(new Error("no answer"));
    });
  let container!: HTMLElement;
  await act(async () => {
    ({ container } = render(<VoiceSection open />));
    await new Promise((done) => setTimeout(done, 0));
  });
  expect(container).toBeEmptyDOMElement();
  await act(async () => {
    await new Promise((done) => setTimeout(done, 320));
  });
  expect(screen.getByText("Reading Voice…")).toBeInTheDocument();
  await act(async () => {
    fail();
    await new Promise((done) => setTimeout(done, 0));
  });
  expect(screen.getByRole("alert")).toHaveTextContent("Voice could not be read.");
  ask.availability = async () => null;
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await new Promise((done) => setTimeout(done, 0));
  });
  await settle();
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.getByText(VOICE_SECTION_NOTE)).toBeInTheDocument();
});

it("stays empty when open is false and cancels a retry if unmounted", async () => {
  const { container, unmount } = render(<VoiceSection open={false} />);
  await act(async () => {
    await new Promise((done) => setTimeout(done, 350));
  });
  expect(container).toBeEmptyDOMElement();
  unmount();

  let resolveRetry!: (v: unknown) => void;
  ask.availability = async () => {
    throw new Error("boom");
  };
  let view!: ReturnType<typeof render>;
  await act(async () => {
    view = render(<VoiceSection open />);
    await new Promise((done) => setTimeout(done, 0));
  });
  expect(screen.getByRole("alert")).toHaveTextContent("Voice could not be read.");
  ask.availability = () =>
    new Promise((ok) => {
      resolveRetry = ok;
    });
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await new Promise((done) => setTimeout(done, 0));
  });
  view.unmount();
  await act(async () => {
    resolveRetry(null);
    await new Promise((done) => setTimeout(done, 0));
  });
  // Retry was cancelled on unmount, so store stays unread/undefined.
  expect(voiceStore.getState().unavailable).toBeUndefined();
});

it("is not there where this build has no voice", async () => {
  ask.availability = async () => ({ kind: "unsupported" });
  let container!: HTMLElement;
  await act(async () => {
    ({ container } = render(<VoiceSection open />));
    await new Promise((done) => setTimeout(done, 0));
  });
  await settle();
  expect(container).toBeEmptyDOMElement();
});
