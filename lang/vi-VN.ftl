ludusavi = Ludusavi
language = Ngôn ngữ
game-name = Tên
total-games = Trò Chơi
file-size = Kích thước
file-location = Vị trí
overall = Tổng thể
status = Trạng thái
cli-unrecognized-games = Không có thông tin cho những trò chơi này:
cli-unable-to-request-confirmation = Không thể gửi yêu cầu xác nhận.
    .winpty-workaround = Nếu bạn đang dùng một trình giả lập Bash (ví dụ như Git Bash), hãy thử chạy winpty.
cli-backup-id-with-multiple-games = Không thể xác định ID sao lưu khi khôi phục nhiều trò chơi.
cli-invalid-backup-id = ID sao lưu không hợp lệ.
badge-failed = THẤT BẠI
badge-duplicates = DUPLICATES
badge-duplicated = DUPLICATED
badge-ignored = ĐÃ BỎ QUA
badge-redirected-from = TỪ: { $path }
badge-redirecting-to = ĐẾN: { $path }
some-entries-failed = Some entries failed to process; look for { badge-failed } in the output for details. Double check whether you can access those files or whether their paths are very long.
cli-game-line-item-redirected = Chuyển hướng từ: {$path}
cli-game-line-item-redirecting = Chuyển hướng đến: {$path}
button-backup = Sao lưu
button-preview = Xem trước
button-restore = Khôi phục
button-nav-backup = CHẾ ĐỘ SAO LƯU
button-nav-restore = CHẾ ĐỘ KHÔI PHỤC
button-nav-custom-games = CUSTOM GAMES
button-nav-other = KHÁC
button-add-game = Thêm trò chơi
button-continue = Tiếp tục
button-cancel = Hủy
button-cancelling = Hủy bỏ...
button-okay = Đồng ý
button-select-all = Chọn tất cả
button-deselect-all = Bỏ chọn tất cả
button-enable-all = Bật toàn bộ
button-disable-all = Tắt toàn bộ
button-customize = Tùy chỉnh
button-exit = Thoát
button-show = Show
button-comment = Ghi chú
button-lock = Khoá
button-unlock = Mở khoá
# This opens a download page.
button-get-app = Get { $app }
button-validate = Xác thực
button-override-manifest = Ghi đè manifest
button-extend-manifest = Mở rộng manifest
button-sort = Phân loại
button-download = Tải về
button-upload = Tải lên
button-ignore = Bỏ qua
no-roots-are-configured = Add some roots to back up even more data.
config-is-invalid = Error: The config file is invalid.
manifest-is-invalid = Error: The manifest file is invalid.
manifest-cannot-be-updated = Error: Unable to check for an update to the manifest file. Is your Internet connection down?
cannot-prepare-backup-target = Error: Unable to prepare backup target (either creating or emptying the folder). If you have the folder open in your file browser, try closing it: { $path }
unreadable-backup-mapping = Error: Unable to read this game's backup history, so it will not be backed up. Repair this file or move the game's backup folder to continue: { $path }
missing-backup-mapping = Error: This game's backup history file is missing, so it will not be backed up. Restore this file or move the game's backup folder to continue: { $path }
restoration-source-is-invalid = Error: The restoration source is invalid (either doesn't exist or isn't a directory). Please double check the location: { $path }
registry-issue = Error: Some registry entries were skipped.
unable-to-browse-file-system = Error: Unable to browse on your system.
unable-to-open-directory = Error: Unable to open directory:
unable-to-open-url = Lỗi: Không thể mở đường dẫn URL:
unable-to-configure-cloud = Unable to configure cloud.
unable-to-synchronize-with-cloud = Không thể đồng bộ với đám mây.
cloud-synchronize-conflict = Dữ liệu sao lưu trên máy của bạn xung đột với dữ liệu sao lưu trên đám mây. Hãy đăng tải hoặc tải về để xử lý vấn đề này.
command-unlaunched = Lệnh không được thực hiện: {$command}
command-terminated = Lệnh đột ngột kết thúc: {$command}
command-failed = Lệnh thực hiện thất bại với mã {$code}: {$command}
processed-games =
    { $total-games } { $total-games ->
        [one] game
       *[other] games
    }
