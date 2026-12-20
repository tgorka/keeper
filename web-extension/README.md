# keeper web (the browser extension)

- `extension-id` is the pinned Chromium extension id the native-messaging host `keeper-web-host` admits
  (`allowed_origins`, `argv[1]`); `extension-key.txt` is the public key (base64 DER) it is derived from, so a
  test can recompute the id. Both are public: no private key is kept in this repository.
- These are a development key's: E04 S2 replaces both files with the public half of the extension's signing key
  kept in 1Password.
