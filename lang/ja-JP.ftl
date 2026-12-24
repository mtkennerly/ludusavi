ludusavi = Ludusavi
language = 言語
game-name = 名前
total-games = ゲーム
file-size = サイズ
file-location = 場所
overall = 全体
status = 状態
cli-unrecognized-games = これらのゲームに関する情報はありません：
cli-unable-to-request-confirmation = 確認を要求できません。
    .winpty-workaround = Bashエミュレータ(Git Bashなど)を使用している場合は、winptyを実行してみてください。
cli-backup-id-with-multiple-games = 複数ゲームの復元時に、バックアップIDを指定できない。
cli-invalid-backup-id = 無効なバックアップIDです。
badge-failed = 失敗
badge-duplicates = 重複している
badge-duplicated = 重複済み
badge-ignored = 無効
badge-redirected-from = 移動元: { $path }
badge-redirecting-to = 移動先: { $path }
some-entries-failed = いくつかのエントリーは処理に失敗しました。詳細は出力にある { badge-failed } をご覧ください。これらのファイルにアクセスできるか、またはそのパスが非常に長いかどうかを再確認してください。
cli-game-line-item-redirected = リダイレクト元: { $path }
cli-game-line-item-redirecting = リダイレクト先: { $path }
button-backup = バックアップ
button-preview = プレビュー
button-restore = 復元
button-nav-backup = バックアップモード
button-nav-restore = 復元モード
button-nav-custom-games = カスタムゲーム
button-nav-other = その他
button-add-game = ゲームを追加
button-continue = 続ける
button-cancel = キャンセル
button-cancelling = キャンセル中...
button-okay = OK
button-select-all = すべて選択
button-deselect-all = 選択を全て解除
button-enable-all = 全て有効
button-disable-all = 全て無効
button-customize = カスタマイズ
button-exit = 終了
button-show = Show
button-comment = コメント
button-lock = ロック
button-unlock = ロック解除
# This opens a download page.
button-get-app = { $app } を入手
button-validate = 検証
button-override-manifest = マニフェストを上書き
button-extend-manifest = マニフェストを拡張
button-sort = 並び替え
button-download = ダウンロード
button-upload = アップロード
button-ignore = 無視
no-roots-are-configured = いくつかのルートを追加して、さらに多くのデータをバックアップします。
config-is-invalid = エラー：設定ファイルが無効です。
manifest-is-invalid = エラー: マニフェストファイルが無効です。
manifest-cannot-be-updated = エラー：マニフェストファイルの更新を確認できません。インターネット接続が切断されていますか？
cannot-prepare-backup-target = エラー: バックアップ先の準備に失敗しました (フォルダーを作成または空にします)。 ファイル ブラウザでこのフォルダを開いている場合は、閉じてみてください: { $path }
unreadable-backup-mapping = Error: Unable to read this game's backup history, so it will not be backed up. Repair this file or move the game's backup folder to continue: { $path }
missing-backup-mapping = Error: This game's backup history file is missing, so it will not be backed up. Restore this file or move the game's backup folder to continue: { $path }
restoration-source-is-invalid = エラー：復元元が無効です(存在しないか、ディレクトリではありません)。場所を再確認してください： { $path }
registry-issue = エラー: 一部のレジストリエントリがスキップされました。
unable-to-browse-file-system = エラー: システム上で参照できません。
unable-to-open-directory = エラー: ディレクトリを開くことができません:
unable-to-open-url = エラー: URLを開くことができません:
unable-to-configure-cloud = クラウドを設定できません。
unable-to-synchronize-with-cloud = クラウドと同期できません。
cloud-synchronize-conflict = ローカルとクラウドのバックアップが競合しています。これを解決するには、アップロードまたはダウンロードを実行してください。
command-unlaunched = コマンドが起動しませんでした: { $command }
command-terminated = コマンドが突然終了しました: { $command }
command-failed = コマンドがコード { $code } で失敗しました: { $command }
processed-games =
    { $total-games } { $total-games ->
        [one] ゲーム
       *[other] ゲーム
    }
processed-games-subset =
    { $processed-games } / { $total-games } { $total-games ->
        [one] ゲーム
       *[other] ゲーム
    }
processed-size-subset = { $processed-size } / { $total-size }
field-backup-target = バックアップ先:
field-restore-source = 復元元:
field-custom-files = パス:
field-custom-registry = レジストリ:
field-sort = ソート:
field-redirect-source =
    .placeholder = ソース (元の場所)
