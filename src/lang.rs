use std::sync::{LazyLock, Mutex};

use fluent::{FluentArgs, FluentResource, bundle::FluentBundle};
use intl_memoizer::concurrent::IntlLangMemoizer;
use itertools::Itertools;
use regex::Regex;
use unic_langid::LanguageIdentifier;

use crate::{
    prelude::{CommandError, Error, StrictPath, VARIANT},
    resource::{
        config::{BackupFormat, CustomGameKind, RedirectKind, Root, SortKey, Theme, ZipCompression},
        manifest::Store,
    },
    scan::{BackupError, OperationStatus, OperationStepDecision, ScanChange, game_filter},
};

const PATH: &str = "path";
const LOCAL_PATH: &str = "local-path";
const CLOUD_PATH: &str = "cloud-path";
const PATH_ACTION: &str = "path-action";
const PROCESSED_GAMES: &str = "processed-games";
const PROCESSED_SIZE: &str = "processed-size";
const TOTAL: &str = "total";
const TOTAL_GAMES: &str = "total-games";
const TOTAL_SIZE: &str = "total-size";
const COMMAND: &str = "command";
const CODE: &str = "code";
const MESSAGE: &str = "message";
const APP: &str = "app";
const GAME: &str = "game";
const TIME: &str = "time";
const VERSION: &str = "version";

pub const TRANSLATOR: Translator = Translator {};
pub const ADD_SYMBOL: &str = "+";
pub const CHANGE_SYMBOL: &str = "Δ";
pub const REMOVAL_SYMBOL: &str = "x";

fn title_case(text: &str) -> String {
    let lowercase = text.to_lowercase();
    let mut chars = lowercase.chars();
    match chars.next() {
        None => lowercase,
        Some(char) => format!("{}{}", char.to_uppercase(), chars.as_str()),
    }
}

// TODO: RTL blocked by https://github.com/iced-rs/iced/issues/250.
/// Display language.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub enum Language {
    /// Afrikaans
    #[serde(rename = "af-ZA")]
    Afrikaans,
    /// Arabic (experimental - currently has graphical display issues)
    #[serde(rename = "ar-SA")]
    Arabic,
    /// Simplified Chinese
    #[serde(rename = "zh-Hans")]
    ChineseSimplified,
    /// Traditional Chinese
    #[serde(rename = "zh-Hant")]
    ChineseTraditional,
    /// Czech
    #[serde(rename = "cs-CZ")]
    Czech,
    /// Dutch
    #[serde(rename = "nl-NL")]
    Dutch,
    /// English
    #[default]
    #[serde(rename = "en-US")]
    English,
    /// Esperanto
    #[serde(rename = "eo")]
    Esperanto,
    /// Filipino
    #[serde(rename = "fil-PH")]
    Filipino,
    /// Finnish
    #[serde(rename = "fi-FI")]
    Finnish,
    /// French
    #[serde(rename = "fr-FR")]
    French,
    /// German
    #[serde(rename = "de-DE")]
    German,
    /// Greek
    #[serde(rename = "el-GR")]
    Greek,
    /// Hebrew (experimental - currently has graphical display issues)
    #[serde(rename = "he-IL")]
    Hebrew,
    /// Hungarian
    #[serde(rename = "hu-HU")]
    Hungarian,
    /// Italian
    #[serde(rename = "it-IT")]
    Italian,
    /// Japanese
    #[serde(rename = "ja-JP")]
    Japanese,
    /// Korean
    #[serde(rename = "ko-KR")]
    Korean,
    /// Norwegian
    #[serde(rename = "no-NO")]
    Norwegian,
    /// Polish
    #[serde(rename = "pl-PL")]
    Polish,
    /// Brazilian Portuguese
    #[serde(rename = "pt-BR")]
    PortugueseBrazilian,
    /// Russian
    #[serde(rename = "ru-RU")]
    Russian,
    /// Spanish
    #[serde(rename = "es-ES")]
    Spanish,
    /// Swedish
    #[serde(rename = "sv-SE")]
    Swedish,
    /// Thai
    #[serde(rename = "th-TH")]
    Thai,
    /// Turkish
    #[serde(rename = "tr-TR")]
    Turkish,
    /// Ukrainian
    #[serde(rename = "uk-UA")]
    Ukrainian,
    /// Vietnamese
    #[serde(rename = "vi-VN")]
    Vietnamese,
}

impl Language {
    // These are sorted based on each language's native name.
    pub const ALL: &'static [Self] = &[
        Self::Afrikaans,
        Self::Czech,
        Self::German,
        Self::Greek,
        Self::English,
        Self::Spanish,
        Self::Esperanto,
        Self::Filipino,
        Self::French,
        Self::Italian,
        Self::Hungarian,
        Self::Dutch,
        Self::Norwegian,
        Self::Polish,
        Self::PortugueseBrazilian,
        Self::Russian,
        Self::Swedish,
        Self::Finnish,
        Self::Vietnamese,
        Self::Turkish,
        Self::Ukrainian,
        // Self::Arabic,
        // Self::Hebrew,
        Self::ChineseSimplified,
        Self::ChineseTraditional,
        Self::Japanese,
        Self::Korean,
        Self::Thai,
    ];

    pub fn id(&self) -> LanguageIdentifier {
        let id = match self {
            Self::Afrikaans => "af-ZA",
            Self::Arabic => "ar-SA",
            Self::ChineseSimplified => "zh-Hans",
            Self::ChineseTraditional => "zh-Hant",
            Self::Czech => "cs-CZ",
            Self::Dutch => "nl-NL",
            Self::English => "en-US",
            Self::Esperanto => "eo",
            Self::Filipino => "fil-PH",
            Self::Finnish => "fi-FI",
            Self::French => "fr-FR",
            Self::German => "de-DE",
            Self::Greek => "el-GR",
            Self::Hebrew => "he-IL",
            Self::Hungarian => "hu-HU",
            Self::Italian => "it-IT",
            Self::Japanese => "ja-JP",
            Self::Korean => "ko-KR",
            Self::Norwegian => "no-NO",
            Self::Polish => "pl-PL",
            Self::PortugueseBrazilian => "pt-BR",
            Self::Russian => "ru-RU",
            Self::Spanish => "es-ES",
            Self::Swedish => "sv-SE",
            Self::Thai => "th-TH",
            Self::Turkish => "tr-TR",
            Self::Ukrainian => "uk-UA",
            Self::Vietnamese => "vi-VN",
        };
        id.parse().unwrap()
    }

    fn name(&self) -> &'static str {
        match self {
            Language::Afrikaans => "Afrikaans",
            Language::Arabic => "العربية",
            Language::ChineseSimplified => "中文（简体）",
            Language::ChineseTraditional => "中文（繁體）",
            Language::Czech => "Čeština",
            Language::Dutch => "Nederlands",
            Language::English => "English",
            Language::Esperanto => "Esperanto",
            Language::Filipino => "Filipino",
            Language::Finnish => "Suomi",
            Language::French => "Français",
            Language::German => "Deutsch",
            Language::Greek => "Ελληνικά",
            Language::Hebrew => "עברית",
            Language::Hungarian => "Magyar",
            Language::Italian => "Italiano",
            Language::Japanese => "日本語",
            Language::Korean => "한국어",
            Language::Norwegian => "Norsk",
            Language::Polish => "Polski",
            Language::PortugueseBrazilian => "Português brasileiro",
            Language::Russian => "Русский язык",
            Language::Spanish => "Español",
            Language::Swedish => "Svenska",
            Language::Thai => "ภาษาไทย",
            Language::Turkish => "Türkçe",
            Language::Ukrainian => "Украї́нська мо́ва",
            Language::Vietnamese => "Tiếng Việt",
        }
    }

    fn completion(&self) -> u8 {
        match self {
            Language::Afrikaans => 2,
            Language::Arabic => 86,
            Language::ChineseSimplified => 86,
            Language::ChineseTraditional => 77,
            Language::Czech => 3,
            Language::Dutch => 78,
            Language::English => 100,
            Language::Esperanto => 14,
            Language::Filipino => 26,
            Language::Finnish => 72,
            Language::French => 86,
            Language::German => 86,
            Language::Greek => 4,
            Language::Hebrew => 4,
            Language::Hungarian => 17,
            Language::Italian => 86,
            Language::Japanese => 86,
            Language::Korean => 71,
            Language::Norwegian => 86,
            Language::Polish => 84,
            Language::PortugueseBrazilian => 86,
            Language::Russian => 86,
            Language::Spanish => 85,
            Language::Swedish => 4,
            Language::Thai => 18,
            Language::Turkish => 86,
            Language::Ukrainian => 31,
            Language::Vietnamese => 40,
        }
    }

    fn ftl(&self) -> &'static str {
        match self {
            Language::Afrikaans => include_str!("../lang/af-ZA.ftl"),
            Language::Arabic => include_str!("../lang/ar-SA.ftl"),
            Language::ChineseSimplified => include_str!("../lang/zh-CN.ftl"),
            Language::ChineseTraditional => include_str!("../lang/zh-TW.ftl"),
            Language::Czech => include_str!("../lang/cs-CZ.ftl"),
            Language::Dutch => include_str!("../lang/nl-NL.ftl"),
            Language::English => include_str!("../lang/en-US.ftl"),
            Language::Esperanto => include_str!("../lang/eo-UY.ftl"),
            Language::Filipino => include_str!("../lang/fil-PH.ftl"),
            Language::Finnish => include_str!("../lang/fi-FI.ftl"),
            Language::French => include_str!("../lang/fr-FR.ftl"),
            Language::German => include_str!("../lang/de-DE.ftl"),
            Language::Greek => include_str!("../lang/el-GR.ftl"),
            Language::Hebrew => include_str!("../lang/he-IL.ftl"),
            Language::Hungarian => include_str!("../lang/hu-HU.ftl"),
            Language::Italian => include_str!("../lang/it-IT.ftl"),
            Language::Japanese => include_str!("../lang/ja-JP.ftl"),
            Language::Korean => include_str!("../lang/ko-KR.ftl"),
            Language::Norwegian => include_str!("../lang/no-NO.ftl"),
            Language::Polish => include_str!("../lang/pl-PL.ftl"),
            Language::PortugueseBrazilian => include_str!("../lang/pt-BR.ftl"),
            Language::Russian => include_str!("../lang/ru-RU.ftl"),
            Language::Spanish => include_str!("../lang/es-ES.ftl"),
            Language::Swedish => include_str!("../lang/sv-SE.ftl"),
            Language::Thai => include_str!("../lang/th-TH.ftl"),
            Language::Turkish => include_str!("../lang/tr-TR.ftl"),
            Language::Ukrainian => include_str!("../lang/uk-UA.ftl"),
            Language::Vietnamese => include_str!("../lang/vi-VN.ftl"),
        }
    }
}

