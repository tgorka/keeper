/**
 * What can be done with an account of the person's and with all of them, as data (all-in-river E04-REQ-03). The rows of the menu
 * (`account-footer.tsx`) and Options of the map (`accounts-in-options.tsx`) draw the same acts from here.
 *
 * Nothing here signs anybody out, forgets or deletes: such an act asks (`account-dialogs.tsx`), about the account that was pressed,
 * and only the person answers. No surface of an agent's reaches this module (`a2ui-walls.test.ts`).
 */
import {
  LogOut,
  type LucideIcon,
  Minimize2,
  MoonStar,
  QrCode,
  Settings,
  ShieldAlert,
  VenetianMask,
} from "lucide-react";
import { exitFullscreen } from "@/hooks/use-fullscreen";
import { isBeeperAccount } from "@/lib/beeper";
import { logFailure } from "@/lib/failure";
import {
  type AccountVm,
  dndGetGlobal,
  dndSetGlobal,
  incognitoGetAccount,
  incognitoGetGlobal,
  incognitoSetAccount,
  incognitoSetGlobal,
} from "@/lib/ipc/client";
import { accountStore } from "@/lib/stores/account";
import { accountDialogsStore } from "@/lib/stores/account-dialogs";
import { accountsStore } from "@/lib/stores/accounts";
import { addAccountStore } from "@/lib/stores/add-account";
import { incognitoStore } from "@/lib/stores/incognito";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { verificationStore } from "@/lib/stores/verification";

interface Act {
  id: string;
  label: string;
  mark?: LucideIcon;
}

/** One press does it, or opens what asks. */
export interface AccountPress extends Act {
  kind: "press";
  /** A choice that is on or off, and which it is. */
  on?: boolean;
  /** What a lamp beside it says. */
  lamp?: string;
  danger?: boolean;
  run(): void;
}

/** One switch for all accounts: how it stands is asked first, and a press may be refused. */
export interface AccountSwitch extends Act {
  kind: "switch";
  read(): Promise<boolean>;
  /** Rejects where it was not kept; that is in the log then. */
  turn(on: boolean): Promise<void>;
}

/** One of several, for one account. */
export interface AccountChoice extends Act {
  kind: "choice";
  options: readonly { id: string; label: string; value: boolean | null }[];
  read(): Promise<boolean | null>;
  choose(value: boolean | null): Promise<void>;
}

export type AccountAct = AccountPress | AccountSwitch | AccountChoice;

/** What an unverified device's lamp says, on the row trigger and in the menu. */
export const VERIFY_NEEDED_WORD = "Verification needed";
export const ADD_MATRIX_ACCOUNT_LABEL = "Matrix account…";
export const ADD_KEEPER_ACCOUNT_LABEL = "keeper account…";
export const CHANGE_KEEPER_ACCOUNT_LABEL = "Change keeper account…";
/** Settings › Account's "Add a device or a person", reachable from here too. */
export const SHARE_KEEPER_ACCOUNT_LABEL = "Show setup QR code…";

/** Logs, and tells whoever pressed that it was not kept. */
const kept = async (change: Promise<void>, seam: string): Promise<void> => {
  try {
    await change;
  } catch (raw) {
    logFailure(seam)(raw);
    throw raw;
  }
};

export const filterAct = (account: AccountVm, filtered: boolean): AccountPress => ({
  kind: "press",
  id: "filter",
  label: filtered ? `Clear filter for ${account.userId}` : `Filter inbox to ${account.userId}`,
  on: filtered,
  run: () => accountsStore.getState().toggleFilter(account.accountId),
});

export const settingsAct = (needsVerification: boolean): AccountPress => ({
  kind: "press",
  id: "settings",
  label: "Settings",
  mark: Settings,
  lamp: needsVerification ? VERIFY_NEEDED_WORD : undefined,
  run: () => primaryViewStore.getState().setView("settings"),
});

/** To the verification of this device for that account, as the banner's `Verify`. The menu has a lamp on Settings instead. */
export const verifyAct = ({ accountId }: AccountVm): AccountPress => ({
  kind: "press",
  id: "verify",
  label: "Verify this device…",
  mark: ShieldAlert,
  run: () => verificationStore.getState().openFor(accountId),
});

/** What keeper can and cannot sync of a Beeper account; `null` for any other. */
export const coverageAct = (account: AccountVm): AccountPress | null =>
  isBeeperAccount(account)
    ? {
        kind: "press",
        id: "coverage",
        label: "Beeper coverage",
        run: () =>
          accountDialogsStore.getState().ask({ what: "coverage", accountId: account.accountId }),
      }
    : null;

