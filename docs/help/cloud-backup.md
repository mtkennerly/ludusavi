# Cloud backup
Ludusavi integrates with [Rclone](https://rclone.org) to provide cloud backups.
You can configure this on the "other" screen.
Any Rclone remote is supported, but Ludusavi can help you configure some of the more common ones:
Google Drive, OneDrive, Dropbox, Box, FTP servers, SMB servers, and WebDAV servers.
Support is verified for Rclone 1.62.2, but other versions should work as well.

If you turn on automtic synchronization,
then Ludusavi will check if your local and cloud saves are already in sync at the start of a backup.
If so, then any changes will be uploaded once the backup is done.
If they weren't in sync to begin with, then Ludusavi will warn you about the conflict and leave the cloud data alone.
You can perform an upload or download at any time on the "other" screen to resolve such a conflict.

Bear in mind that many factors can affect cloud sync performance,
including network speed, outages on the cloud side, and any limitations of Rclone itself.
You can try setting custom Rclone arguments if you find that it is too slow.
For example, `--fast-list` and/or `--ignore-checksum` can speed things up,
while `--transfers=1` can help to avoid rate-limiting but may slow things down.
The "other" screen has a field to configure custom arguments,
and you can find documentation for them here: https://rclone.org/flags

You can also use other cloud backup tools of your choice,
as long as they can make the storage available as what looks like a normal folder.
For example:

* If you use something like [Google Drive for Desktop](https://www.google.com/drive/download),
  which creates a special drive (`G:`) to stream from/to the cloud,
  then you can set Ludusavi's backup target to a folder in that drive.
* If you use something like [Syncthing](https://syncthing.net),
  which continuously synchronizes a local folder across systems,
  then you can set Ludusavi's backup target to that local folder.
* If you use Rclone's mounting functionality,
  then you can set Ludusavi's backup target to the mount folder.

## Smart sync
The upload and download buttons make one side an exact copy of the other.
That works well with one computer, but with two or more it can remove data:
if computer A uploads, any game that was only backed up from computer B is deleted from the cloud,
and if computer B then downloads, its own newer backups are replaced.

The "smart sync" button on the "other" screen works one game at a time instead:

* A game that is only on this computer is uploaded,
  and a game that is only in the cloud is downloaded.
  Smart sync never deletes a game from either side.
* If a game is on both sides, Ludusavi compares each side's `mapping.yaml`
  (which lists every backup and the hash of each file)
  with the version from the last smart sync on this computer.
  If only one side changed since then, that side is copied to the other.
* If both sides changed (or the game was never smart-synced and the two sides differ),
  the game is shown as a conflict.
  It is skipped unless you choose to keep this computer's copy or the cloud's copy.
* If a side's `mapping.yaml` cannot be read, the game is not synced, and the error is shown.

Ludusavi shows the plan before transferring anything.
Then, for each game:

* Both sides are checked again right before the transfer.
  If either one changed after the plan was shown,
  the game is left alone, and you can run smart sync again.
* The latest backup of the copy being sent must be valid
  (the same check as the "validate" button on the restore screen).
* Files are compared by checksum rather than by size and time.
  If the cloud does not provide checksums
  (for example, an encrypted Rclone remote, FTP, or SMB),
  then all of the game's files are sent again.
* A download is first stored in a `.ludusavi-smart-sync` folder inside the backup folder and verified there.
  It only replaces the game's folder at the end,
  so this computer's previous backups stay usable if anything fails.
* An upload first adds a `smart-sync-incomplete.yaml` file to the game's folder in the cloud
  and removes it after the uploaded files have been verified.
  If the upload is interrupted, the same computer finishes it on its next smart sync.
  Until then, other computers do not download that game,
  and one that has the game can replace the cloud's copy with its own.

The versions from the last smart sync are stored in `smart-sync.yaml` in Ludusavi's application folder.

## Rclone and Flatpak
For Linux users who have installed Ludusavi via Flatpak,
the default Flatpak permissions will keep Ludusavi from seeing your system copy of Rclone.
Therefore, a copy of Rclone is included in the Flatpak environment,
which you can reference as `/app/bin/rclone` in Ludusavi.

If you prefer to use your system copy of Rclone,
one solution is to give Ludusavi host filesystem access
(`flatpak override com.github.mtkennerly.ludusavi --filesystem=host`).
Then, in Ludusavi, you can set the Rclone executable path to
`/var/run/host/usr/bin/rclone`.

You can also configure Ludusavi's list of Rclone arguments to include
`--config /home/<USER>/.config/rclone/rclone.conf`
if you want to share the configuration from your system copy.
