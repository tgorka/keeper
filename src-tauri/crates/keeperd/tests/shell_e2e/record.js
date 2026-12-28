// shell_e2e/stop.rs: stand in for the page that keeps unsaved text (`src/lib/close-report.ts`), record a
// tone, and say what Rust answered. `E2E.steps` are carried out one after the other.
(async () => {
  await e2e.settled(60000);
  // keeper's own page has opened itself by now; from here on this one speaks for the window.
  await e2e.wait(1500);
  const answer = (name, args) =>
    e2e.invoke(name, args).catch((error) => `error ${JSON.stringify(error)}`);
  let asked = null;
  let opened = null;
  let seq = 100;
  let version = 0;
  // Everything this page writes is of the turn it began in.
  let began = 0;
  const report = ({ seq, turn = began, texts = [], ended = [] }) =>
    answer("window_report_edits", {
      report: {
        page: opened.page,
        seq,
        turn,
        files: texts.length,
        drafts: 0,
        kinds: [],
        texts,
        ended,
      },
    });
  // Another turn: this page has nothing of it, and says so.
  const look = async () => {
    const before = opened.turn;
    opened = await answer("window_edits_look", { page: opened.page });
    if (opened.turn === before) return;
    seq += 1;
    await e2e.say(`now=${JSON.stringify(opened)}`);
    await report({ seq, turn: opened.turn });
    await e2e.say("told=anew");
  };
  const channel = window.__TAURI_INTERNALS__.transformCallback(async (raw) => {
    const word = raw.message ?? raw;
    if (word.kind === "look") return look();
    if (E2E.silent) return;
    if (word.kind === "count") {
      const { page, token } = word;
      return answer("window_edits_counted", { page, token, turn: began, files: 0, drafts: 0 });
    }
    await answer("window_edits_told", { page: word.page, token: word.token, all: true });
  });
  const steps = {
    report,
    type: ({ words }) => {
      version += 1;
      seq += 1;
      const file = { domain: "alpha", entryId: "e-1", nodeId: "n-1", name: "plan.md" };
      return report({ seq, texts: [{ id: "t-1", version, ...file, text: words, baseText: "" }] });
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
  opened = await answer("window_edits_open", { channel: `__CHANNEL__:${channel}` });
  began = opened.turn;
  await report({ seq: 1 });
  await e2e.say(`kept=${JSON.stringify(opened)}`);
  for (const step of E2E.steps ?? []) {
    await e2e.say(`${step.do}=${JSON.stringify((await steps[step.do](step)) ?? null)}`);
  }
  await e2e.say("steps=done");
})();
