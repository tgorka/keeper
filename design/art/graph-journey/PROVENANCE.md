# Provenance of the river journey's art

The eleven images in this folder are the river journey's art (journey spine RJ/AD-9, invariant
INV-17): the seven original scene/cut-out sources from 2026-12-18/19 plus the four Spike sprite
sheets from 2026-12-21, kept here byte for byte. What keeper ships is derived from them by
`scripts/journey-art.sh` into `src/assets/graph-journey/`; the files here are not bundled.

## Sources

`check:art-provenance` and `scripts/journey-art.sh` read the sha256 column of this table: a source
whose bytes differ from it fails the check and stops the derivation before it writes anything.

| Source | Size | sha256 | C2PA `c2pa.created` (UTC) | C2PA manifest |
| --- | --- | --- | --- | --- |
| `bend.png` | 1672×941 | `da68712e917f57d99b0b1292dc0d9ab034ef3b53f797dfdd6e131d9da0c0ea4a` | 2026-12-19T09:15:42Z | `urn:c2pa:2795d344-eb6f-4144-959a-4682bafa33c2` |
| `bridge.png` | 1672×941 | `a6a4f4f74db873e4206fac19086cc105f9b8e5bc892d4940bfbfd8f4a7e22b2d` | 2026-12-19T09:16:56Z | `urn:c2pa:39cd920f-462b-481f-879a-a5e6d2cd8d66` |
| `falls.png` | 1672×941 | `8511da528712120dcc5aadf78fcbdd5d79dad8987a53f28d869bc40b9d0867ac` | 2026-12-19T09:17:57Z | `urn:c2pa:925fdf3c-c46a-48e5-95d5-55d56af74672` |
| `river-rocks.png` | 1672×941 | `cfde1a2cda7c94ab47af8485a6c7f0b1c7d0108b75c7d73468e6b7c931361f41` | 2026-12-19T09:43:01Z | `urn:c2pa:6f71af05-d309-4d03-ac7c-12df647259b6` |
| `calico.png` | 2172×724 | `71c3eee020f5a541b86cbbcad46c9117876c01fed3d4ffc71bcbcf21b6eb1c26` | 2026-12-19T09:43:55Z | `urn:c2pa:f5c41bf8-095e-434f-8ba3-5033731760ed` |
| `outcrops.png` | 1254×1254 | `b162444bcfd56d0dbdac5dc250a16300379635851db39a4dcb8a2786329d5446` | 2026-12-19T09:46:19Z | `urn:c2pa:e920c9db-7193-432a-8560-c7f381502868` |
| `forest-floor.png` | 1672×941 | `3543f846a6f229841cb383c6e2b9b3a93640effbf3a9f454faeb78058dc7270a` | 2026-12-19T09:52:17Z | `urn:c2pa:3bd87d3b-ce70-449c-8b1e-a24c62ae6f2b` |
| `spike-poses.png` | 1254×1254 | `c7f7af7a48406d2228f4b23624177586480334768bf4e0ac6fd7a0f6c4e2dff7` | 2026-12-21 | `urn:c2pa:fc854e44-f04e-4d26-a4bd-bba98f944151` |
| `spike-walk.png` | 1254×1254 | `d143994224edc5b73ebdc15ad9ec0ec6379b61a0197e0f10d8a9fa64209b68d1` | 2026-12-21 | `urn:c2pa:b079a051-f775-4411-a28e-afae44e6058b` |
| `spike-leap.png` | 1536×1024 | `760afb110dec1673220abcb130f163c4d3e6e71633aa3d274de66ff02496d18f` | 2026-12-21 | `urn:c2pa:12f34176-171e-448a-92e3-cea29c6d55c5` |
| `spike-pine.png` | 2172×724 | `97c40ea1991165961e9ce1c2d38dd854c28534a304b4ec4f6d44b6260cb951e0` | 2026-12-21 | `urn:c2pa:496fe19d-1d6a-43a8-b727-9c064ff23318` |

The first seven files equal, sha256 for sha256, outputs in the generator's folder for the
2026-12-18/19 design thread (`~/.codex/generated_images/01a28c1f-fcb6-7ff0-bd3a-0826781db1c1/`);
the four Spike sheets equal, sha256 for sha256, outputs generated on 2026-12-21 for this project.

## Generator

- Generated with the Codex built-in image generator, from the prompts below, on 2026-12-19 (UTC)
  in the design thread that ran 2026-12-18/19 for this project.
- Evidence: every source carries the generator's own signed C2PA manifest (PNG chunk `caBX`):
  claim generator "OpenAI Media Service API", `softwareAgent` "ChatGPT", version "gpt-image",
  `digitalSourceType` `trainedAlgorithmicMedia`, signed by "OpenAI OpCo, LLC" through the SSL.com
  C2PA intermediate CA. The creation times and manifest ids are in the table above. The manifests
  stay in the source files and in the landscape PNG fallbacks, which are the source bytes; every
  other derived file drops them.

