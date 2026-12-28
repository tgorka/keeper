/**
 * A browser gives no focus to what is `inert`, and jsdom does: a test that says where the cursor stands after something was
 * uncovered proves nothing without this. Answers what takes it away again.
 */
export function refuseInertFocus(): () => void {
  const { focus } = HTMLElement.prototype;
  HTMLElement.prototype.focus = function (options) {
    if (this.closest("[inert]") === null) focus.call(this, options);
  };
  return () => {
    HTMLElement.prototype.focus = focus;
  };
}
