# Backup exclusions
Backup exclusions let you set paths and registry keys to completely ignore
from all games. They will not be shown at all during backup scans.

Configure exclusions on the "other" screen.

For excluded file paths, you can use glob syntax.
For example, to exclude all files named `remotecache.vdf`, you would specify `**/remotecache.vdf`.

## Cloud-supported games
Ludusavi can skip games that have cloud save support on selected stores.
You can configure this on the "other" screen.

For example, if you enable cloud exclusions for Steam, then Ludusavi will skip
games whose manifest says they support Steam Cloud.

If Ludusavi finds an installed copy of the game in your roots, then it also
checks which store that copy came from. The game is only skipped if every
installed copy is from a selected store where the game has cloud support.
For example, if a game supports Steam Cloud, but you installed it from GOG,
then the exclusion for Steam does not apply. For Heroic, this looks at the store
where Heroic got the game, such as Epic or GOG.

Some games sync through Ubisoft Connect or the EA app even if you bought them
from another store. Ludusavi can't tell which ones do, so the exclusions for
those two also apply to copies from EA, Epic, Microsoft, and Steam.

If a copy is from any other launcher, such as Lutris, and Ludusavi can find its
install folder, then the game is not skipped.

If Ludusavi does not find an installed copy, then it can't tell which store the
saves came from, so it skips the game if any selected store has cloud support.
Non-Steam games that you've added to Steam don't count as installed copies,
unless you also have a root for the folder where they're installed.

This can be confusing when a game's saves are valid, but it does not appear in a
full backup preview. For example:

* You uninstall a game that you had installed from GOG, but keep its saves.
* Ludusavi can still find its save files.
* The game also has Steam Cloud metadata in Ludusavi's manifest.
* Steam cloud exclusions are enabled.
* The game has no previous Ludusavi backup yet.

In that case, a full backup preview may not list the game, because the cloud
exclusion applies to first-time backups. You can still preview or back up the
game explicitly.

From the CLI, preview a specific game like this:

```sh
ludusavi backup --preview "Deus Ex: Mankind Divided"
```

Or back it up explicitly like this:

```sh
ludusavi backup "Deus Ex: Mankind Divided"
```

To include the game in full backup previews, disable the cloud exclusion for
that store, or disable cloud exclusions entirely.
