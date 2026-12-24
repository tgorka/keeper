/** What Settings › About and the Logs stone both say of this device's log (`diagnostics.log_upload`). */

export const LOG_UPLOAD_KEY = "diagnostics.log_upload";
export const LOG_UPLOAD_LABEL = "Send this device's log to your account daily";
export const SEND_LOG_LABEL = "Send log now";

/** What `log_upload::bundle` masks, and no more than that. */
export const LOG_MASKS =
  "your home folder is written as ~, and passwords and tokens in web addresses and sign-in headers as ***";

/** Why "Send log now" is disabled: there is no directory for the log to go to. */
export const SEND_LOG_NEEDS_ACCOUNT =
  "Sign in to an organisation account under Settings › Account to send this device's log.";
