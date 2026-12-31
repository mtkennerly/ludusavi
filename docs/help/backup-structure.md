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

During a restore, Ludusavi only considers folders with a `mapping.yaml` file
or with self-contained backups.

## Self-contained backups
Normally, all of a game's backups share one `mapping.yaml`,
so you can't combine backups from different computers without editing that file.
As an experimental alternative, you can run `ludusavi backup --self-contained`
to store a full backup in its own folder:

* `<game>/gen-<id>/record.yaml` identifies the backup and stores its lock and comment.
* `<game>/gen-<id>/mapping.yaml` lists the files in this backup only.
* The rest of the folder has the backed up files or a zip file.

You can copy a whole `gen-*` folder into the same game's folder on another computer.
Use `ludusavi backups` to find its ID and `ludusavi restore --backup <id> <game>` to restore it.
Ludusavi will refuse to use it if any part is missing or damaged.

Some caveats:

* A normal restore does not use these backups, even if they are newer.
* Ludusavi never deletes these backups automatically, so you may need to delete old folders yourself.
* These backups are not shown in the GUI yet.
* Cloud uploads and downloads add these backups to the other side, but never delete them.
  They don't count as a conflict if they're only on one side.
  If you delete one, then you need to delete it both locally and in the cloud,
  or else the next sync will bring it back.
* Older versions of Ludusavi don't know about these backups.
  They leave the local folders alone, but their cloud uploads and downloads can delete them,
  so update Ludusavi on every computer that uses the same cloud folder.
* If your custom Rclone arguments have inclusion rules (such as `--include`),
  then Ludusavi can't protect these backups.
  It will refuse to sync if there are any on your computer,
  but it can't tell if there are only some in the cloud.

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
