# Changelog

## Version 4.3.0

### Memory use
- Fix Repak keeping several GB of RAM after scanning, fixing or installing mods. The memory is now released a few seconds after the work finishes.
- Fix damaged assets making Repak reserve several GB while reading a few bytes of data.
- Use less memory for the game's file list that Repak keeps between operations.

## Version 4.2.0

### Repair scanner
- Scan the installed library, selected IoStore mods, or checked mods in the install dialog without rewriting any files.
- The scanner preselects mods with recoverable links or verified moved-texture redirects. Slot, tag, and visibility changes alone are flagged for review. Expand `Details` to see what the full experimental pass would change.
- Choose which candidates to select in the library or enable experimental fixes for during installation. Scanning alone never starts a repair.

### Batch actions
- Ctrl-click individual mods or Shift-click a range, then use `Run fix…` to scan the selection or apply experimental fixes, KawaiiPhysics conversion, or hidden-material patches. If one mod fails, the batch continues and reports the failure.
- Use `Set options for checked mods…` in the install dialog to change processing options for multiple mods at once.

### Material recovery
- Fix Iron Fist's Cobalt Cruiser recolor failing with `Experimental repair would lose import 1`. When a material reference contains only a folder path, Repak can now recover the missing package if exactly one material in that folder matches the original export hash.

## Version 4.1.1

4.1.0 was tagged but never released because the Windows build failed. This release includes everything planned for it.

### Redesigned mod manager
- New toolbar: menus, the mod folder (click `~mods ›` to change or open it), `Install mods` and `Launch game` on one row.
- The selected mod gets a header with its name, character and skin, file name, an `Extract` button and a `⋯` menu with the right-click actions. `Files` and `Details` tabs replace the details box under the mod list.
- The file list is a collapsible folder tree with a copyable breadcrumb and a `Find file` search.
- Mod search and the category and tag filters moved into one search box and a filter menu.

### Conflict detection
- Shows when two enabled mods replace the same asset. The `Files` tab has `Asset type` and `Conflicts` columns instead of bulk/package data counts. Each conflict says whether this mod's version is used or which mod overrides it.
- Mods that share assets get a conflict chip in the mod list. Hover it to see the other mods. The `Details` tab summarises how many assets the mod wins and loses.
- Filter the list to `Only mods with conflicts`.
- The winner follows the game's load order: `_P` mods load after plain paks, then the name that sorts last alphabetically wins.

### Install dialog
- Mods to install are listed as cards. Click one to see its options in grouped sections, each with a short explanation, instead of expanding rows in a wide table.
- The footer shows how many mods are selected, warns about a missing mapping file before you click `Install`, and shows a progress bar with a percentage while installing.

### Other changes
- Add `File -> Enable all mods` and `File -> Disable all mods`.
- When the mod folder isn't inside the game's `Paks` folder, the right-click menu now explains why the repair and conversion tools are unavailable instead of hiding them.
- Fix the Windows release build of `retoc-rivals-cli`.

## Version 4.0.0

