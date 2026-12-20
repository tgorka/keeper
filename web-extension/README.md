# keeper web (the browser extension)

keeper's views in Chromium or Google Chrome (KD/AD-6): a Manifest V3 extension whose page reaches keeper only
through browser native messaging and `keeper-web-host` (`docs/local-api.md` § The browser door). It lists the views
whose contribution says `web: true` and draws no agent panel: those open in keeper's window.

- `extension-id` is the pinned Chromium extension id the native-messaging host `keeper-web-host` admits
  (`allowed_origins`, `argv[1]`); `extension-key.txt` is the public key (base64 DER) it is derived from, so a
  test can recompute the id, and the build writes it into the manifest's `key`, so the unpacked extension has the
  same id. Both are public: no private key is kept in this repository, and `bun run check:secrets` refuses one.
- `manifest.template.json` is the manifest without `version` (from `package.json`) and `key` (from
  `extension-key.txt`); `index.html` is the page. Its code is `src/web/` over `src/lib/core/`.

## Build and load

```sh
bun run build:web-extension   # writes dist-web-extension/
bun run check:web-extension   # builds, then checks MV3, the CSP, the key, the permissions, no agent surface
```

Load it unpacked: `chrome://extensions` → Developer mode → Load unpacked → `dist-web-extension/`, or start the
browser with `--load-extension=$PWD/dist-web-extension`. Its id is `extension-id`. keeper answers it only while
the host's manifest is installed (`programs.keeper.web.enable`, or keeper's own Settings outside Nix) and Settings ›
Agents › Local socket has both the socket and "Let keeper's browser extension use keeper" on.

## Pack a signed `.crx`

The signing key is an RSA private key kept in 1Password only. `pack:web-extension` reads it from the environment
variable `KEEPER_WEB_EXTENSION_KEY`, which `op run` fills for that one command (`.env.1p`); it is never written to
disk or logged:

```sh
op run --env-file=.env.1p -- bun run pack:web-extension
```

It writes `dist-web-extension/keeper-web-<version>.crx` (CRX3, signed RSA-SHA256) and prints its id and version. It
refuses, writing nothing, when the variable is unset or the key's public half derives another id than
`extension-id`.

### Owner step (owed): put the signing key in place

The id pinned today is a development key's, whose private half was discarded (E04 S1), so `pack:web-extension`
refuses every key until this is done once:

1. Create an RSA 2048 key in 1Password (item "keeper web extension", field "private key", PEM), never on disk.
2. Replace `extension-key.txt` with its public half (base64 SPKI DER, one line) and `extension-id` with the id that
   derives, in one commit. `cargo nextest run -p keeper-wire-api` (the id test), `bun run check:web-extension` and
   `nix eval` of the host manifests all follow from these two files.
3. Pack with `op run` as above.

## Install on nixarchy

With home-manager (keeper's `homeManagerModules.default` writes the host manifests):

```nix
programs.keeper.web.enable = true;
programs.chromium = {
  enable = true;
  extensions = [
    {
      id = "<web-extension/extension-id>";
      crxPath = "/path/to/keeper-web-<version>.crx";
      version = "<version>";
    }
  ];
};
```

`crxPath` must be the packed `.crx` signed with the key whose id is `extension-id`. On NixOS without home-manager,
`programs.keeper.web.enable` in keeper's NixOS module writes the host manifests under `/etc`; load the extension
unpacked or through Chromium's policies. Firefox is not served.