field-redirect-target =
    .placeholder = ターゲット (新しい場所)
field-roots = ルート:
field-backup-excluded-items = バックアップから除外:
field-redirects = リダイレクト:
# This appears next to the number of full backups that you'd like to keep.
# A full backup includes all save files for a game.
field-retention-full = フルバックアップ:
# This appears next to the number of differential backups that you'd like to keep.
# A differential backup includes only the files that have changed since the last full backup.
field-retention-differential = 差分バックアップ:
field-backup-format = フォーマット:
field-backup-compression = 圧縮:
# The compression level determines how much compresison we perform.
field-backup-compression-level = 圧縮率:
label-manifest = マニフェスト
# This shows the time when we checked for an update to the manifest.
label-checked = チェック
# This shows the time when we found an update to the manifest.
label-updated = 更新日時
label-new = 新しい
label-removed = 削除済み
label-comment = コメント
label-unchanged = 未変更
label-backup = バックアップ
label-scan = スキャン
label-filter = 絞り込み
label-unique = 単一
label-complete = 完了
label-partial = 一部
label-enabled = 有効
label-disabled = 無効
# https://en.wikipedia.org/wiki/Thread_(computing)
label-threads = スレッド
label-cloud = クラウド
# A "remote" is what Rclone calls cloud systems like Google Drive.
label-remote = リモート
label-remote-name = リモート名
label-folder = フォルダー
# An executable file
label-executable = 実行ファイル
# Options given to a command line program
label-arguments = 引数
label-url = URL
# https://en.wikipedia.org/wiki/Host_(network)
label-host = ホスト
# https://en.wikipedia.org/wiki/Port_(computer_networking)
label-port = ポート
label-username = ユーザー名
label-password = パスワード
# This is a specific website or service that provides some cloud functionality.
# For example, Nextcloud and Owncloud are providers of WebDAV services.
label-provider = プロバイダー
label-custom = カスタム
label-none = なし
label-change-count = 変更点: { $total }
label-unscanned = 未スキャン
# This refers to a local file on the computer
label-file = ファイル
label-game = ゲーム
# Aliases are alternative titles for the same game.
label-alias = エイリアス
label-original-name = 元の名前
# Which manifest a game's data came from
label-source = ソース
# This refers to the main Ludusavi manifest: https://github.com/mtkennerly/ludusavi-manifest
label-primary-manifest = プライマリマニフェスト
# This refers to how we integrate a custom game with the manifest data.
label-integration = 連携
# This is a folder name where a specific game is installed
label-installed-name = インストール名
# This refers to how many backups to keep for a game.
label-retention = Retention
label-running = Running
label-pending = Pending
store-ea = EA
store-epic = Epic
store-faugus = Faugus
store-gog = GOG
store-gog-galaxy = GOG Galaxy
store-heroic = Heroic
store-legendary = Legendary
store-lutris = Lutris
store-microsoft = Microsoft
store-origin = Origin
store-prime = Prime Gaming
store-steam = Steam
store-uplay = Uplay
store-other-home = Home folder
# This would be a folder acting as a virtual C: drive, created by Wine.
store-other-wine = Wine prefix
# This would be a folder with typical Windows system folders,
# like "Program Files (x86)" and "Users".
store-other-windows = Windows ドライブ
# This would be a folder with typical Linux system folders,
# like "home" and "opt".
store-other-linux = Linux ドライブ
# This would be a folder with typical Mac system folders,
# like "Applications" and "Users".
store-other-mac = Mac ドライブ
store-other = Other
backup-format-simple = シンプル
backup-format-zip = Zip
compression-none = なし
# "Deflate" is a proper noun: https://en.wikipedia.org/wiki/Deflate
compression-deflate = Deflate
compression-bzip2 = Bzip2
compression-zstd = Zstd
theme = テーマ
theme-light = ライト
theme-dark = ダーク
redirect-bidirectional = 双方向
reverse-redirects-when-restoring = 復元時にリダイレクトの順序を逆にする
redirect-wine = Automatically redirect between Windows and Wine
show-disabled-games = 無効なゲームを表示
show-unchanged-games = 変更されていないゲームを表示
show-unscanned-games = スキャンされていないゲームを表示
override-max-threads = 使用するCPUの最大スレッド数を上書き
synchronize-automatically = 自動的に同期
prefer-alias-display = 元の名前の代わりにエイリアスを表示
skip-unconstructive-backups = データが追加または更新されず、削除のみされる場合はバックアップをスキップ
explanation-for-exclude-store-screenshots = バックアップ時に、ストア固有のスクリーンショットを除外
explanation-for-exclude-cloud-games = 以下のプラットフォームでは、クラウドゲームのバックアップを行いません
consider-doing-a-preview = まだ行っていない場合は、予期しない結果を防ぐためにプレビューを行うことをおすすめします。
confirm-backup =
    バックアップを続行してもよろしいですか？ { $path-action ->
        [merge] 新しいセーブデータは対象フォルダーにマージされます:
       *[create] 対象フォルダーが作成されます:
    }
