// First-run "Skip setup" (epic-daemon-pure-client S5): on the first page the
// window loads, skip setup — "don't open setup when keeper starts" ticked
// unless `E2E.tick` is false — and say which screen follows; on every page,
// say which screen it settled on.
(async () => {
  let first = await e2e.settled(60000);
  await e2e.say(`screen=${first} phase=load text=${e2e.text()}`);
  if (first === "posture" && E2E.skip) {
    // A fresh install's at-rest choice comes before the wizard: keep the default.
    e2e.button("Continue")?.click();
    first = await e2e.until(() => (e2e.screen() !== "posture" ? e2e.screen() : null), 20000);
    await e2e.say(`screen=${first} phase=posture-chosen text=${e2e.text()}`);
  }
  if (first !== "wizard" || !E2E.skip) {
    return;
  }
  const skip = await e2e.until(() => e2e.button("Skip setup"), 10000);
  if (!skip) {
    await e2e.say("screen=wizard phase=no-skip-button");
    return;
  }
  skip.click();
  const dialog = await e2e.until(() => document.querySelector('[role="alertdialog"]'), 10000);
  if (!dialog) {
    await e2e.say(`screen=${e2e.screen()} phase=no-confirm text=${e2e.text()}`);
    return;
  }
  const box = dialog.querySelector('[role="checkbox"]');
  if (E2E.tick !== false && box && box.getAttribute("aria-checked") !== "true") {
    box.click();
    await e2e.until(() => box.getAttribute("aria-checked") === "true", 5000);
  }
  await e2e.wait(300);
  const confirm = e2e.button("Skip setup", dialog);
  if (!confirm) {
    await e2e.say("screen=wizard phase=no-confirm-button");
    return;
  }
  confirm.click();
  for (const after of [500, 2000, 8000]) {
    await e2e.wait(after);
    await e2e.say(`screen=${e2e.screen()} phase=after-${after} text=${e2e.text()}`);
  }
  const stored = await e2e
    .invoke("first_run_setup_skipped_get")
    .catch((e) => `error ${JSON.stringify(e)}`);
  await e2e.say(`skip stored=${JSON.stringify(stored)}`);
})();