impl ToString for Language {
    fn to_string(&self) -> String {
        match self {
            Self::English => self.name().to_string(),
            _ => format!("{} ({}%)", self.name(), self.completion()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Translator {}

static LANGUAGE: Mutex<Language> = Mutex::new(Language::English);

static BUNDLE: LazyLock<Mutex<FluentBundle<FluentResource, IntlLangMemoizer>>> = LazyLock::new(|| {
    let ftl = include_str!("../lang/en-US.ftl").to_owned();
    let res = FluentResource::try_new(ftl).expect("Failed to parse Fluent file content.");

    let mut bundle = FluentBundle::new_concurrent(vec![Language::English.id()]);
    bundle.set_use_isolating(false);

    bundle
        .add_resource(res)
        .expect("Failed to add Fluent resources to the bundle.");

    Mutex::new(bundle)
});

fn apply_language(bundle: &mut FluentBundle<FluentResource, IntlLangMemoizer>, language: Language) {
    let ftl = language.ftl().to_owned();
    let res = FluentResource::try_new(ftl).expect("Failed to parse Fluent file content.");
    bundle.locales = vec![language.id()];
    bundle.add_resource_overriding(res);
}

fn set_language(language: Language) {
    let mut bundle = BUNDLE.lock().unwrap();
    apply_language(&mut bundle, language);

    let mut last_language = LANGUAGE.lock().unwrap();
    *last_language = language;
}

static RE_EXTRA_SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([^\r\n ]) {2,}").unwrap());
static RE_EXTRA_LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([^\r\n ])[\r\n]([^\r\n ])").unwrap());
static RE_EXTRA_PARAGRAPHS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([^\r\n ])[\r\n]{2,}([^\r\n ])").unwrap());

fn translate(id: &str) -> String {
    translate_args(id, &FluentArgs::new())
}

fn translate_args_from_bundle(
    bundle: &FluentBundle<FluentResource, IntlLangMemoizer>,
    id: &str,
    args: &FluentArgs,
) -> String {
    let parts: Vec<&str> = id.splitn(2, '.').collect();
    let (name, attr) = if parts.len() < 2 {
        (id, None)
    } else {
        (parts[0], Some(parts[1]))
    };

    let message = match bundle.get_message(name) {
        Some(x) => x,
        None => return format!("fluent-no-message={name}"),
    };

    let pattern = match attr {
        None => match message.value() {
            Some(x) => x,
            None => return format!("fluent-no-message-value={id}"),
        },
        Some(attr) => match message.get_attribute(attr) {
            Some(x) => x.value(),
            None => return format!("fluent-no-attr={id}"),
        },
    };
    let mut errors = vec![];
    let value = bundle.format_pattern(pattern, Some(args), &mut errors);

    RE_EXTRA_PARAGRAPHS
        .replace_all(
            &RE_EXTRA_LINES.replace_all(&RE_EXTRA_SPACES.replace_all(&value, "${1} "), "${1} ${2}"),
            "${1}\n\n${2}",
        )
        .to_string()
}

fn translate_args(id: &str, args: &FluentArgs) -> String {
    let bundle = match BUNDLE.lock() {
        Ok(x) => x,
        Err(_) => return "fluent-cannot-lock".to_string(),
    };

    translate_args_from_bundle(&bundle, id, args)
}

fn format_field(language: Language, text: &str) -> String {
    match language {
        Language::French => format!("{text} :"),
        _ => format!("{text}:"),
    }
}

impl Translator {
    pub fn set_language(&self, language: Language) {
        set_language(Language::English);
        if language != Language::English {
            set_language(language);
        }
    }

    pub fn app_name(&self) -> String {
        translate("ludusavi")
    }

    pub fn window_title(&self) -> String {
        let name = self.app_name();
        match VARIANT {
            Some(variant) => format!("{} v{} ({})", name, *crate::prelude::VERSION, variant),
            None => format!("{} v{}", name, *crate::prelude::VERSION),
        }
    }

    pub fn pcgamingwiki(&self) -> String {
        "PCGamingWiki".to_string()
    }

    pub fn comment_button(&self) -> String {
        translate("button-comment")
    }

    pub fn lock_button(&self) -> String {
        translate("button-lock")
    }

    pub fn unlock_button(&self) -> String {
        translate("button-unlock")
    }

    pub fn handle_error(&self, error: &Error) -> String {
        match error {
            Error::ConfigInvalid { why } => self.config_is_invalid(why),
            Error::ManifestInvalid { why, identifier } => self.manifest_is_invalid(why, identifier.as_deref()),
            Error::ManifestCannotBeUpdated { identifier } => self.manifest_cannot_be_updated(identifier.as_deref()),
            Error::CliUnrecognizedGames { games } => self.cli_unrecognized_games(games),
            Error::CliUnableToRequestConfirmation => self.cli_unable_to_request_confirmation(),
            Error::CliBackupIdWithMultipleGames => self.cli_backup_id_with_multiple_games(),
            Error::CliInvalidBackupId => self.cli_invalid_backup_id(),
            Error::NoSaveDataFound => self.notify_single_game_status(false),
            Error::GameIsUnrecognized => self.game_is_unrecognized(),
            Error::SomeEntriesFailed => self.some_entries_failed(),
            Error::CannotPrepareBackupTarget { path } => self.cannot_prepare_backup_target(path),
            Error::UnreadableBackupMapping { path, why } => self.unreadable_backup_mapping(path, why),
            Error::UnableToSaveBackupMapping { path, why } => self.unable_to_save_backup_mapping(path, why),
            Error::BackupEditFailed { game, source } => self.backup_edit_failed(game, source),
            Error::MissingBackupMapping { path } => self.missing_backup_mapping(path),
            Error::RestorationSourceInvalid { path } => self.restoration_source_is_invalid(path),
            Error::RegistryIssue => self.registry_issue(),
            Error::UnableToOpenDir(path) => self.unable_to_open_dir(path),
            Error::UnableToOpenUrl(url) => self.unable_to_open_url(url),
            Error::RcloneUnavailable => self.rclone_unavailable(),
            Error::CloudNotConfigured => self.cloud_not_configured(),
            Error::CloudPathInvalid => self.cloud_path_invalid(),
            Error::UnableToConfigureCloud(error) => {
                format!(
                    "{}\n\n{}",
                    self.prefix_error(&self.unable_to_configure_cloud()),
                    self.handle_command_error(error)
                )
            }
            Error::UnableToSynchronizeCloud(error) => {
                format!(
                    "{}\n\n{}",
                    self.prefix_error(&self.unable_to_synchronize_with_cloud()),
                    self.handle_command_error(error)
                )
            }
            Error::CloudConflict => TRANSLATOR.prefix_error(&TRANSLATOR.cloud_synchronize_conflict()),
            Error::GameDidNotLaunch { why } => format!("{}\n\n{}", self.game_did_not_launch(), self.prefix_error(why)),
        }
    }

    fn handle_command_error(&self, error: &CommandError) -> String {
        let mut args = FluentArgs::new();
        args.set(COMMAND, error.command());
        match error {
            CommandError::Launched { raw, .. } => {
                format!("{}\n\n{}", translate_args("command-unlaunched", &args), raw)
            }
            CommandError::Terminated { .. } => translate_args("command-terminated", &args),
            CommandError::Exited {
                code, stdout, stderr, ..
            } => {
                args.set(CODE, code);
                let mut out = translate_args("command-failed", &args);

                if let Some(stdout) = stdout {
                    out.push_str("\n\n");
                    out.push_str(stdout);
                }

                if let Some(stderr) = stderr {
                    out.push_str("\n\n");
                    out.push_str(stderr);
                }

                out
            }
            CommandError::Unstopped { raw, .. } => {
                format!("{}\n\n{}", translate_args("command-unstopped", &args), raw)
            }
        }
    }

    pub fn cli_unrecognized_games(&self, games: &[String]) -> String {
        let prefix = translate("cli-unrecognized-games");
        let lines = games.iter().map(|x| format!("  - {x}")).join("\n");
        format!("{prefix}\n{lines}")
    }

    pub fn cli_unable_to_request_confirmation(&self) -> String {
        #[cfg(target_os = "windows")]
        let extra_note = translate("cli-unable-to-request-confirmation.winpty-workaround");

        #[cfg(not(target_os = "windows"))]
        let extra_note = "";

        format!("{} {}", translate("cli-unable-to-request-confirmation"), extra_note)
    }

    pub fn cli_backup_id_with_multiple_games(&self) -> String {
        translate("cli-backup-id-with-multiple-games")
    }

    pub fn cli_invalid_backup_id(&self) -> String {
        translate("cli-invalid-backup-id")
    }

    pub fn cloud_not_configured(&self) -> String {
        translate("cloud-not-configured")
    }

    pub fn cloud_path_invalid(&self) -> String {
        translate("cloud-path-invalid")
    }

    pub fn some_entries_failed(&self) -> String {
        translate("some-entries-failed")
    }

    fn label(&self, text: &str) -> String {
        format!("[{text}]")
    }

    pub fn label_failed(&self) -> String {
        self.label(&self.badge_failed())
    }

    pub fn label_duplicates(&self) -> String {
        self.label(&self.badge_duplicates())
    }

    pub fn label_duplicated(&self) -> String {
        self.label(&self.badge_duplicated())
    }

    pub fn label_ignored(&self) -> String {
        self.label(&self.badge_ignored())
    }

    pub fn field(&self, text: &str) -> String {
        let language = LANGUAGE.lock().unwrap();
        format_field(*language, text)
    }

    pub fn field_language(&self) -> String {
        self.field(&translate("language"))
    }

    pub fn field_theme(&self) -> String {
        self.field(&translate("theme"))
    }

    pub fn badge_failed(&self) -> String {
        translate("badge-failed")
    }

    pub fn badge_duplicates(&self) -> String {
        translate("badge-duplicates")
    }

    pub fn badge_duplicated(&self) -> String {
        translate("badge-duplicated")
    }

    pub fn badge_ignored(&self) -> String {
        translate("badge-ignored")
    }

    pub fn badge_redirected_from(&self, original: &StrictPath) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, original.render());
        translate_args("badge-redirected-from", &args)
    }

    pub fn badge_redirecting_to(&self, path: &StrictPath) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, path.render());
        translate_args("badge-redirecting-to", &args)
    }

