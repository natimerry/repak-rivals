# GUI

`repak-gui` is default user workflow for Marvel Rivals mods: install, convert, inspect, organize, enable/disable, delete, and launch.

## Capabilities

| Area | Details |
| --- | --- |
| Inputs | `.pak`, IoStore triples (`.pak/.utoc/.ucas`), `.7z`, `.zip`, `.rar`, raw asset folders |
| Conversion | legacy pak -> current output; raw folder -> IoStore; optional obfuscation |
| KawaiiPhysics | ports assets during conversion when `.usmap` configured |
| Hidden materials | patches `LODInfo.DefaultHiddenMaterials` from carrier data during install, or from masks via installed-mod action |
| Management | enable/disable/delete installed mods; list `~mods`; live refresh |
| Organization | search by name/path/category/tag; add/remove tags |
| Inspection | pak metadata, file table, search, copy path/offset/hash, extract where supported |
| Launch | start Marvel Rivals through detected Steam install |

## Main Window

| UI Area | Contains |
| --- | --- |
| Top bar | `File`, `Settings`, `Donate`, mod folder controls, `Install mods`, `Launch Game` |
| Installed mods | mod list, search, category/tag filters, selected mod actions, collapsible package details |
| Package contents | file search, path/offset/size/chunk columns, context actions. Hover over a shortened path to read it in full. |

The counts under **Installed mods** cover the whole library. Search, category, and tag filters
add a separate count of matching mods. Each IoStore set counts as one mod.

## Install Inputs

| Input | GUI behavior |
| --- | --- |
| `.pak` only | legacy pak; can install/copy or repack depending options |
| `.pak` + `.utoc` + `.ucas` | IoStore mod set; copies or repacks depending options |
| `.utoc` / `.ucas` | resolved by same-stem companion files next to it |
| `.7z` / `.zip` / `.rar` | extracted then scanned for supported mod payloads |
| raw folder | converted to IoStore unless mod type routes to pak-only path |

## Install Flow

1. Drag files or folders into the window, click `Install mods` in the top bar, or use `File -> Pack folder`.
2. Confirm each install row is enabled.
3. Check detected category/type.
4. Adjust output name and options.
5. Click `Install mods`. To finish the current mod and cancel the rest, click `Stop after current mod`.
6. Check the results for installed, failed, skipped, and cancelled mods. A failed install shows its reason and the batch continues.

For IoStore inputs installed with `To repak`, progress is split across legacy
extraction and IoStore rebuild. KawaiiPhysics and hidden-material patching run
during the rebuild phase, so the bar should no longer reach 100% immediately
after extraction.

## Install Options

| Option | Meaning |
| --- | --- |
| `Enabled` | include row in install |
| `To repak` | convert legacy pak/IoStore into current output form |
| `Kawaii porter` | apply KawaiiPhysics conversion during install |
| `Patch hidden mats` | patch `LODInfo.DefaultHiddenMaterials` from carrier data during install |
| `Try experimental fixes` | off by default for each IoStore mod. Checking it turns on `To repak` and `Patch hidden mats` for that row. Clearing either turns off experimental fixes. |
| `Obfuscate` | obfuscate generated IoStore containers |
| `Mount point` | pak mount point; usually `../../../` |
| `Path hash seed` | pak path hash seed; usually `00000000` |
| `Compression Algorithm` | compression for generated output |

## Installed Mod Management

| Action | Notes |
| --- | --- |
| Search/filter | name, path, category, character, tag |
| Enable/disable | renames package extensions, e.g. `.pak` <-> disabled extension |
| Delete | removes selected mod and companion `.utoc/.ucas` when present |
| Tags | local metadata for grouping/testing/troubleshooting |
| Extract/convert | available from selected-mod actions; IoStore needs container context |
| Fix KawaiiPhysics | right-click an installed IoStore mod; ports KawaiiPhysics only |
| Patch Hidden Materials | right-click an installed IoStore mod; patches `DefaultHiddenMaterials` using the selected mode |
| Try experimental fixes | right-click an installed IoStore mod to run Auto and experimental repairs once, in place. Honors `Make backups` and ignores the mask selector. |

## Hidden-material modes in the right-click menu:

| Mode | Meaning |
| --- | --- |
| `Auto` | read `LODHiddenMaterials` carrier data and inject `DefaultHiddenMaterials`; supports `MaterialTagPlugin` and `RivalsMeshMaterialManager` / `HiddenMaterialsAssetUserData` carriers |
| `Default` | use the built-in mask preset `0x0FFF0000,0x0FFF0000,0x0EFB0000` |
| `Custom` | show a mask text box and `Creator` button; accepts decimal or `0x` hex masks separated by comma, semicolon, or pipe |