processed-games-subset =
    { $processed-games } of { $total-games } { $total-games ->
        [one] game
       *[other] games
    }
processed-size-subset = { $processed-size } of { $total-size }
field-backup-target = Sao lưu đến:
field-restore-source = Phục hồi từ:
field-custom-files = Đường dẫn:
field-custom-registry = Registry:
field-sort = Sắp xếp:
field-redirect-source =
    .placeholder = Source (original location)
field-redirect-target =
    .placeholder = Target (new location)
field-roots = Roots:
field-backup-excluded-items = Backup exclusions:
field-redirects = Chuyển đến:
# This appears next to the number of full backups that you'd like to keep.
# A full backup includes all save files for a game.
field-retention-full = Full:
# This appears next to the number of differential backups that you'd like to keep.
# A differential backup includes only the files that have changed since the last full backup.
field-retention-differential = Differential:
field-backup-format = Định dạng:
field-backup-compression = Nén:
# The compression level determines how much compresison we perform.
field-backup-compression-level = Mức độ:
label-manifest = Manifest
# This shows the time when we checked for an update to the manifest.
label-checked = Đã kiểm tra
# This shows the time when we found an update to the manifest.
label-updated = Đã cập nhật
label-new = Mới
label-removed = Đã gỡ bỏ
label-comment = Ghi chú
label-unchanged = Chưa thay đổi
label-backup = Sao lưu
label-scan = Quét
label-filter = Bộ lọc
label-unique = Duy nhất
label-complete = Hoàn thành
label-partial = Partial
label-enabled = Kích hoạt
label-disabled = Vô hiệu hóa
# https://en.wikipedia.org/wiki/Thread_(computing)
label-threads = Chủ đề
label-cloud = Đám mây
# A "remote" is what Rclone calls cloud systems like Google Drive.
label-remote = Điều khiên
label-remote-name = Tên máy chủ
label-folder = Thư mục
# An executable file
label-executable = File Thực thi
# Options given to a command line program
label-arguments = Arguments
label-url = URL
# https://en.wikipedia.org/wiki/Host_(network)
label-host = Host
# https://en.wikipedia.org/wiki/Port_(computer_networking)
label-port = Cổng
label-username = Tên tài khoản
label-password = Mật khẩu
# This is a specific website or service that provides some cloud functionality.
# For example, Nextcloud and Owncloud are providers of WebDAV services.
label-provider = Bên cung cấp
label-custom = Tuỳ chỉnh
label-none = Trống
label-change-count = Changes: { $total }
label-unscanned = Không quét
# This refers to a local file on the computer
label-file = Tệp
label-game = Trò chơi
# Aliases are alternative titles for the same game.
label-alias = Biệt hiệu
label-original-name = Tên gốc
# Which manifest a game's data came from
label-source = Nguồn
# This refers to the main Ludusavi manifest: https://github.com/mtkennerly/ludusavi-manifest
label-primary-manifest = Primary manifest
# This refers to how we integrate a custom game with the manifest data.
label-integration = Integration
# This is a folder name where a specific game is installed
label-installed-name = Installed name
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
store-other-windows = Windows drive
# This would be a folder with typical Linux system folders,
# like "home" and "opt".
store-other-linux = Linux drive
# This would be a folder with typical Mac system folders,
# like "Applications" and "Users".
store-other-mac = Mac drive
store-other = Other
backup-format-simple = Simple
backup-format-zip = Zip
compression-none = None
# "Deflate" is a proper noun: https://en.wikipedia.org/wiki/Deflate
compression-deflate = Deflate
compression-bzip2 = Bzip2
compression-zstd = Zstd
theme = Chủ đề
theme-light = Sáng
theme-dark = Tối
redirect-bidirectional = Bidirectional
reverse-redirects-when-restoring = Reverse sequence of redirects when restoring
redirect-wine = Automatically redirect between Windows and Wine
show-disabled-games = Show disabled games
show-unchanged-games = Show unchanged games
show-unscanned-games = Show unscanned games
override-max-threads = Override max threads
synchronize-automatically = Tự động đồng bộ
prefer-alias-display = Display alias instead of original name
skip-unconstructive-backups = Skip backup when data would be removed, but not added or updated
explanation-for-exclude-store-screenshots = In backups, exclude store-specific screenshots
explanation-for-exclude-cloud-games = Không sao lưu những game có hỗ trợ sao lưu đám mây trên những nền tảng này
consider-doing-a-preview =
    If you haven't already, consider doing a preview first so that there
    are no surprises.