    pub fn cli_game_header(
        &self,
        name: &str,
        bytes: u64,
        decision: &OperationStepDecision,
        duplicated: bool,
        change: ScanChange,
        failed: bool,
    ) -> String {
        let mut labels = vec![];
        match change {
            ScanChange::New => {
                labels.push(format!("[{}]", crate::lang::ADD_SYMBOL));
            }
            ScanChange::Different => {
                labels.push(format!("[{}]", crate::lang::CHANGE_SYMBOL));
            }
            ScanChange::Removed | ScanChange::Same | ScanChange::Unknown => (),
        }
        if failed {
            labels.push(self.label_failed());
        }
        if *decision == OperationStepDecision::Ignored {
            labels.push(self.label_ignored());
        }
        if duplicated {
            labels.push(self.label_duplicates());
        }

        if labels.is_empty() {
            format!("{} [{}]:", name, self.adjusted_size(bytes))
        } else {
            format!("{} [{}] {}:", name, self.adjusted_size(bytes), labels.join(" "))
        }
    }

    pub fn cli_game_line_item(
        &self,
        item: &str,
        successful: bool,
        ignored: bool,
        duplicated: bool,
        change: ScanChange,
        nested: bool,
    ) -> String {
        let mut parts = vec![];
        match change {
            ScanChange::Same | ScanChange::Unknown => (),
            ScanChange::New => parts.push(format!("[{ADD_SYMBOL}]")),
            ScanChange::Different => parts.push(format!("[{CHANGE_SYMBOL}]")),
            ScanChange::Removed => parts.push(format!("[{REMOVAL_SYMBOL}]")),
        }
        if !successful {
            parts.push(self.label_failed());
        }
        if ignored {
            parts.push(self.label_ignored());
        }
        if duplicated {
            parts.push(self.label_duplicated());
        }
        parts.push(item.to_string());

        if nested {
            format!("    - {}", parts.join(" "))
        } else {
            format!("  - {}", parts.join(" "))
        }
    }