/**
 * Per-Account Incognito, tri-state (Story 8.1): "As by default" (`null`), "On" (`true`), "Off" (`false`). Precedence still
 * resolves in Rust — this only sets the account scope.
 */
export const incognitoAct = ({ accountId }: AccountVm): AccountChoice => ({
  kind: "choice",
  id: "incognito",
  label: "Incognito",
  mark: VenetianMask,
  options: [
    { id: "inherit", label: "As by default", value: null },
    { id: "on", label: "On", value: true },
    { id: "off", label: "Off", value: false },
  ],
  read: () =>
    incognitoGetAccount(accountId).catch((raw: unknown) => {
      logFailure("incognito.getAccount")(raw);
      return null;
    }),
  choose: async (value) => {
    await kept(incognitoSetAccount(accountId, value), "incognito.setAccount");
    // Nudge any open chat for this account to re-read its effective state so the
    // header chip and composer ring reconcile without a room reopen (Story 8.1).
    incognitoStore.getState().bumpPolicyVersion();
  },
});

/** Opens the question; the account goes only by its answer. */
export const signOutAct = ({ accountId }: AccountVm): AccountPress => ({
  kind: "press",
  id: "sign-out",
  label: "Sign out…",
  mark: LogOut,
  danger: true,
  run: () => accountDialogsStore.getState().ask({ what: "sign-out", accountId }),
});

/**
 * Global Do-Not-Disturb (Story 10.2, FR-52). A single app-wide on/off switch: when on, no notification
 * posts on any account/Chat while unread still accrues everywhere.
 */
export const DO_NOT_DISTURB: AccountSwitch = {
  kind: "switch",
  id: "dnd",
  label: "Do not disturb",
  mark: MoonStar,
  read: () =>
    dndGetGlobal().catch((raw: unknown) => {
      logFailure("dnd.getGlobal")(raw);
      return false;
    }),
  turn: (on) => kept(dndSetGlobal(on), "dnd.setGlobal"),
};

let turned = 0;
/** The default for every chat (Story 8.1), under the name it has in Settings › Privacy: an account or a chat may have its own. The chats and the line at the right of the bar follow. */
export const INCOGNITO_BY_DEFAULT: AccountSwitch = {
  kind: "switch",
  id: "incognito-default",
  label: "Incognito by default",
  mark: VenetianMask,
  read: async () => {
    const asked = turned;
    try {
      const on = await incognitoGetGlobal();
      if (asked === turned) incognitoStore.getState().applyGlobal(on);
    } catch (raw) {
      logFailure("incognito.getGlobal")(raw);
    }
    // Where it cannot be read it stays as it was last known, never off by itself.
    return incognitoStore.getState().global;
  },
  turn: async (on) => {
    turned += 1;
    const mine = turned;
    const { global: was, applyGlobal, bumpPolicyVersion } = incognitoStore.getState();
    // That it is on is said at once, that it is off only once it is.
    if (on) applyGlobal(true);
    try {
      await kept(incognitoSetGlobal(on), "incognito.setGlobal");
    } catch (raw) {
      if (mine === turned) applyGlobal(was);
      throw raw;
    }
    if (mine !== turned) return;
    applyGlobal(on);
    bumpPolicyVersion();
  },
};

export const EXIT_FULL_SCREEN: AccountPress = {
  kind: "press",
  id: "exit-fullscreen",
  label: "Exit full screen",
  mark: Minimize2,
  run: () => void exitFullscreen(),
};

/**
 * Which kinds of account can be added (AD-318). The keeper account is one per device, so once there is one the item says it
 * changes it rather than adding a second.
 */
export const addAccountActs = (keeperConfigured: boolean): AccountPress[] => [
  {
    kind: "press",
    id: "add-matrix",
    label: ADD_MATRIX_ACCOUNT_LABEL,
    run: () => addAccountStore.getState().openAddAccount(),
  },
  {
    kind: "press",
    id: "add-keeper",
    label: keeperConfigured ? CHANGE_KEEPER_ACCOUNT_LABEL : ADD_KEEPER_ACCOUNT_LABEL,
    run: () => accountStore.getState().openEntry(),
  },
];

/**
 * The setup QR code of the keeper account, for a phone or another person to scan — the same sheet Settings › Account opens, under
 * the same condition: signed in to one.
 */
export const SHARE_SETUP: AccountPress = {
  kind: "press",
  id: "share",
  label: SHARE_KEEPER_ACCOUNT_LABEL,
  mark: QrCode,
  run: () => accountDialogsStore.getState().ask({ what: "share" }),
};
