// shell_e2e/stop.rs: a page that holds the text of a file nobody saved (`src/lib/last-words.ts`), records a
// tone, and says what Rust answered. `E2E.steps` are carried out one after the other.
(async () => {
  await e2e.settled(60000);
  // keeper's own page has opened itself by now; from here on this one speaks for the window.
  await e2e.wait(1500);
  const answer = (name, args) =>
    e2e.invoke(name, args).catch((error) => `error ${JSON.stringify(error)}`);
  const file = { domain: "alpha", entryId: "e-1", nodeId: "n-1", name: "plan.md", baseText: "" };
  let texts = [];
  let asked = null;
  const channel = window.__TAURI_INTERNALS__.transformCallback(async (raw) => {
    const { page, token, keep } = raw.message ?? raw;
    if (E2E.silent) return;
    if (keep) await answer("window_end_keep", { page, token, texts });
    await answer("window_end_said", { page, token });
  });
  await answer("window_end_follow", { channel: `__CHANNEL__:${channel}` });
  const steps = {
    type: async ({ words }) => {
      texts = [{ ...file, text: words }];
      await answer("window_unsaved_files_set", { names: [file.name] });
    },
    // As another window does: keeper's question before a quit names only the main one's files.
    hold: async ({ words }) => {
      texts = [{ ...file, text: words }];
    },
    // The window that comes instead stays: it finds the mark of this one.
    relaunch: async () => {
      if (localStorage.getItem("e2e.relaunched")) return "stays";
      localStorage.setItem("e2e.relaunched", "1");
      return await answer("window_relaunch");
    },
    record: () =>
      answer("recording_audio_start", {
        start: { profileId: "test", title: null, sourceId: null, systemAudio: false },
      }),
    // A start that hangs never answers; what this one does comes with `asked`.
    ask_to_record: async () => {
      asked = steps.record();
    },
    asked: () => asked,
    // The recorder that is a program of its own.
    record_by_sidecar: () =>
      answer("recording_start", {
        target: { kind: "audioOnly" },
        systemAudio: false,
        microphoneEnabled: true,
        microphoneDeviceId: null,
        cameraEnabled: false,
        cameraDeviceId: null,
        metaTitle: null,
        metaParticipants: null,
        metaNote: null,
        metaTags: null,
        metaCustom: null,
      }),
    list: () => answer("search_recordings", { filter: { query: "" } }),
    stop: () => answer("recording_stop"),
    wait: ({ ms }) => e2e.wait(ms),
  };
  for (const step of E2E.steps ?? []) {
    await e2e.say(`${step.do}=${JSON.stringify((await steps[step.do](step)) ?? null)}`);
  }
  await e2e.say("steps=done");
})();