    pub fn cli_game_line_item_redirected(&self, item: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, item);
        format!("    - {}", translate_args("cli-game-line-item-redirected", &args),)
    }

    pub fn cli_game_line_item_redirecting(&self, item: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, item);
        format!("    - {}", translate_args("cli-game-line-item-redirecting", &args),)
    }

    pub fn cli_game_line_item_error(&self, error: &BackupError) -> String {
        format!("    - {}", error.message())
    }

    pub fn cli_summary(&self, status: &OperationStatus, location: &StrictPath) -> String {
        let new_games = if status.changed_games.new > 0 {
            format!(" [{}{}]", crate::lang::ADD_SYMBOL, status.changed_games.new)
        } else {
            "".to_string()
        };
        let changed_games = if status.changed_games.different > 0 {
            format!(" [{}{}]", crate::lang::CHANGE_SYMBOL, status.changed_games.different)
        } else {
            "".to_string()
        };

        format!(
            "{}:\n  {}: {}{}{}\n  {}: {}\n  {}: {}",
            translate("overall"),
            translate("total-games"),
            if status.processed_all_games() {
                status.processed_games.to_string()
            } else {
                format!("{} / {}", status.processed_games, status.total_games)
            },
            new_games,
            changed_games,
            translate("file-size"),
            if status.processed_all_bytes() {
                self.adjusted_size(status.processed_bytes)
            } else {
                format!(
                    "{} / {}",
                    self.adjusted_size(status.processed_bytes),
                    self.adjusted_size(status.total_bytes)
                )
            },
            translate("file-location"),
            location.render(),
        )
    }

    pub fn backup_button(&self) -> String {
        translate("button-backup")
    }

    pub fn backup_button_no_confirmation(&self) -> String {
        format!("{} ({})", self.backup_button(), self.suffix_no_confirmation())
    }

    pub fn preview_button(&self) -> String {
        translate("button-preview")
    }

    pub fn preview_button_in_custom_mode(&self) -> String {
        format!("{} ({})", self.preview_button(), self.backup_button().to_lowercase())
    }

    pub fn restore_button(&self) -> String {
        translate("button-restore")
    }

    pub fn restore_button_no_confirmation(&self) -> String {
        format!("{} ({})", self.restore_button(), self.suffix_no_confirmation())
    }

    pub fn nav_backup_button(&self) -> String {
        translate("button-nav-backup")
    }

    pub fn nav_restore_button(&self) -> String {
        translate("button-nav-restore")
    }

    pub fn nav_custom_games_button(&self) -> String {
        translate("button-nav-custom-games")
    }

    pub fn custom_games_label(&self) -> String {
        title_case(&self.nav_custom_games_button())
    }

    pub fn nav_other_button(&self) -> String {
        translate("button-nav-other")
    }

    pub fn customize_button(&self) -> String {
        translate("button-customize")
    }

    pub fn no_missing_roots(&self) -> String {
        translate("no-missing-roots")
    }

    pub fn loading(&self) -> String {
        translate("loading")
    }

    pub fn updating_manifest(&self) -> String {
        translate("updating-manifest")
    }

    pub fn backups_are_valid(&self) -> String {
        translate("backups-are-valid")
    }

    pub fn backups_are_invalid(&self) -> String {
        translate("backups-are-invalid")
    }

    pub fn confirm_add_missing_roots(&self, roots: &[Root]) -> String {
        use std::fmt::Write;
        let mut msg = translate("confirm-add-missing-roots") + "\n";

        for root in roots {
            let path2 = match &root {
                Root::Lutris(root) => root
                    .database
                    .as_ref()
                    .map(|x| format!(" + {}", x.render()))
                    .unwrap_or_default(),
                _ => "".to_string(),
            };
            let _ = &write!(
                msg,
                "\n[{}] {} {}",
                self.store(&root.store()),
                root.path().render(),
                path2
            );
        }

        msg
    }

    pub fn add_game_button(&self) -> String {
        translate("button-add-game")
    }

    pub fn continue_button(&self) -> String {
        translate("button-continue")
    }

    pub fn cancel_button(&self) -> String {
        translate("button-cancel")
    }

    pub fn cancelling_button(&self) -> String {
        translate("button-cancelling")
    }

    pub fn okay_button(&self) -> String {
        translate("button-okay")
    }

    #[allow(unused)]
    pub fn select_all_button(&self) -> String {
        translate("button-select-all")
    }

    #[allow(unused)]
    pub fn deselect_all_button(&self) -> String {
        translate("button-deselect-all")
    }

    pub fn enable_all_button(&self) -> String {
        translate("button-enable-all")
    }

    pub fn disable_all_button(&self) -> String {
        translate("button-disable-all")
    }

    pub fn exit_button(&self) -> String {
        translate("button-exit")
    }

    /// Not translated because the configured language is unknown when the config is invalid.
    pub fn reset_all_settings_button(&self) -> String {
        "Reset all settings".to_string()
    }

    pub fn show_button(&self) -> String {
        translate("button-show")
    }

    pub fn get_rclone_button(&self) -> String {
        let mut args = FluentArgs::new();
        args.set(APP, "Rclone");
        translate_args("button-get-app", &args)
    }

    pub fn validate_button(&self) -> String {
        translate("button-validate")
    }

    pub fn override_manifest_button(&self) -> String {
        translate("button-override-manifest")
    }

    pub fn extend_manifest_button(&self) -> String {
        translate("button-extend-manifest")
    }

    pub fn sort_button(&self) -> String {
        translate("button-sort")
    }

    pub fn download_button(&self) -> String {
        translate("button-download")
    }

    pub fn upload_button(&self) -> String {
        translate("button-upload")
    }

    pub fn ignore_button(&self) -> String {
        translate("button-ignore")
    }

    pub fn use_placeholder_button(&self) -> String {
        translate("button-use-placeholder")
    }

    pub fn no_roots_are_configured(&self) -> String {
        translate("no-roots-are-configured")
    }

    pub fn config_is_invalid(&self, why: &str) -> String {
        format!("{}\n{}", translate("config-is-invalid"), why)
    }

    /// Not translated because the configured language is unknown when the config is invalid.
    pub fn confirm_reset_config(&self, error: &Error) -> String {
        format!(
            "{}\n\nReset all settings to default? You will have to redo any customized configuration you had. The invalid file will be moved to {}.",
            self.handle_error(error),
            crate::resource::config::Config::INVALID_FILE,
        )
    }

    /// Not translated because the configured language is unknown when the config is invalid.
    pub fn config_reset(&self) -> String {
        "Default settings have been saved. Please review the configuration before trying again.".to_string()
    }

    pub fn manifest_is_invalid(&self, why: &str, identifier: Option<&str>) -> String {
        let message = translate("manifest-is-invalid");
        let identifier = identifier.map(|x| format!(" ({x})")).unwrap_or("".to_string());
        format!("{message}{identifier}\n{why}")
    }

    pub fn manifest_cannot_be_updated(&self, identifier: Option<&str>) -> String {
        let message = translate("manifest-cannot-be-updated");
        let identifier = identifier.map(|x| format!(" ({x})")).unwrap_or("".to_string());
        format!("{message}{identifier}")
    }

    pub fn cannot_prepare_backup_target(&self, target: &StrictPath) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, target.render());
        translate_args("cannot-prepare-backup-target", &args)
    }

    pub fn unreadable_backup_mapping(&self, path: &StrictPath, why: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, path.render());
        let message = translate_args("unreadable-backup-mapping", &args);
        format!("{message} ({why})")
    }

    pub fn unable_to_save_backup_mapping(&self, path: &StrictPath, why: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, path.render());
        let message = translate_args("unable-to-save-backup-mapping", &args);
        format!("{message} ({why})")
    }

    pub fn backup_edit_failed(&self, game: &str, source: &Error) -> String {
        let mut args = FluentArgs::new();
        args.set(GAME, game);
        format!(
            "{}\n\n{}",
            translate_args("backup-edit-failed", &args),
            self.handle_error(source)
        )
    }

    pub fn missing_backup_mapping(&self, path: &StrictPath) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, path.render());
        translate_args("missing-backup-mapping", &args)
    }

    pub fn restoration_source_is_invalid(&self, source: &StrictPath) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH, source.render());
        translate_args("restoration-source-is-invalid", &args)
    }

    pub fn registry_issue(&self) -> String {
        translate("registry-issue")
    }

    #[allow(unused)]
    pub fn unable_to_browse_file_system(&self) -> String {
        translate("unable-to-browse-file-system")
    }

    pub fn unable_to_open_dir(&self, path: &StrictPath) -> String {
        format!("{}\n\n{}", translate("unable-to-open-directory"), path.resolve())
    }

    pub fn unable_to_open_url(&self, url: &str) -> String {
        format!("{}\n\n{}", translate("unable-to-open-url"), url)
    }

    pub fn unable_to_configure_cloud(&self) -> String {
        translate("unable-to-configure-cloud")
    }

    pub fn unable_to_synchronize_with_cloud(&self) -> String {
        translate("unable-to-synchronize-with-cloud")
    }

    pub fn cloud_synchronize_conflict(&self) -> String {
        translate("cloud-synchronize-conflict")
    }

    pub fn adjusted_size(&self, bytes: u64) -> String {
        let byte = byte_unit::Byte::from(bytes);
        let adjusted_byte = byte.get_appropriate_unit(byte_unit::UnitType::Binary);
        format!("{adjusted_byte:.2}")
    }

    pub fn processed_games(&self, status: &OperationStatus) -> String {
        let mut args = FluentArgs::new();
        args.set(TOTAL_GAMES, status.total_games);
        args.set(PROCESSED_GAMES, status.processed_games);

        if status.processed_all_games() {
            translate_args("processed-games", &args)
        } else {
            translate_args("processed-games-subset", &args)
        }
    }

    pub fn processed_bytes(&self, status: &OperationStatus) -> String {
        if status.processed_all_bytes() {
            self.adjusted_size(status.total_bytes)
        } else {
            let mut args = FluentArgs::new();
            args.set(TOTAL_SIZE, self.adjusted_size(status.total_bytes));
            args.set(PROCESSED_SIZE, self.adjusted_size(status.processed_bytes));
            translate_args("processed-size-subset", &args)
        }
    }

    pub fn processed_subset(&self, total: usize, processed: usize) -> String {
        let mut args = FluentArgs::new();
        args.set(TOTAL_SIZE, total as u64);
        args.set(PROCESSED_SIZE, processed as u64);
        translate_args("processed-size-subset", &args)
    }

    pub fn backup_target_label(&self) -> String {
        translate("field-backup-target")
    }

    pub fn restore_source_label(&self) -> String {
        translate("field-restore-source")
    }

    pub fn custom_files_label(&self) -> String {
        translate("field-custom-files")
    }

    pub fn custom_registry_label(&self) -> String {
        translate("field-custom-registry")
    }

    pub fn custom_installed_name_label(&self) -> String {
        translate("label-installed-name")
    }

    pub fn sort_label(&self) -> String {
        translate("field-sort")
    }

    pub fn store(&self, store: &Store) -> String {
        translate(match store {
            Store::Ea => "store-ea",
            Store::Epic => "store-epic",
            Store::Faugus => "store-faugus",
            Store::Gog => "store-gog",
            Store::GogGalaxy => "store-gog-galaxy",
            Store::Heroic => "store-heroic",
            Store::Legendary => "store-legendary",
            Store::Lutris => "store-lutris",
            Store::Microsoft => "store-microsoft",
            Store::Origin => "store-origin",
            Store::Prime => "store-prime",
            Store::Steam => "store-steam",
            Store::Uplay => "store-uplay",
            Store::OtherHome => "store-other-home",
            Store::OtherWine => "store-other-wine",
            Store::OtherWindows => "store-other-windows",
            Store::OtherLinux => "store-other-linux",
            Store::OtherMac => "store-other-mac",
            Store::Other => "store-other",
        })
    }

    pub fn sort_key(&self, key: &SortKey) -> String {
        translate(match key {
            SortKey::Name => "game-name",
            SortKey::Size => "file-size",
            SortKey::Status => "status",
        })
    }

    pub fn filter_uniqueness(&self, filter: game_filter::Uniqueness) -> String {
        match filter {
            game_filter::Uniqueness::Unique => translate("label-unique"),
            game_filter::Uniqueness::Duplicate => title_case(&self.badge_duplicated()),
        }
    }

    pub fn filter_completeness(&self, filter: game_filter::Completeness) -> String {
        translate(match filter {
            game_filter::Completeness::Complete => "label-complete",
            game_filter::Completeness::Partial => "label-partial",
        })
    }

    pub fn filter_enablement(&self, filter: game_filter::Enablement) -> String {
        translate(match filter {
            game_filter::Enablement::Enabled => "label-enabled",
            game_filter::Enablement::Disabled => "label-disabled",
        })
    }

    pub fn filter_freshness(&self, filter: game_filter::Change) -> String {
        translate(match filter {
            game_filter::Change::New => "label-new",
            game_filter::Change::Updated => "label-updated",
            game_filter::Change::Unscanned => "label-unscanned",
            game_filter::Change::Unchanged => "label-unchanged",
        })
    }

    pub fn backup_format(&self, key: &BackupFormat) -> String {
        translate(match key {
            BackupFormat::Simple => "backup-format-simple",
            BackupFormat::Zip => "backup-format-zip",
        })
    }

    pub fn backup_compression(&self, key: &ZipCompression) -> String {
        translate(match key {
            ZipCompression::None => "compression-none",
            ZipCompression::Deflate => "compression-deflate",
            ZipCompression::Bzip2 => "compression-bzip2",
            ZipCompression::Zstd => "compression-zstd",
        })
    }

    pub fn theme_name(&self, theme: &Theme) -> String {
        translate(match theme {
            Theme::System => "label-system",
            Theme::Light => "theme-light",
            Theme::Dark => "theme-dark",
        })
    }

    pub fn redirect_kind(&self, redirect: &RedirectKind) -> String {
        match redirect {
            RedirectKind::Backup => self.backup_button(),
            RedirectKind::Restore => self.restore_button(),
            RedirectKind::Bidirectional => translate("redirect-bidirectional"),
        }
    }

    pub fn reverse_redirects_when_restoring(&self) -> String {
        translate("reverse-redirects-when-restoring")
    }

    pub fn redirect_wine(&self) -> String {
        format!("{} ({})", translate("redirect-wine"), self.suffix_experimental())
    }

    pub fn game_label(&self) -> String {
        translate("label-game")
    }

    pub fn alias_label(&self) -> String {
        translate("label-alias")
    }

    pub fn original_name_label(&self) -> String {
        translate("label-original-name")
    }

    pub fn original_name_field(&self) -> String {
        self.field(&self.original_name_label())
    }

    pub fn source_label(&self) -> String {
        translate("label-source")
    }

    pub fn source_field(&self) -> String {
        self.field(&self.source_label())
    }

    pub fn primary_manifest_label(&self) -> String {
        translate("label-primary-manifest")
    }

    pub fn integration_label(&self) -> String {
        translate("label-integration")
    }

    pub fn custom_game_kind(&self, kind: &CustomGameKind) -> String {
        match kind {
            CustomGameKind::Game => self.game_label(),
            CustomGameKind::Alias => self.alias_label(),
        }
    }

    pub fn redirect_source_placeholder(&self) -> String {
        translate("field-redirect-source.placeholder")
    }

    pub fn redirect_target_placeholder(&self) -> String {
        translate("field-redirect-target.placeholder")
    }

    pub fn custom_game_name_placeholder(&self) -> String {
        translate("game-name")
    }

    pub fn search_game_name_placeholder(&self) -> String {
        translate("game-name")
    }

    pub fn show_disabled_games(&self) -> String {
        translate("show-disabled-games")
    }

    pub fn show_unchanged_games(&self) -> String {
        translate("show-unchanged-games")
    }

    pub fn show_unscanned_games(&self) -> String {
        translate("show-unscanned-games")
    }

    pub fn override_max_threads(&self) -> String {
        format!(
            "{} ({})",
            translate("override-max-threads"),
            self.suffix_restart_required()
        )
    }

    pub fn explanation_for_exclude_store_screenshots(&self) -> String {
        translate("explanation-for-exclude-store-screenshots")
    }

    pub fn explanation_for_exclude_cloud_games(&self) -> String {
        translate("explanation-for-exclude-cloud-games")
    }

    pub fn roots_label(&self) -> String {
        translate("field-roots")
    }

    pub fn wine_prefix(&self) -> String {
        self.store(&Store::OtherWine)
    }

    pub fn ignored_items_label(&self) -> String {
        translate("field-backup-excluded-items")
    }

    pub fn redirects_label(&self) -> String {
        translate("field-redirects")
    }

    pub fn retention_label(&self) -> String {
        translate("label-retention")
    }

    pub fn full_retention(&self) -> String {
        translate("field-retention-full")
    }

    pub fn differential_retention(&self) -> String {
        translate("field-retention-differential")
    }

    pub fn backup_format_field(&self) -> String {
        translate("field-backup-format")
    }

    pub fn backup_compression_field(&self) -> String {
        translate("field-backup-compression")
    }

    pub fn backup_compression_level_field(&self) -> String {
        translate("field-backup-compression-level")
    }

    pub fn manifest_label(&self) -> String {
        self.field(&translate("label-manifest"))
    }

    pub fn checked_label(&self) -> String {
        self.field(&translate("label-checked"))
    }

    pub fn updated_label(&self) -> String {
        self.field(&translate("label-updated"))
    }

    pub fn comment_label(&self) -> String {
        translate("label-comment")
    }

    pub fn backup_label(&self) -> String {
        translate("label-backup")
    }

    pub fn backup_field(&self) -> String {
        self.field(&self.backup_label())
    }

    pub fn scan_label(&self) -> String {
        translate("label-scan")
    }

    pub fn scan_field(&self) -> String {
        self.field(&self.scan_label())
    }

    pub fn filter_label(&self) -> String {
        self.field(&translate("label-filter"))
    }

    pub fn threads_label(&self) -> String {
        self.field(&translate("label-threads"))
    }

    pub fn cloud_label(&self) -> String {
        translate("label-cloud")
    }

    pub fn cloud_field(&self) -> String {
        self.field(&self.cloud_label())
    }

    pub fn rclone_label(&self) -> String {
        self.field("Rclone")
    }

    pub fn remote_label(&self) -> String {
        self.field(&translate("label-remote"))
    }

    pub fn remote_name_label(&self) -> String {
        self.field(&translate("label-remote-name"))
    }

    pub fn folder_label(&self) -> String {
        self.field(&translate("label-folder"))
    }

    pub fn executable_label(&self) -> String {
        translate("label-executable")
    }

    pub fn arguments_label(&self) -> String {
        translate("label-arguments")
    }

    pub fn file_label(&self) -> String {
        translate("label-file")
    }

    pub fn url_label(&self) -> String {
        translate("label-url")
    }

    pub fn url_field(&self) -> String {
        self.field(&translate("label-url"))
    }

    pub fn host_label(&self) -> String {
        self.field(&translate("label-host"))
    }

    pub fn port_label(&self) -> String {
        self.field(&translate("label-port"))
    }

    pub fn username_label(&self) -> String {
        self.field(&translate("label-username"))
    }

    pub fn password_label(&self) -> String {
        self.field(&translate("label-password"))
    }

    pub fn provider_label(&self) -> String {
        self.field(&translate("label-provider"))
    }

    pub fn none_label(&self) -> String {
        translate("label-none")
    }

    pub fn custom_label(&self) -> String {
        translate("label-custom")
    }

    pub fn change_count_label(&self, total: usize) -> String {
        let mut args = FluentArgs::new();
        args.set(TOTAL, total);
        translate_args("label-change-count", &args)
    }

    pub fn synchronize_automatically(&self) -> String {
        translate("synchronize-automatically")
    }

    pub fn prefer_alias_display(&self) -> String {
        translate("prefer-alias-display")
    }

    pub fn skip_unconstructive_backups(&self) -> String {
        translate("skip-unconstructive-backups")
    }

    pub fn total_games(&self) -> String {
        translate("total-games")
    }

    pub fn new_tooltip(&self) -> String {
        translate("label-new")
    }

    pub fn updated_tooltip(&self) -> String {
        translate("label-updated")
    }

    pub fn removed_tooltip(&self) -> String {
        translate("label-removed")
    }

    pub fn unchanged_tooltip(&self) -> String {
        translate("label-unchanged")
    }

    fn consider_doing_a_preview(&self) -> String {
        translate("consider-doing-a-preview")
    }

    pub fn confirm_backup(&self, target: &StrictPath, target_exists: bool, suggest: bool) -> String {
        let mut args = FluentArgs::new();
        args.set(PATH_ACTION, if !target_exists { "create" } else { "merge" });
        let primary = translate_args("confirm-backup", &args);

        if suggest {
            format!(
                "{}\n\n{}\n\n{}",
                primary,
                target.render(),
                self.consider_doing_a_preview(),
            )
        } else {
            format!("{}\n\n{}", primary, target.render(),)
        }
    }

    pub fn confirm_restore(&self, source: &StrictPath, suggest: bool) -> String {
        let primary = translate("confirm-restore");

        if suggest {
            format!(
                "{}\n\n{}\n\n{}",
                primary,
                source.render(),
                self.consider_doing_a_preview(),
            )
        } else {
            format!("{}\n\n{}", primary, source.render(),)
        }
    }

    pub fn confirm_cloud_upload(&self, local: &str, cloud: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(LOCAL_PATH, local);
        args.set(CLOUD_PATH, cloud);
        translate_args("confirm-cloud-upload", &args)
    }

    pub fn confirm_cloud_download(&self, local: &str, cloud: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(LOCAL_PATH, local);
        args.set(CLOUD_PATH, cloud);
        translate_args("confirm-cloud-download", &args)
    }

    pub fn no_cloud_changes(&self) -> String {
        translate("no-cloud-changes")
    }

    pub fn notify_single_game_status(&self, found: bool) -> String {
        if found {
            translate("saves-found")
        } else {
            translate("no-saves-found")
        }
    }

    pub fn suffix_no_confirmation(&self) -> String {
        translate("suffix-no-confirmation")
    }

    pub fn suffix_restart_required(&self) -> String {
        translate("suffix-restart-required")
    }

    pub fn suffix_experimental(&self) -> String {
        translate("suffix-experimental")
    }

    pub fn prefix_error(&self, message: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(MESSAGE, message);
        translate_args("prefix-error", &args)
    }

    pub fn prefix_warning(&self, message: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(MESSAGE, message);
        translate_args("prefix-warning", &args)
    }

    pub fn rclone_unavailable(&self) -> String {
        let mut args = FluentArgs::new();
        args.set(APP, "Rclone");
        translate_args("cloud-app-unavailable", &args)
    }

    pub fn cloud_progress(&self, processed_bytes: u64, total_bytes: u64) -> String {
        format!(
            "{} / {}",
            self.adjusted_size(processed_bytes),
            self.adjusted_size(total_bytes)
        )
    }

    pub fn game_is_unrecognized(&self) -> String {
        translate("game-is-unrecognized")
    }

    pub fn game_has_nothing_to_restore(&self) -> String {
        translate("game-has-nothing-to-restore")
    }

    pub fn launch_game_after_error(&self) -> String {
        translate("launch-game-after-error")
    }

    pub fn game_did_not_launch(&self) -> String {
        translate("game-did-not-launch")
    }

    pub fn backup_is_newer_than_current_data(&self) -> String {
        translate("backup-is-newer-than-current-data")
    }

    pub fn backup_is_older_than_current_data(&self) -> String {
        translate("backup-is-older-than-current-data")
    }

    pub fn back_up_one_game_confirm(&self, game: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(GAME, game);
        translate_args("back-up-specific-game.confirm", &args)
    }

    pub fn back_up_one_game_failed(&self, game: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(GAME, game);
        translate_args("back-up-specific-game.failed", &args)
    }

    pub fn restore_one_game_confirm(&self, game: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(GAME, game);
        translate_args("restore-specific-game.confirm", &args)
    }

    pub fn restore_one_game_failed(&self, game: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(GAME, game);
        translate_args("restore-specific-game.failed", &args)
    }

    pub fn new_version_check(&self) -> String {
        translate("new-version-check")
    }

    pub fn new_version_available(&self, version: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(VERSION, version);
        translate_args("new-version-available", &args)
    }

    pub fn custom_game_will_override(&self) -> String {
        translate("custom-game-will-override")
    }

    pub fn custom_game_will_extend(&self) -> String {
        translate("custom-game-will-extend")
    }

    pub fn operation_will_only_include_listed_games(&self) -> String {
        translate("operation-will-only-include-listed-games")
    }

    pub fn automatic_backup_enabled(&self) -> String {
        translate("automatic-backup-enabled")
    }

    pub fn automatic_backup_exit_delay(&self) -> String {
        self.field(&translate("automatic-backup-exit-delay"))
    }

    pub fn automatic_backup_flatpak_warning(&self) -> String {
        translate("automatic-backup-flatpak-warning")
    }

    pub fn automatic_backup_notifications(&self) -> String {
        translate("automatic-backup-notifications")
    }

    pub fn automatic_backup_poll_interval(&self) -> String {
        self.field(&translate("automatic-backup-poll-interval"))
    }

    pub fn running_label(&self) -> String {
        translate("label-running")
    }

    pub fn pending_label(&self) -> String {
        translate("label-pending")
    }

    pub fn backup_at_time(&self, time: &str) -> String {
        let mut args = FluentArgs::new();
        args.set(TIME, time);
        translate_args("backup-at-time", &args)
    }

    pub fn automatic_backup_completed_label(&self) -> String {
        translate("automatic-backup-completed")
    }

    pub fn automatic_backup_unchanged_label(&self) -> String {
        translate("automatic-backup-unchanged")
    }

    pub fn automatic_backup_failed_label(&self) -> String {
        translate("automatic-backup-failed")
    }

    pub fn automatic_backup_completed(&self, games: &[String]) -> String {
        format!("{}: {}", self.automatic_backup_completed_label(), games.join(", "))
    }

    pub fn automatic_backup_no_changes(&self, games: &[String]) -> String {
        format!("{}: {}", self.automatic_backup_unchanged_label(), games.join(", "))
    }

    pub fn automatic_backup_failed(&self, games: &[String]) -> String {
        format!("{}: {}", self.automatic_backup_failed_label(), games.join(", "))
    }

    pub fn close_to_tray(&self) -> String {
        translate("close-to-tray")
    }
}

