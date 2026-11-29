import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def wait_for(check, description, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.2)
    raise AssertionError(f"Timed out waiting for {description}")


def run(binary):
    with tempfile.TemporaryDirectory(prefix="ludusavi-automatic-backup-") as directory:
        root = Path(directory)
        configuration = root / "config"
        configuration.mkdir()
        save = root / "save.txt"
        save.write_text("first save", encoding="utf-8")
        backups = root / "backups"
        game = "Automatic Backup Test"
        executables = [root / "game.exe", root / "game-helper.exe"]
        for executable in executables:
            shutil.copyfile(os.environ["COMSPEC"], executable)

        command = [str(binary), "--config", str(configuration), "--no-manifest-update"]
        config = json.loads(subprocess.check_output(command + ["config", "show", "--api"], text=True))
        known_roots = config["roots"]
        config.update({
            "roots": [],
            "release": {"check": False},
            "backup": {
                "path": str(backups),
                "automatic": {"enabled": True, "games": {game: [str(path) for path in executables]}},
            },
            "restore": {"path": str(backups)},
            "cloud": {"synchronize": False},
            "customGames": [{"name": game, "files": [str(save)]}],
        })
        (configuration / "config.yaml").write_text(json.dumps(config), encoding="utf-8")
        (configuration / "cache.yaml").write_text(json.dumps({"roots": known_roots}), encoding="utf-8")
        (configuration / "manifest.yaml").write_text("{}", encoding="utf-8")

        startup = subprocess.STARTUPINFO()
        startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
        startup.wShowWindow = 7  # SW_SHOWMINNOACTIVE
        with subprocess.Popen(
            command + ["gui"],
            startupinfo=startup,
            creationflags=subprocess.CREATE_NO_WINDOW,
            env={**os.environ, "RUST_LOG": "ludusavi=info"},
        ) as app:
            children = []

            def log_count(text):
                assert app.poll() is None, f"Ludusavi exited with {app.returncode}"
                return sum(
                    log.read_text(encoding="utf-8", errors="replace").count(text)
                    for log in configuration.glob("*.log")
                )

            try:
                for executable in executables:
                    children.append(subprocess.Popen(
                        [str(executable), "/d", "/c", "pause >nul"],
                        stdin=subprocess.PIPE,
                        creationflags=subprocess.CREATE_NO_WINDOW,
                    ))
                wait_for(lambda: log_count(f"Game process detected: {game}") == 1, "game detection")
                assert all(child.poll() is None for child in children)
                children[0].communicate(input=b"\n", timeout=10)
                time.sleep(7)
                assert log_count(f"Starting automatic backup: {game}") == 0

                children[1].communicate(input=b"\n", timeout=10)
                wait_for(lambda: log_count("completed backup") == 1, "automatic backup completion")
                save.write_text("changed after backup", encoding="utf-8")
                subprocess.run(command + ["restore", "--force", game], check=True, capture_output=True)
                assert save.read_text(encoding="utf-8") == "first save"
                time.sleep(7)
                assert log_count(f"Starting automatic backup: {game}") == 1
            finally:
                for child in children:
                    if child.poll() is None:
                        child.terminate()
                    child.wait(timeout=10)
                if app.poll() is None:
                    app.terminate()
                app.wait(timeout=10)


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve())
    print("Automatic backup and CLI restore passed.")