confirm-backup =
    Are you sure you want to proceed with the backup? { $path-action ->
        [merge] New save data will be merged into the target folder:
       *[create] The target folder will be created:
    }
confirm-restore =
    Are you sure you want to proceed with the restoration?
    This will overwrite any current files with the backups from here:
confirm-cloud-upload =
    Do you want to replace your cloud files with your local files?
    Your cloud files ({ $cloud-path }) will become an exact copy of your local files ({ $local-path }).
    Files in the cloud will be updated or deleted as necessary.
confirm-cloud-download =
    Do you want to replace your local files with your cloud files?
    Your local files ({ $local-path }) will become an exact copy of your cloud files ({ $cloud-path }).
    Local files will be updated or deleted as necessary.
confirm-add-missing-roots = Add these roots?
no-missing-roots = No additional roots found.
loading = Đang tải...
preparing-backup-target = Đang chuẩn bị thư mục sao lưu...
updating-manifest = Đang cập nhật manifest...
no-cloud-changes = Không có thay đổi nào để đồng bộ
backups-are-valid = Dữ liệu sao lưu của bạn hợp lệ.
backups-are-invalid =
    Dữ liệu sao lưu của những game này không hợp lệ.
    Bạn có muốn tạo những bản sao lưu đầy đủ mới cho những game này?
saves-found = Đã tìm thấy dữ liệu lưu trữ.
no-saves-found = Không tìm thấy dữ liệu lưu trữ.
# This is tacked on to form something like "Back up (no confirmation)",
# meaning we would perform an action without asking the user if they're sure.
suffix-no-confirmation = no confirmation
# This is shown when a setting will only take effect after closing and reopening Ludusavi.
suffix-restart-required = cần khởi động lại
# This is shown next to experimental settings, like "Redirect Wine (experimental)".
suffix-experimental = experimental
prefix-error = Lỗi: {$message}
prefix-warning = Cảnh báo: {$message}
cloud-app-unavailable = Dữ liệu sao lưu đám mây bị vô hiệu hóa vì {$app} không khả dụng.
cloud-not-configured = Dữ liệu đám mây bị vô hiệu hóa vì hệ thống đám mây chưa được cấu hình.
cloud-path-invalid = Dữ liệu đám mây bị vô hiệu hóa vì đường dẫn sao lưu không hợp lệ.
game-is-unrecognized = Ludusavi không thể nhận ra game này.
game-has-nothing-to-restore = Game này không có dữ liệu sao lưu để khôi phục.
launch-game-after-error = Mở game bằng mọi giá?
game-did-not-launch = Mở game thất bại.
backup-is-newer-than-current-data = Dữ liệu sao lưu đang mới hơn dữ liệu hiện có.
backup-is-older-than-current-data = Dữ liệu sao lưu đang cũ hơn dữ liệu hiện có.
back-up-specific-game =
    .confirm = Sao lưu dữ liệu lưu trữ cho {$game}?
    .failed = Sao lưu dữ liệu cho game {$game} thất bại
restore-specific-game =
    .confirm = Khôi phục dữ liệu cho game {$game}?
    .failed = Khôi phục dữ liệu cho game {$game} thất bại
new-version-check = Tự động kiểm tra bản cập nhật ứng dụng
new-version-available = Ứng dụng đã có bản cập nhật mới: {$version}. Bạn có muốn xem qua các ghi chú phát hành ?
custom-game-will-override = This custom game overrides a manifest entry
custom-game-will-extend = This custom game extends a manifest entry
operation-will-only-include-listed-games = This will only process the games that are currently listed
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