impl Translator {
    pub fn smart_sync(&self) -> String {
        translate("smart-sync")
    }

    pub fn smart_sync_tooltip(&self) -> String {
        translate("smart-sync-tooltip")
    }

    pub fn smart_sync_comparing(&self) -> String {
        translate("smart-sync-comparing")
    }

    pub fn smart_sync_nothing_to_transfer(&self, total: usize) -> String {
        let mut args = FluentArgs::new();
        args.set(TOTAL, total);
        translate_args("smart-sync-nothing-to-transfer", &args)
    }

    pub fn smart_sync_summary(&self, upload: usize, download: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("upload", upload);
        args.set("download", download);
        translate_args("smart-sync-summary", &args)
    }

    pub fn smart_sync_conflicts(&self, total: usize) -> String {
        let mut args = FluentArgs::new();
        args.set(TOTAL, total);
        translate_args("smart-sync-conflicts", &args)
    }

    pub fn smart_sync_blocked(&self, total: usize) -> String {
        let mut args = FluentArgs::new();
        args.set(TOTAL, total);
        translate_args("smart-sync-blocked", &args)
    }

    pub fn smart_sync_safety(&self) -> String {
        translate("smart-sync-safety")
    }

    pub fn smart_sync_progress(&self, done: usize, total: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("done", done);
        args.set(TOTAL, total);
        translate_args("smart-sync-progress", &args)
    }

