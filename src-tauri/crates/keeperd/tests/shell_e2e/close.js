// shell_e2e/close.rs: in keeper's own page, words come into a field that nobody keeps, and go again. What the page then says that it
// has is its own word (`src/lib/close-edits.ts`), and nothing stands in for it.
(async () => {
  await e2e.settled(60000);
  // keeper's page, and not the browser's word that it found none.
  if (document.getElementById("root") === null) return e2e.say("page=none");
  await e2e.wait(3000);
  const field = document.createElement("textarea");
  document.body.append(field);
  const type = (words) => {
    field.focus();
    field.value = words;
    field.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true }));
  };
  for (const [at, words] of ["", "half a thought", ""].entries()) {
    type(words);
    await e2e.say(`typed=${at}`);
    await e2e.wait(E2E.each);
  }
})();