### Mod library and installation
- Show total, enabled, and disabled mod counts above the list. Searching or filtering also shows how many mods match.
- Refresh the app icon and toolbar, make package details collapsible, and fit the file table to the window as it resizes. Thanks to @tendo625 for [#59](https://github.com/natimerry/repak-rivals/pull/59) and [#60](https://github.com/natimerry/repak-rivals/pull/60).
- Show a result for every mod in a batch, including failure reasons. A failed mod no longer stops the rest of the batch. `Stop after current mod` lets the current install finish.
- Check for missing IoStore companion files before copying an install.

### Experimental repairs
- `Try experimental fixes` is off by default. Enable it under an IoStore mod's `Options` during installation, or right-click an installed mod to repair it in place using `Auto`. The right-click action respects `Make backups`.
- Compare mesh materials, hidden flags, slot names, and tags with the installed game. Recover identifiable links to the mod's own materials and textures, and redirect moved textures using [Mods No Worky](https://github.com/0xSaturno/mods-no-worky) data.
- Check the rebuilt mod before replacing files. Stop if a package is lost or a new import points to `/Engine/UnknownPackage`. Existing broken links can remain if their targets are ambiguous.
- Fix mesh corruption when a tagged slot is followed by a null or local material, and a crash when reading invalid MaterialTag name numbers.

### CLI and development
- Add `pack --vanilla-reference-dir` to compare meshes with extracted game assets.
- Report missing IoStore companions. `pack-dir` checks for conflicting output names before writing; `unpack-dir` continues extracting complete packages. Thanks to @tendo625 for [#63](https://github.com/natimerry/repak-rivals/pull/63).
- Correct the source build instructions, legacy PAK test fixtures, and platform-specific path tests (@tendo625, #58, #61, #62).

## Version 3.11.1
- **Season 11:** the game's anti-cheat now checks every mod and reports encrypted/obfuscated and stripped mods. No bans yet, but don't keep them installed.
- Add a prompt to repair encrypted mods. They are extracted and repacked without encryption, and the originals are backed up when `Make backups` is on. Also in `File -> Decryption Check` and the right-click menu (`Decrypt mod`).
- Add a separate prompt to repair stripped mods. The file list is rebuilt from the game files and the pak is rewritten normally. Also in `File -> Stripped Mod Check` and the right-click menu (`Restore file list`).
- Obfuscate, Encrypt and Strip audio mod options are now greyed out, and the `Strip audio mods` setting is disabled.
- Revert the 3.9.3 KawaiiPhysics chain change. Legacy nodes are converted like 3.9.2 again.
- Add advanced KawaiiPhysics options (damping, stiffness, gravity, warm-up, ...) to the install dialog. Existing chains are rebuilt by default; untick `Rebuild existing chains` to keep them.
- CLI: add `--keep-existing-chains` and `--kawaii-options-json`.
- Add `Settings -> Check for updates on launch`.
- Prompt windows now follow the pink theme.

## Version 3.10.2
- Add `--strip` to `retoc-rivals-cli pack` and `pack-dir`. Audio and movie folders are written as stripped `.pak` files, already-stripped paks are copied as-is, and folders with `.uasset` files still go to IoStore.
- `pack-dir --strip` now picks up audio and movie folders, not just folders with `.uasset` files.
- The CLI now errors instead of writing an empty pak when asked to repack an already-stripped pak without `--strip`.

##  Version 3.10.1
- Fix audio mods to load without Galacta or any other bypass.
- Add audio mod stripping. On by default, toggle it in `Settings -> Strip audio mods` or per mod in the install options.
- Add right-click `Strip audio mod` for installed audio mods that aren't stripped yet.
- Stripped audio mods no longer show up red. Unstripped ones now tell you how to fix them.
- Support reading stripped paks. Stripped paks whose names can't be recovered are installed as-is instead of losing files.  

## Version 3.9.3
- Fixed a bug with kawaiiporter.

## Version 3.9.1
- Massively speed up repaking and encryption. Around ~22.39x for most mods. 
- Add `File -> Encryption Check` option to manually show encryption pop.
- Add pink theme. Select from `File -> Pink`

## Version 3.8.0
- Fix mods not installing properly under a different load order suffix.
- Update retoc.
- Fix asset_conversion crashing on mods. So crashin mods should work now.


## Version 3.7.4
- Fix non steam launcher chunkpath detection
- Strip `desktop.ini` entries for audio mod to disable kicks when in use with pystubber.
- Added setting to disable creation of backups.

## Version 3.6.2

### Changes
- Safely remove only the unsupported `../../../chunknames` and `../../../patched_files` entries when repairing a companion pak, preserving audio and all other valid pak content.

## Version 3.6.1

### Changes
- Fix some Hidden material bugs.
- Fix material tag exports breaking customisation and beach skins.
- Minor perfomance fixes.
- Add optional custom AES-key and encryption-GUID overrides for generated IoStore containers.
- Stop writing the unsupported `../../../chunknames` and `../../../patched_files` pak entries, offer to rewrite affected installed paks at GUI startup, and automatically rewrite newly installed affected paks.

## Version 3.4.1

### Changes

- Add Marvel Rivals `LODInfo.DefaultHiddenMaterials` patching through UAssetAPI for SkeletalMesh assets for use with MaterialTagPlugin.
- Add carrier autodetection for `LODHiddenMaterials` AssetUserData and inject the proprietary `DefaultHiddenMaterials: TArray<bool>` field into each `FSkeletalMeshLODInfo`.
- Support the `RivalsMeshMaterialManager` rebrand by detecting `HiddenMaterialsAssetUserData`, remapping its imports to Engine `AssetUserData`, and reading `HiddenMaterials` arrays stored as `uint8` bytes.
- Add explicit bitmap override support for `DefaultHiddenMaterials`; each integer mask maps bit `n` to material slot `n`, with `1` meaning hidden by default.
- Split KawaiiPhysics porting from hidden-material patching in the GUI and CLI so `Fix KawaiiPhysics` / `--kawaii-physics` no longer silently patches hidden materials.
- Add GUI install option `Patch hidden mats` for normal install autodetection, separate from `Kawaii porter`.
- Add installed-mod right-click action `Patch Hidden Materials` with `Auto`, `Default`, and `Custom` mask modes.
- Add a GUI bitmap creator for custom `DefaultHiddenMaterials` masks.
- Add CLI flags `--patch-default-hidden-mats` for carrier autodetection and `--default-hidden-material-bitmaps <MASKS>` for explicit per-LOD masks.
- Add JSON option plumbing through `KawaiiPhysicsBinding`/`retoc` so editor tools can write Kawaii scalar and curve overrides.
- Document the default mask preset `0x0FFF0000,0x0FFF0000,0x0EFB0000` for right-click/default override workflows.

### Mask Usage

- GUI install: keep `Patch hidden mats` enabled to use carrier autodetection during normal install. This ensures parity with UassetTool and MaterialTagPlugin from Xzant.
- GUI installed mod right-click: use `Patch Hidden Materials`, then choose `Auto`, `Default`, or `Custom`.
- CLI carrier autodetect: pass `--patch-default-hidden-mats`.
- CLI explicit masks: pass `--default-hidden-material-bitmaps 0x0FFF0000,0x0FFF0000,0x0EFB0000`.
- Mask order is per LOD: first value is LOD0, second is LOD1, third is LOD2.
- Bit `n` controls material slot `n`; `1` means hidden by default, `0` means visible by default.
- GUI custom masks: click `Creator`, check slots that should become `true`/hidden, then apply the generated mask.
- A single mask is reused for every LOD. If fewer masks than LODs are provided, the final mask repeats.
- CLI masks accept comma-separated decimal or `0x` hex `u64` values. GUI `Custom` accepts comma, semicolon, or pipe separators.

## Version 3.3.0

### Changes

- Add an in-app `repak-gui` updater with release changelog display, staged install/restart, and a Settings menu action for manual update checks.
- Add normal and self-contained release variants for `repak-gui` and `retoc-rivals-cli`, with self-contained artifacts bundling the KawaiiPhysics .NET helper for users without a local .NET runtime.
- Add a cargo `xtask` release packager that builds self-contained artifacts per app and native CI target, while preventing Linux/Windows cross-target standalone builds.
- Append runtime-variant guidance to GitHub release notes and publish self-contained artifacts alongside cargo-dist archives.
- Improve KawaiiPhysics runtime failure handling in the GUI with a popup for installing .NET on Windows, viewing Linux package commands, or switching to self-contained `repak-gui`.
- Improve updater and KawaiiPhysics dialogs with fixed dark window styling, clearer progress/error states, and non-blocking background checks.
- Allow the KawaiiPhysics binding to roll forward to newer .NET runtimes and document the normal versus self-contained build behavior.
- Improve CLI and GUI error output for KawaiiPhysics and Zen conversion failures by preserving full error context.

## Version 3.2.4

### Changes

- Fix KawaiiPhysics batch conversion so package-id collisions across mod variants do not repackage the first matching mod repeatedly.
- Process nested `.7z`, `.rar`, and `.zip` archives when `retoc-rivals-cli pack` is given a directory of archived mods.
- Add `retoc-rivals-cli pack-dir` for mixed folders containing raw mod directories, IoStore triples, legacy paks, and archives.
- Batch IoStore extraction for directory/archive pack inputs so game containers are opened once per input set instead of once per archive.
- Log mixed-directory scans and archive extraction progress so long `.7z` operations are visible in the CLI.
- Move in-place KawaiiPhysics asset patching from `pack --kawaii-physics-only` to `fix-kawaii-physics <dir>`.

## Version 3.2.3

### Changes

- Replace per-asset KawaiiPhysics helper process spawning with a hosted managed DLL binding.
- Fix IoStore `To repak` progress accounting so extraction and rebuild/Kawaii work are both represented.
- Speed up KawaiiPhysics installs by caching the parsed USMAP in the managed binding and skipping non-Kawaii assets before entering the binding.
- Add `retoc-rivals-cli` for inspecting, manifesting, unpacking, packing, and fixing Marvel Rivals IoStore/legacy pak mods from the command line.
- Add CLI and GUI documentation covering build setup, GUI usage, release automation, troubleshooting, and `retoc-rivals-cli` workflows.
- Share Marvel Rivals path detection and latest-depot USMAP resolution between the GUI and CLI.
- Add `.7z` archive support for GUI drag-and-drop installs and `retoc-rivals-cli` archive inputs.
- Remove legacy `repak-cli`

## Version 3.1.0 (2026-05-18)

### Changes

- Fix heavy GUI lag when large IoStore mods are present by avoiding expensive per-frame detail work.
- Fix install progress so it is based on the total number of assets across all queued mods instead of completing after the first mod.
- Add retoc logging hooks so normal To Zen installs report through app logging instead of spawning a console.
- Keep explicit console progress for To Legacy conversions, where long-running work needs visible feedback.
- Reduce noisy retoc material tag logs during normal GUI installs.
- Fix release-build Windows folder opening by using native shell open behavior instead of fragile `explorer.exe` process handling.
- Fix release-build game launching by opening the Steam protocol through the Windows shell, avoiding OS error 50 failures.
- Fix To Legacy filter handling and clean up related Rust warnings.
- Improve mod list/file table performance for large mods.