    pub fn smart_sync_finished(&self, done: usize, failed: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("done", done);
        args.set("failed", failed);
        if failed > 0 {
            translate_args("smart-sync-finished-with-failures", &args)
        } else {
            translate_args("smart-sync-finished", &args)
        }
    }

    pub fn smart_sync_unable_to_compare(&self) -> String {
        translate("smart-sync-unable-to-compare")
    }

    pub fn smart_sync_settings_changed(&self) -> String {
        translate("smart-sync-settings-changed")
    }

    pub fn smart_sync_changed_local(&self) -> String {
        translate("smart-sync-changed-local")
    }

    pub fn smart_sync_changed_cloud(&self) -> String {
        translate("smart-sync-changed-cloud")
    }

    pub fn smart_sync_invalid_local(&self) -> String {
        translate("smart-sync-invalid-local")
    }

    pub fn smart_sync_invalid_cloud(&self) -> String {
        translate("smart-sync-invalid-cloud")
    }

    pub fn smart_sync_verification_failed(&self) -> String {
        translate("smart-sync-verification-failed")
    }

    pub fn smart_sync_this_computer(&self) -> String {
        translate("smart-sync-this-computer")
    }

    pub fn smart_sync_reason(&self, reason: crate::smart_sync::Reason) -> String {
        use crate::smart_sync::Reason;
        translate(match reason {
            Reason::OnlyLocal => "smart-sync-reason-only-local",
            Reason::OnlyCloud => "smart-sync-reason-only-cloud",
            Reason::Same => "smart-sync-reason-same",
            Reason::LocalChanged => "smart-sync-reason-local-changed",
            Reason::CloudChanged => "smart-sync-reason-cloud-changed",
            Reason::BothChanged => "smart-sync-reason-both-changed",
            Reason::NoHistory => "smart-sync-reason-no-history",
            Reason::ResumeUpload => "smart-sync-reason-resume-upload",
            Reason::CloudInterrupted => "smart-sync-reason-cloud-interrupted",
            Reason::LocalInterrupted => "smart-sync-reason-local-interrupted",
            Reason::LocalUnreadable => "smart-sync-reason-local-unreadable",
            Reason::LocalNoMapping => "smart-sync-reason-local-no-mapping",
            Reason::CloudUnreadable => "smart-sync-reason-cloud-unreadable",
        })
    }

