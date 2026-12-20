# The native-messaging host manifest of keeper's browser door (KD/AD-6), as
# `keeper_wire_api::browser::manifest` writes it outside Nix: the host's
# absolute `path` and the one pinned extension origin, whose id has one source,
# `web-extension/extension-id`.
{
  self,
  lib,
  host,
}:
let
  extensionId = lib.removeSuffix "\n" (builtins.readFile "${self}/web-extension/extension-id");
  text = builtins.toJSON {
    name = "dev.tgorka.keeper";
    description = "keeper's browser door";
    path = host;
    type = "stdio";
    allowed_origins = [ "chrome-extension://${extensionId}/" ];
  };
in
{
  fileName = "dev.tgorka.keeper.json";
  inherit text;
  # An `environment.etc` / `home.file` entry.
  etc = {
    inherit text;
  };
}