### Scan for experimental fixes

Scanning reads IoStore mods without installing or repacking them. It requires the game's
Paks folder and a `.usmap` file.

- **Installed mods:** Use `Scan library for fixes` to include all IoStore mods, even disabled
  ones. For a subset, Ctrl-click individual mods or Shift-click a range, then choose
  `Run fix…` → `Scan selected`. Right-click one mod to scan it individually.
- **Install mods:** Use `Scan checked mods for fixes` after choosing files or dropping an
  archive. Applying the results sets the experimental option for the checked candidates
  and clears it for the other scanned mods. The install list stays checked as before.

Candidates have a recoverable link or a verified moved-texture redirect. Expand **Details**
to review other changes, such as slot names, tags, visibility, or unresolved imports.
Those differences alone do not select a mod. Failed scans are listed separately.

Uncheck any candidates you want to skip. `Select in library` changes the selection only;
choose `Try experimental fixes` to run the full repair, including the listed mesh changes.

### Try experimental fixes

This per-mod action requires the game Paks and a mapping file. It compares each `SK_*` mesh
with the base-game mesh at the same path, when available.
Slots are matched by slot name, then by material, then by name with the `MI_` prefix and numeric
ids removed (`MI_1052001_Head` matches `MI_1052303_Head`), then by MaterialTag tags.

| Fix | When |
| --- | --- |
| Mod-local materials and textures | a broken import has a unique match among the mod's own exports, based on surviving paths and slot or parameter names |
| Folder-only material imports | the recorded folder has a unique matching material with the original public export hash |
| Missing materials | a placeholder import has a matching base-game slot; use that slot's material |
| `DefaultHiddenMaterials` | the array is missing or the wrong length; it is written with one entry per mod slot, using the vanilla flags |
| MaterialTag slot tags | a matched slot has no tags but the vanilla slot does |
| Slot names | a slot matched by material uses a different name than vanilla; it is renamed to the vanilla name |

For moved textures, Repak checks whether a game material now uses a shared texture instead of
one supplied by the mod. For an unambiguous match on the same skin or a material referenced by
the mod's mesh, it adds the game material to the **same mod**, redirecting the import to the
mod texture. It skips materials the mod already supplies. The export data is copied unchanged.

Repak checks the rebuilt IoStore before replacing files. If a package would be lost or a new
object import would point at `/Engine/UnknownPackage`, the repair stops. Pre-existing broken
references can remain when there is insufficient information to recover them.

Texture move data: [Mods No Worky, `moved-textures.tsv.gz`](https://github.com/0xSaturno/mods-no-worky/blob/e371e1fa8bbc694dbb14696b08c23570b4c9a4ab/src/ModFixer.Core/Data/moved-textures.tsv.gz)
([GPL-3.0](../LICENSE-GPL)), included unchanged in `repak-gui/src/install_mod/`.

### Mask format

`DefaultHiddenMaterials` is a boolean array. Each material slot gets one boolean:

| Value | Meaning |
| --- | --- |
| `true` | material slot is hidden by default |
| `false` | material slot is visible by default |

Each mask is a `u64` bitfield for one LOD. Bit `0` controls material slot `0`,
bit `1` controls material slot `1`, and bit `2` controls material slot `2`.
A bit value of `1` writes `true`; a bit value of `0` writes `false`.
Slots `0` through `63` can be controlled directly.

Masks may be written in decimal or hexadecimal form. Separate multiple masks with commas.
```
0x0FFF0000,0x0FFF0000,0x0EFB0000
```
### LOD behavior
| Mask position | Applied to |
| ------------- | ---------- |
| First mask    | LOD 0      |
| Second mask   | LOD 1      |
| Third mask    | LOD 2      |
| ...           | ...        |

If fewer masks are provided than the asset has LODs, the final mask is reused for all remaining LODs.

The bitmap creator builds this string for you. In `Custom`, click `Creator`,
set the slot count, check the slots that should be `true`/hidden, and click
`Apply`.


## KawaiiPhysics Mapping

KawaiiPhysics porting and hidden-material patching need a `.usmap`.

| Menu | Action |
| --- | --- |
| `File -> Select Mapping file` | set mapping |
| `File -> Clear Mapping file` | clear mapping |

If `Kawaii porter` or `Patch hidden mats` is enabled without mapping, install blocks until mapping is selected.

## Recommended Workflows

Downloaded archive:

```text
Open GUI -> confirm ~mods -> drag archive -> review rows/options -> install -> launch game
```

Raw asset folder:

```text
File -> Pack folder -> select folders -> review names/options -> install
```

Conflict testing:

```text
Tag related mods -> filter by tag -> disable/enable groups -> launch game
```
