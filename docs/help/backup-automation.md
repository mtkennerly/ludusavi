# Backup automation
Normally, Ludusavi only runs when you launch it and manually request a backup.
However, it is possible to set up automatic backups that run in the background.
You can do this using any task automation app that can invoke Ludusavi's [command line](/docs/help/command-line.md).

## Built-in game exit watcher
Ludusavi can watch for running games and automatically back them up shortly after they close:

* GUI: `Other` -> `Backup` -> `Back up enabled games automatically when they close while Ludusavi is running`
  (you can also enable desktop notifications when automatic backups finish)
* CLI: Run `ludusavi watch`

Ludusavi detects games using a mix of manifest data, launcher metadata, Steam runtime state,
as well as any manually defined executables from custom game entries.

On Linux, this requires a non-Flatpak build, because the Flatpak sandbox isolates host processes.

It's still recommended to pair this with [scheduled backups](/docs/help/backup-automation.md),
since not all games may be detected.

## File changes
In the GUI, open `Other` → `Backup` and enable **Back up enabled games automatically when their files change while Ludusavi is running**.
Run a backup preview to discover your games. You can also enable backups on game exit.

Ludusavi watches existing files and folders for enabled games in your recent scan or backup history.
Ludusavi queues a check after ten seconds without a write or one minute from the first write,
whichever comes first. The check runs on an available polling tick and uses your usual backup
settings, including retention and cloud synchronization.
By default, this works even while playing. A backup can capture a save that is still being written.
Enable **Wait until the game closes** to keep changes pending while Ludusavi detects the game running.
This only backs up games with file changes unless you also enable the separate game exit trigger.
If a process scan fails or a game has no detection target, the backup stays pending.
You can add an executable under Custom Games. Process detection is best effort and may miss a running game.
Flatpak cannot check host games, so leave this option off there.
Consider keeping multiple backups.

* Monitoring pauses during restores. Deletions alone and Windows registry edits do not trigger backups.
* New files inside watched directories can trigger backups. Newly matching wildcard paths or
  recreated folders may need another preview or the next five-minute watch refresh.
  Each refresh checks for new files and changes in size or modification time since monitoring began.
  Previewing or enabling a game starts monitoring it, but doesn't back it up until its files change.
  If the watcher reports lost events, Ludusavi requests an earlier refresh, at most once per minute.
  A missed edit that preserves both size and modification time can go undetected.
* File notifications can be missed, especially on network drives. Keep scheduled backups for coverage.
  In Flatpak, only accessible paths can be watched.

## Windows: Task Scheduler
On Windows, you can use the built-in Task Scheduler app.
This is how to use it on Windows 11:

* Search for `Task Scheduler` in the Start Menu and click to launch it.
* On the right side of Task Scheduler, click `Create Basic Task...`.
* In the popup window, enter the task name (e.g., `Ludusavi`).
  Click `next`.
* Select how often you'd like the backup to occur (e.g., daily).
  Click `next`.
* If you want, you may adjust the exact date and time for the task to start.
  Click `next`.
* Set the task action to `start a program`.
  Click `next`.
* Use the `browse` button to select the full path to your copy of `ludusavi.exe`.

  In the `add arguments` field, enter the following exactly: `backup --force`

  You can leave the `start in` field blank.

  Click `next`.
* On the last screen, click `finish` to create the task.
* You can always view or edit the task on the left side of the main Task Scheduler window,
  in the `Task Scheduler Library` section.

## Linux: `cron`
On Linux, one option is [`cron`](https://en.wikipedia.org/wiki/Cron).
For example, run `crontab -e` in your terminal to begin editing the list of tasks,
then add a daily backup task by adding this line:

```
0 0 * * * /opt/ludusavi backup --force
```

(Use the actual path to your copy of `ludusavi` instead of `/opt/ludusavi`)

## Linux: `systemd` timers
On Linux, another option is [`systemd`](https://en.wikipedia.org/wiki/Systemd) timers.
For example, create two files:

* `~/.config/systemd/user/ludusavi-backup.service`:

  ```
  [Unit]
  Description="Ludusavi backup"

  [Service]
  ExecStart=/opt/ludusavi backup --force
  ```

  (Use the actual path to your copy of `ludusavi` instead of `/opt/ludusavi`)
* `~/.config/systemd/user/ludusavi-backup.timer`:

  ```
  [Unit]
  Description="Ludusavi backup timer"

  [Timer]
  OnCalendar=*-*-* 00:00:00
  Unit=ludusavi-backup.service

  [Install]
  WantedBy=timers.target
  ```

Then run `systemctl --user enable ~/.config/systemd/user/ludusavi-backup.timer` in your terminal.
