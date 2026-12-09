# Backup validation

On the restore screen, the "validate" button checks the selected backup for each game.
The default selection is the latest full backup and its latest differential, if any.
If validation finds problems, the GUI offers to create new full backups for the affected games.

From the command line, `ludusavi validate` checks the latest backup for every game
in the configured restore source. To select a different directory or specific games, use
`ludusavi validate --path my-backup-folder "Game 1" "Game 2"`.
Validation only reads the backups. With `--api`, each checked game has a boolean
`valid` field in the `games` object. An invalid backup produces a nonzero exit status.

Both interfaces discover games from readable `mapping.yaml` files in the source's
immediate subdirectories. Discovery skips directories with missing or unloadable mappings.
With no games requested, an empty source therefore succeeds with zero games checked.

For each selected game, validation reloads its mapping and checks that the files
declared in the backup exist in its directory or ZIP archive. An unreadable mapping
at this stage fails the check. Validation does not check file hashes.