    pub fn smart_sync_choice(&self, choice: crate::smart_sync::Choice) -> String {
        use crate::smart_sync::Choice;
        translate(match choice {
            Choice::Local => "smart-sync-choice-local",
            Choice::Cloud => "smart-sync-choice-cloud",
            Choice::Skip => "smart-sync-choice-skip",
        })
    }

    pub fn smart_sync_action(&self, action: crate::smart_sync::Action) -> String {
        use crate::smart_sync::Action;
        match action {
            Action::Upload => self.upload_button(),
            Action::Download => self.download_button(),
            Action::InSync => translate("smart-sync-action-in-sync"),
            Action::Skip => translate("smart-sync-action-skip"),
            Action::Conflict => translate("smart-sync-action-conflict"),
            Action::Blocked => translate("smart-sync-action-blocked"),
        }
    }

    pub fn smart_sync_status_running(&self) -> String {
        translate("smart-sync-status-running")
    }

    pub fn smart_sync_status_done(&self) -> String {
        translate("smart-sync-status-done")
    }

    pub fn smart_sync_status_failed(&self) -> String {
        translate("badge-failed")
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::resource::config::root;

    fn local_bundle_for(language: Language) -> FluentBundle<FluentResource, IntlLangMemoizer> {
        let mut bundle = FluentBundle::new_concurrent(vec![Language::English.id()]);
        bundle.set_use_isolating(false);
        apply_language(&mut bundle, Language::English);
        if language != Language::English {
            apply_language(&mut bundle, language);
        }
        bundle
    }

    #[test]
    fn adjusted_size() {
        assert_eq!("0 B", &TRANSLATOR.adjusted_size(0));
        assert_eq!("1 B", &TRANSLATOR.adjusted_size(1));
        assert_eq!("1.03 KiB", &TRANSLATOR.adjusted_size(1_050));
        assert_eq!("100.00 KiB", &TRANSLATOR.adjusted_size(102_400));
        assert_eq!("114.98 GiB", &TRANSLATOR.adjusted_size(123_456_789_000));
    }

    #[test]
    fn all_languages_parse_valid_ids_ftl_and_fallback_to_english() {
        let all_languages = [
            Language::Afrikaans,
            Language::Arabic,
            Language::ChineseSimplified,
            Language::ChineseTraditional,
            Language::Czech,
            Language::Dutch,
            Language::English,
            Language::Esperanto,
            Language::Filipino,
            Language::Finnish,
            Language::French,
            Language::German,
            Language::Greek,
            Language::Hebrew,
            Language::Hungarian,
            Language::Italian,
            Language::Japanese,
            Language::Korean,
            Language::Norwegian,
            Language::Polish,
            Language::PortugueseBrazilian,
            Language::Russian,
            Language::Spanish,
            Language::Swedish,
            Language::Thai,
            Language::Turkish,
            Language::Ukrainian,
            Language::Vietnamese,
        ];
        assert_eq!(28, all_languages.len());

        let empty_args = FluentArgs::new();
        for language in all_languages {
            let id = language.id();
            assert!(
                FluentResource::try_new(language.ftl().to_owned()).is_ok(),
                "failed to parse Fluent resource for {language:?}",
            );

            let bundle = local_bundle_for(language);
            assert_eq!(vec![id], bundle.locales);

            let app_name = translate_args_from_bundle(&bundle, "ludusavi", &empty_args);
            assert!(!app_name.is_empty());
            assert!(!app_name.starts_with("fluent-no-"));
        }

        // Partial translation (Swedish) overrides translated keys and falls back to English for missing keys.
        let swedish = local_bundle_for(Language::Swedish);
        assert_eq!("Språk", translate_args_from_bundle(&swedish, "language", &empty_args));
        assert_eq!(
            "Keep running in the system tray when closed",
            translate_args_from_bundle(&swedish, "close-to-tray", &empty_args),
        );
    }

    #[test]
    fn translate_args_handles_attributes_sentinels_and_whitespace() {
        let english = local_bundle_for(Language::English);
        let empty = FluentArgs::new();

        // Attribute lookup (plain and with args).
        assert_eq!(
            "Source (original location)",
            translate_args_from_bundle(&english, "field-redirect-source.placeholder", &empty),
        );
        let mut game_args = FluentArgs::new();
        game_args.set(GAME, "Halo");
        assert_eq!(
            "Back up save data for Halo?",
            translate_args_from_bundle(&english, "back-up-specific-game.confirm", &game_args),
        );

        // Missing message, missing value (attribute-only message), and missing attribute sentinels.
        assert_eq!(
            "fluent-no-message=nonexistent-key",
            translate_args_from_bundle(&english, "nonexistent-key", &empty),
        );
        assert_eq!(
            "fluent-no-message-value=field-redirect-source",
            translate_args_from_bundle(&english, "field-redirect-source", &empty),
        );
        assert_eq!(
            "fluent-no-attr=field-redirect-source.nonexistent",
            translate_args_from_bundle(&english, "field-redirect-source.nonexistent", &empty),
        );
        assert_eq!(
            "fluent-no-attr=ludusavi.nonexistent",
            translate_args_from_bundle(&english, "ludusavi.nonexistent", &empty),
        );

        // Whitespace normalization collapses extra spaces and single newlines while preserving paragraph breaks.
        let mut synthetic = FluentBundle::new_concurrent(vec![Language::English.id()]);
        synthetic.set_use_isolating(false);
        let res = FluentResource::try_new(
            "\
spaces = Hello    world   again
single-newline =
    First line
    Second line
paragraph-break =
    First paragraph

    Second paragraph
extra-blank-lines =
    First paragraph


    Second paragraph
"
            .to_owned(),
        )
        .unwrap();
        synthetic.add_resource(res).unwrap();

        assert_eq!(
            "Hello world again",
            translate_args_from_bundle(&synthetic, "spaces", &empty),
        );
        assert_eq!(
            "First line Second line",
            translate_args_from_bundle(&synthetic, "single-newline", &empty),
        );
        assert_eq!(
            "First paragraph\n\nSecond paragraph",
            translate_args_from_bundle(&synthetic, "paragraph-break", &empty),
        );
        assert_eq!(
            "First paragraph\n\nSecond paragraph",
            translate_args_from_bundle(&synthetic, "extra-blank-lines", &empty),
        );
    }

    #[test]
    fn handle_error_renders_every_variant_without_sentinels() {
        let cmd_err = CommandError::Terminated {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
        };
        let errors = [
            Error::ManifestInvalid {
                why: "bad yaml".to_string(),
                identifier: None,
            },
            Error::ManifestInvalid {
                why: "bad yaml".to_string(),
                identifier: Some("secondary".to_string()),
            },
            Error::ManifestCannotBeUpdated { identifier: None },
            Error::ManifestCannotBeUpdated {
                identifier: Some("secondary".to_string()),
            },
            Error::ConfigInvalid {
                why: "bad config".to_string(),
            },
            Error::CliUnrecognizedGames {
                games: vec!["Game A".to_string(), "Game B".to_string()],
            },
            Error::CliUnableToRequestConfirmation,
            Error::CliBackupIdWithMultipleGames,
            Error::CliInvalidBackupId,
            Error::NoSaveDataFound,
            Error::GameIsUnrecognized,
            Error::SomeEntriesFailed,
            Error::CannotPrepareBackupTarget {
                path: StrictPath::new("/tmp/backup"),
            },
            Error::UnreadableBackupMapping {
                path: StrictPath::new("/tmp/mapping.yaml"),
                why: "corrupt".to_string(),
            },
            Error::UnableToSaveBackupMapping {
                path: StrictPath::new("/tmp/mapping.yaml"),
                why: "read-only".to_string(),
            },
            Error::BackupEditFailed {
                game: "Game A".to_string(),
                source: Box::new(Error::CliInvalidBackupId),
            },
            Error::MissingBackupMapping {
                path: StrictPath::new("/tmp/mapping.yaml"),
            },
            Error::RestorationSourceInvalid {
                path: StrictPath::new("/tmp/restore"),
            },
            Error::RegistryIssue,
            Error::UnableToOpenDir(StrictPath::new("/tmp/dir")),
            Error::UnableToOpenUrl("https://example.com".to_string()),
            Error::RcloneUnavailable,
            Error::CloudNotConfigured,
            Error::CloudPathInvalid,
            Error::UnableToConfigureCloud(cmd_err.clone()),
            Error::UnableToSynchronizeCloud(cmd_err),
            Error::CloudConflict,
            Error::GameDidNotLaunch {
                why: "not found".to_string(),
            },
        ];

        for error in &errors {
            let rendered = TRANSLATOR.handle_error(error);
            assert!(!rendered.is_empty(), "empty message for {error:?}");
            assert!(
                !rendered.contains("fluent-no-"),
                "missing fluent key for {error:?}: {rendered}",
            );
            assert!(
                !rendered.contains("fluent-cannot-lock"),
                "lock error for {error:?}: {rendered}",
            );
        }
    }

    #[test]
    fn handle_command_error_formats_all_variants_and_stream_combinations() {
        let launched = CommandError::Launched {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
            raw: "os error 2".to_string(),
        };
        assert_eq!(
            "Command did not launch: rclone sync\n\nos error 2",
            TRANSLATOR.handle_command_error(&launched),
        );

        let terminated = CommandError::Terminated {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
        };
        assert_eq!(
            "Command terminated abruptly: rclone sync",
            TRANSLATOR.handle_command_error(&terminated),
        );

        let exited_neither = CommandError::Exited {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
            code: 1,
            stdout: None,
            stderr: None,
        };
        assert_eq!(
            "Command failed with code 1: rclone sync",
            TRANSLATOR.handle_command_error(&exited_neither),
        );

        let exited_stdout = CommandError::Exited {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
            code: 2,
            stdout: Some("stdout text".to_string()),
            stderr: None,
        };
        assert_eq!(
            "Command failed with code 2: rclone sync\n\nstdout text",
            TRANSLATOR.handle_command_error(&exited_stdout),
        );

        let exited_stderr = CommandError::Exited {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
            code: 3,
            stdout: None,
            stderr: Some("stderr text".to_string()),
        };
        assert_eq!(
            "Command failed with code 3: rclone sync\n\nstderr text",
            TRANSLATOR.handle_command_error(&exited_stderr),
        );

        let exited_both = CommandError::Exited {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
            code: 4,
            stdout: Some("stdout text".to_string()),
            stderr: Some("stderr text".to_string()),
        };
        assert_eq!(
            "Command failed with code 4: rclone sync\n\nstdout text\n\nstderr text",
            TRANSLATOR.handle_command_error(&exited_both),
        );

        let unstopped = CommandError::Unstopped {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
            raw: "Rclone did not exit after being killed".to_string(),
        };
        assert_eq!(
            "Unable to stop command, so it may still be running: rclone sync\n\nRclone did not exit after being killed",
            TRANSLATOR.handle_command_error(&unstopped),
        );
    }

    #[test]
    fn title_case_handles_empty_ascii_uppercase_and_non_ascii() {
        assert_eq!("", title_case(""));
        assert_eq!("Hello", title_case("hello"));
        assert_eq!("Custom games", title_case("CUSTOM GAMES"));
        assert_eq!("Über", title_case("über"));
        assert_eq!("École", title_case("éCOLE"));
    }

    #[test]
    fn language_to_string_omits_completion_only_for_english() {
        assert_eq!("English", Language::English.to_string());
        assert_eq!(
            format!("Français ({}%)", Language::French.completion()),
            Language::French.to_string(),
        );
        assert_eq!(
            format!("Svenska ({}%)", Language::Swedish.completion()),
            Language::Swedish.to_string(),
        );
        assert_eq!(
            format!("العربية ({}%)", Language::Arabic.completion()),
            Language::Arabic.to_string(),
        );
    }

    #[test]
    fn field_formats_colon_for_french_and_other_languages() {
        assert_eq!("Name:", TRANSLATOR.field("Name"));
        assert_eq!("Name:", format_field(Language::English, "Name"));
        assert_eq!("Nom :", format_field(Language::French, "Nom"));
        assert_eq!("Name:", format_field(Language::German, "Name"));
    }

    #[test]
    fn confirm_backup_and_confirm_restore_format_all_combinations() {
        let target = StrictPath::new("/tmp/backup");

        assert_eq!(
            "Are you sure you want to proceed with the backup? The target folder will be created:\n\n/tmp/backup",
            TRANSLATOR.confirm_backup(&target, false, false),
        );
        assert_eq!(
            "Are you sure you want to proceed with the backup? New save data will be merged into the target folder:\n\n/tmp/backup",
            TRANSLATOR.confirm_backup(&target, true, false),
        );
        assert_eq!(
            "Are you sure you want to proceed with the backup? The target folder will be created:\n\n/tmp/backup\n\nIf you haven't already, consider doing a preview first so that there are no surprises.",
            TRANSLATOR.confirm_backup(&target, false, true),
        );
        assert_eq!(
            "Are you sure you want to proceed with the backup? New save data will be merged into the target folder:\n\n/tmp/backup\n\nIf you haven't already, consider doing a preview first so that there are no surprises.",
            TRANSLATOR.confirm_backup(&target, true, true),
        );

        assert_eq!(
            "Are you sure you want to proceed with the restoration? This will overwrite any current files with the backups from here:\n\n/tmp/backup",
            TRANSLATOR.confirm_restore(&target, false),
        );
        assert_eq!(
            "Are you sure you want to proceed with the restoration? This will overwrite any current files with the backups from here:\n\n/tmp/backup\n\nIf you haven't already, consider doing a preview first so that there are no surprises.",
            TRANSLATOR.confirm_restore(&target, true),
        );
    }

    #[test]
    fn confirm_add_missing_roots_formats_standard_and_lutris_roots() {
        assert_eq!("Add these roots?\n", TRANSLATOR.confirm_add_missing_roots(&[]));

        let roots = [
            Root::new("/steam", Store::Steam),
            Root::Lutris(root::Lutris {
                path: StrictPath::new("/lutris"),
                database: None,
            }),
            Root::Lutris(root::Lutris {
                path: StrictPath::new("/lutris-db"),
                database: Some(StrictPath::new("/var/pga.db")),
            }),
        ];
        assert_eq!(
            "Add these roots?\n\n[Steam] /steam \n[Lutris] /lutris \n[Lutris] /lutris-db  + /var/pga.db",
            TRANSLATOR.confirm_add_missing_roots(&roots),
        );
    }

    #[test]
    fn processed_games_and_processed_bytes_handle_full_and_subset_status() {
        assert_eq!(
            "0 games",
            TRANSLATOR.processed_games(&OperationStatus {
                total_games: 0,
                processed_games: 0,
                ..Default::default()
            }),
        );
        assert_eq!(
            "1 game",
            TRANSLATOR.processed_games(&OperationStatus {
                total_games: 1,
                processed_games: 1,
                ..Default::default()
            }),
        );
        assert_eq!(
            "3 games",
            TRANSLATOR.processed_games(&OperationStatus {
                total_games: 3,
                processed_games: 3,
                ..Default::default()
            }),
        );
        assert_eq!(
            "0 of 1 game",
            TRANSLATOR.processed_games(&OperationStatus {
                total_games: 1,
                processed_games: 0,
                ..Default::default()
            }),
        );
        assert_eq!(
            "2 of 5 games",
            TRANSLATOR.processed_games(&OperationStatus {
                total_games: 5,
                processed_games: 2,
                ..Default::default()
            }),
        );

        assert_eq!(
            "100.00 KiB",
            TRANSLATOR.processed_bytes(&OperationStatus {
                total_bytes: 102_400,
                processed_bytes: 102_400,
                ..Default::default()
            }),
        );
        assert_eq!(
            "1.03 KiB of 100.00 KiB",
            TRANSLATOR.processed_bytes(&OperationStatus {
                total_bytes: 102_400,
                processed_bytes: 1_050,
                ..Default::default()
            }),
        );
    }

    #[test]
    fn manifest_error_messages_handle_optional_identifier() {
        assert_eq!(
            "Error: The manifest file is invalid.\nbad yaml",
            TRANSLATOR.manifest_is_invalid("bad yaml", None),
        );
        assert_eq!(
            "Error: The manifest file is invalid. (custom.yaml)\nbad yaml",
            TRANSLATOR.manifest_is_invalid("bad yaml", Some("custom.yaml")),
        );
        assert_eq!(
            "Error: Unable to check for an update to the manifest file. Is your Internet connection down?",
            TRANSLATOR.manifest_cannot_be_updated(None),
        );
        assert_eq!(
            "Error: Unable to check for an update to the manifest file. Is your Internet connection down? (https://example.com/manifest.yaml)",
            TRANSLATOR.manifest_cannot_be_updated(Some("https://example.com/manifest.yaml")),
        );
    }
}