confirm-restore =
    復元を続行してもよろしいですか？
    現在のファイルはここから上書きされます:
confirm-cloud-upload =
    クラウド上のファイルをローカルファイルで置き換えますか？
    クラウド上のファイル（{ $cloud-path }）は、ローカルファイル（{ $local-path }）の完全なコピーになります。
    必要に応じて、クラウド上のファイルは更新または削除されます。
confirm-cloud-download =
    ローカルファイルをクラウド上のファイルで置き換えますか？
    ローカルファイル（{ $local-path }）は、クラウド上のファイル（{ $cloud-path }）の完全なコピーになります。
    必要に応じて、ローカルファイルは更新または削除されます。
confirm-add-missing-roots = このルートを追加しますか?
no-missing-roots = 追加するルートが見つかりませんでした。
loading = ロード中...
preparing-backup-target = バックアップディレクトリを準備中...
updating-manifest = マニフェストを更新中...
no-cloud-changes = 同期する変更はありません
backups-are-valid = バックアップは正常です。
backups-are-invalid =
    これらゲームのバックアップは無効のようです。
    フルバックアップを新規作成しますか？
saves-found = セーブデータが見つかりました。
no-saves-found = セーブデータが見つかりませんでした。
# This is tacked on to form something like "Back up (no confirmation)",
# meaning we would perform an action without asking the user if they're sure.
suffix-no-confirmation = 確認なし
# This is shown when a setting will only take effect after closing and reopening Ludusavi.
suffix-restart-required = 再起動が必要
# This is shown next to experimental settings, like "Redirect Wine (experimental)".
suffix-experimental = experimental
prefix-error = エラー： { $message }
prefix-warning = 警告: { $message }
cloud-app-unavailable = { $app } が利用できないため、クラウドバックアップは無効です。
cloud-not-configured = クラウドシステムが設定されていないため、クラウドバックアップは無効です。
cloud-path-invalid = バックアップパスが無効なため、クラウドバックアップは無効です。
game-is-unrecognized = Ludusavi はこのゲームを認識していません。
game-has-nothing-to-restore = このゲームには復元できるバックアップがありません。
launch-game-after-error = それでもゲームを起動しますか？
game-did-not-launch = ゲームの起動に失敗しました。
backup-is-newer-than-current-data = 既存のバックアップは現在のデータより新しいです。
backup-is-older-than-current-data = 既存のバックアップは現在のデータより古いです。
back-up-specific-game =
    .confirm = { $game } のセーブデータをバックアップしますか？
    .failed = { $game } のセーブデータのバックアップに失敗しました
restore-specific-game =
    .confirm = { $game } のセーブデータを復元しますか？
    .failed = { $game } のセーブデータの復元に失敗しました
new-version-check = アプリケーションの更新を自動的に確認する
new-version-available = アプリケーションの更新が利用可能です: { $version }。リリースノートを表示しますか？
custom-game-will-override = このカスタムゲームはマニフェスト項目を上書きします
custom-game-will-extend = このカスタムゲームはマニフェスト項目を拡張します
operation-will-only-include-listed-games = 現在一覧に表示されているゲームのみ処理します
automatic-backup-enabled = Back up enabled games automatically when they close while Ludusavi is running
automatic-backup-exit-delay = Delay after exit (seconds)
automatic-backup-flatpak-warning = Automatic backup cannot detect games outside the Flatpak sandbox.
automatic-backup-notifications = Show desktop notifications when automatic backups finish
automatic-backup-poll-interval = Check interval (seconds)
automatic-backup-completed = Automatic backup completed
automatic-backup-unchanged = Automatic backup found no changes
automatic-backup-failed = Automatic backup failed
# {$time} is a clock time, such as 14:30.
backup-at-time = Backup at { $time }
close-to-tray = Keep running in the system tray when closed
