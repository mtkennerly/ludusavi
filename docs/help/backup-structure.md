# Backup structure
* Within the target folder, for every game with data to back up, a subfolder
  will be created based on the game's name, where some invalid characters are
  replaced by `_`. In rare cases, if the whole name is invalid characters,
  then it will be renamed to `ludusavi-renamed-<ENCODED_NAME>`.
* Within each game's subfolder, there will be a `mapping.yaml` file that
  Ludusavi needs to identify the game.

  When using the simple backup format, there will be some drive folders
  (e.g., `drive-C` on Windows or `drive-0` on Linux and Mac) containing the
  backup files, matching the normal file locations on your computer.
  When using the zip backup format, there will be zip files instead.
* If the game has save data in the registry and you are using Windows, then
  the game's subfolder will also contain a `registry.yaml` file (or it will
  be placed in each backup's zip file).
  If you are using Steam and Proton instead of Windows, then the Proton `*.reg`
  files will be backed up along with the other game files instead.

During a restore, Ludusavi only considers folders with a `mapping.yaml` file.

## Game settings

Choose **Other → Backup → Game settings**. The choice applies to GUI previews, manual backups and automatic backups on game exit.

* **Back up with saves** keeps everything together in the selected destination. This is the default.
* **Back up separately per computer** puts saves under `saves` and settings under `config/machine-<name>`.
  The badge shows the machine label. Use distinct computer names when sharing a folder. Renaming a computer starts a new settings history.
* **Don’t back up** continues using `saves` and skips settings. Existing settings backups remain available.

Only files tagged exclusively as `config` count as settings. Mixed files, untagged files and registry data stay with saves.
Choose a dedicated destination and check previews before sharing anything. In the last two modes, automatic cloud sync covers shared saves only.
Changing modes does not move earlier backups. Normal retention applies within each active folder.

In **Restore Mode**, select **Shared saves** or the machine badge when available.
These shortcuts only change the source. Check the source and preview before restoring.
Use the folder picker to open older backups or another computer's settings.

The command line opts in separately.
Without `--split-config`, commands such as `backup`, `wrap`, `restore`, and `cloud upload`
ignore the choice above and use the combined folder, including settings.
Give each machine a distinct label
using 1–64 ASCII letters, numbers, underscores or hyphens. Labels are case insensitive.

```sh
ludusavi backup --path ./library --split-config desktop --preview "Example Game"
ludusavi backup --path ./library --split-config desktop "Example Game"
ludusavi watch --path ./library --split-config desktop "Example Game"
```

Files tagged only as `config` go into `library/config/machine-desktop`.
Everything else, including untagged files, files tagged both `save` and
`config`, and registry entries, goes into `library/saves`. Manifest coverage
varies, so check both previews before sharing any files. Existing backups
remain in their original location. Each folder uses normal backup retention.
The two backups run separately and can succeed or fail independently.

For Syncthing, share only the saves directory if you want settings to stay local.
For built-in cloud sync, use a dedicated remote folder with permission to create sibling folders.
For example, with the cloud path `games/ludusavi`, combined backups use that original path,
shared saves use `games/ludusavi-saves`, and this computer’s settings use
`games/ludusavi-settings/machine-desktop` for the label `desktop`.
Existing backups are not migrated. Check that the sibling paths are unused before switching.

In **Other → Cloud**, use the shared saves row for normal transfers. When settings are separate,
the second row uploads or downloads only this computer’s settings, on request.
Each transfer mirrors its source and can delete destination-only files. Preview changes first.
A settings download updates backup files. Restoring those files to the game is a separate step.
Use distinct computer names. If two computers use the same label, they share the same settings mirror.

CLI `backup` and `watch` with `--split-config` use the automatic cloud preference for saves.
Use `--no-cloud-sync` to stay local. For a manual CLI transfer in split mode, supply both
`--local` and `--cloud` to select an explicit pair. For example, preview a settings upload with
`ludusavi cloud upload --preview --local ./library/config/machine-desktop --cloud games/ludusavi-settings/machine-desktop`.

Restore from the desired
folder explicitly, previewing the paths first.

```sh
ludusavi restore --no-cloud-sync --preview --path ./library/saves "Example Game"
ludusavi restore --no-cloud-sync --preview --path ./library/config/machine-desktop "Example Game"
```

Remove `--preview` to apply the selected restore. Review older settings
backups before restoring if a game's manifest tags have changed.

## Absolute vs relative paths
A common question is why Ludusavi stores files by their absolute path (e.g., `C:\Users\foo\save.txt`),
rather than using relative paths or placeholders (e.g., `%USERPROFILE%\save.dat`).
The motivation for this question is usually because people use multiple systems,
and the backed up files are tied to different usernames on each system
(or different Steam library locations, etc).
Although you can typically solve this by [configuring redirects](/docs/help/redirects.md),
people often wonder why Ludusavi doesn't do that automatically.

The reason is that it may work in simple cases, but not in complex or unusual ones,
so Ludusavi errs on the side of caution.
For example, consider these potential challenges:

* You can configure Ludusavi to back up data from two different users on the same system at the same time.
  It could become ambiguous which user folder to use when restoring the backup.
* On Windows, you can relocate special system folders,
  or on Linux, you can change the `XDG` variables,
  but some games may not respect that.
  Let's say Ludusavi backed up `C:\Users\foo\Documents\Some Game`,
  and then you used Windows Explorer -> Properties -> Location to move the Documents folder somewhere else.
  Ludusavi wouldn't know if that game would use the Windows API to find and honor the new Documents location,
  or if it would ignore that and use the standard location.
* You can have multiple Steam libraries on the same system,
  or the same game may belong to the primary library on one system and the secondary library on another.

Using absolute paths is the safest way to ensure that backups are always restored to the same place on the same system.
The trade-off is that you must define redirects to help Ludusavi understand your unique setup.