## Prompts

- [`prompts-riverlight.md`](prompts-riverlight.md) — the four sprite sheets (river rocks, outcrops,
  calico, forest floor) and, repeated, the three landscapes.
- [`prompts-journey.md`](prompts-journey.md) — the three landscapes (bend, bridge, falls).
- [`prompts-spike.md`](prompts-spike.md) — Spike's four sprite sheets (`spike-poses`, `spike-walk`,
  `spike-leap`, `spike-pine`), generated 2026-12-21 with OpenAI ImageGen from owner-supplied pet
  photographs (not included in the repository) and `bend.png` art direction.

All three are the threads' prompts files, verbatim.

## Reference inputs

As the prompts files record them. Every image given to the generator as a reference was either an
earlier output of this same set or the project owner's own pet photographs (never committed to the
repository). No third-party copyrighted image was an input.

| Output | Reference images given to the generator |
| --- | --- |
| `bend.png` | none named (the first scene of the series) |
| `bridge.png` | `bend.png` |
| `falls.png` | `bridge.png` |
| `river-rocks.png` | `bend.png` |
| `calico.png` | `bend.png` |
| `outcrops.png` | `bend.png` and `river-rocks.png` (the first rock sheet) |
| `forest-floor.png` | "the reference": a landscape of this set |
| `spike-poses.png` | owner's own photographs of Spike (not in repository) and `bend.png` art direction |
| `spike-walk.png` | owner's own photographs of Spike (not in repository) and `bend.png` art direction |
| `spike-leap.png` | owner's own photographs of Spike (not in repository) and `bend.png` art direction |
| `spike-pine.png` | `bend.png` art direction and palette reference |

Omarchy's Osaka Jade theme was a **textual** style reference only — the prompts ask for "the colors
and calm of a dark Osaka Jade Linux wallpaper". No pixel of it, or of any other wallpaper, was an
input. Where `prompts-journey.md` says the theme "provided visual inspiration", that inspiration
reached the generator only as the prompt's words; no image of the theme was given.

## Terms and licence

- The generator's terms, read 2026-12-19:
  - OpenAI Europe Terms of Use, https://openai.com/policies/eu-terms-of-use/ (EEA, Switzerland and
    the UK; updated 2026-01-16);
  - OpenAI Terms of Use for the rest of the world, https://openai.com/policies/row-terms-of-use/
    (effective 2026-01-01).

  Both say that, as between the user and OpenAI and to the extent permitted by law, the user owns
  the Output, and: "We hereby assign to you all our right, title, and interest, if any, in and to
  Output". The assignment does not extend to other users' output.
- Licence: all eleven sources, all three prompts files and every file derived from them ship in
  keeper's repository under the **Apache License, Version 2.0** (`LICENSE`), as part of keeper's
  own design assets (decisions of 2026-12-19 and 2026-12-21, journey spine RJ/AD-9). keeper's
  `NOTICE` points here.

## Derivation

`scripts/journey-art.sh` (re-entering `nix develop .#art` for `avifenc` from libavif and `cwebp`
from libwebp, both pinned by `flake.lock`) runs `scripts/journey-art.ts`:

1. verifies every source against the sha256 table above, and refuses before writing anything when
   one differs;
2. slices the sheets on an equal grid — river rocks 2×2, outcrops 2×2, forest floor 2×2, calico
   3×1 — into eight boulders, four floor strips and three calico poses; a cut line that crosses
   art stops the run;
3. defringes each cut-out: alpha under 8/255 (the generator's red, green and yellow matte residue)
   becomes 0, alpha is eroded by one pixel, rim pixels within 2 px of transparency take the mean
   colour of the solid art within 2 px, and colour is carried 4 px under transparency so a lossy
   encoder cannot pull a halo back in; then trims each cut-out to its alpha bounds. Beyond that rim
   cleanup (the one-pixel erosion, rim colour taken from adjacent solid art) no pixel is repainted,
   recoloured or regenerated;
4. encodes landscapes as AVIF and WebP at 1672 and 1024 wide and PNG at 1672 (the source file
   itself), and cut-outs as AVIF and WebP with alpha at natural and half size and PNG at natural
   size (AVIF `-q 55 -s 4 -j 1 -y 444`, cut-outs `--qalpha 80`; WebP `-q 72 -m 6`, cut-outs
   `-alpha_q 90`; smaller sizes by alpha-weighted area averaging);
5. writes `src/assets/graph-journey/assets.json`: per file its width, height, bytes, sha256, source
   and source sha256, and the encoders' versions.

`bun run check:art-provenance` holds the derived folder to this record (every file a manifest row,
every row's bytes and source digest true, no halo on any cut-out's PNG), and
`bun run check:journey-chunks` keeps the art and the journey's code out of keeper's initial chunks
and reports their budgets.
