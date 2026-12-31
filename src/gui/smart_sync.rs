//! GUI for smart sync: the dialog on the "other" screen. See `crate::smart_sync`.

use iced::{Alignment, Length};
use itertools::Itertools;

use crate::{
    gui::{
        common::Message,
        style,
        widget::{Column, Container, Element, Row, pick_list, text},
    },
    lang::TRANSLATOR,
    resource::config::Config,
};
use ludusavi::smart_sync::{self, Action, Choice, Item, Status, Target};

#[derive(Debug, Clone)]
pub enum Event {
    Open,
    Planned(Result<(Target, Vec<Item>), String>),
    Choose { folder: String, choice: Choice },
    Start,
    GameDone { folder: String, result: Result<(), String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Planning,
    Ready,
    Syncing,
    Done,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub phase: Phase,
    pub target: Option<Target>,
    pub items: Vec<Item>,
}

impl Default for Dialog {
    fn default() -> Self {
        Self {
            phase: Phase::Planning,
            target: None,
            items: vec![],
        }
    }
}

impl Dialog {
    fn transfers(&self) -> bool {
        self.items.iter().any(|x| x.transfers())
    }

    /// While comparing or transferring, backups must not change the backup folder.
    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Planning | Phase::Syncing)
    }

    /// Whether the dialog asks for confirmation (Continue/Cancel) instead of just showing info.
    pub fn confirms(&self) -> bool {
        match self.phase {
            Phase::Planning | Phase::Syncing => true,
            Phase::Ready => self.transfers(),
            Phase::Done | Phase::Failed(_) => false,
        }
    }

    pub fn message(&self) -> Option<Message> {
        match self.phase {
            Phase::Ready if self.transfers() => Some(Message::SmartSync(Event::Start)),
            Phase::Ready | Phase::Done | Phase::Failed(_) => Some(Message::CloseModal),
            Phase::Planning | Phase::Syncing => None,
        }
    }

    pub fn text(&self) -> String {
        let count = |action: Action| self.items.iter().filter(|x| x.action() == action).count();
        let (upload, download) = (count(Action::Upload), count(Action::Download));
        let conflicts = self.items.iter().filter(|x| x.planned == Action::Conflict).count();
        let blocked = count(Action::Blocked);
        let failed = self
            .items
            .iter()
            .filter(|x| matches!(x.status, Status::Failed(_)))
            .count();
        let done = self.items.iter().filter(|x| x.status == Status::Done).count();

        let body = match &self.phase {
            Phase::Planning => TRANSLATOR.smart_sync_comparing(),
            Phase::Ready => {
                let mut out = if upload + download == 0 {
                    TRANSLATOR.smart_sync_nothing_to_transfer(self.items.len())
                } else {
                    TRANSLATOR.smart_sync_summary(upload, download)
                };
                if conflicts > 0 {
                    out.push('\n');
                    out.push_str(&TRANSLATOR.smart_sync_conflicts(conflicts));
                }
                if blocked > 0 {
                    out.push('\n');
                    out.push_str(&TRANSLATOR.smart_sync_blocked(blocked));
                }
                if upload + download > 0 {
                    out.push('\n');
                    out.push_str(&TRANSLATOR.smart_sync_safety());
                }
                out
            }
            Phase::Syncing => TRANSLATOR.smart_sync_progress(done + failed, upload + download),
            Phase::Done => TRANSLATOR.smart_sync_finished(done, failed),
            Phase::Failed(e) => format!("{}\n\n{e}", TRANSLATOR.smart_sync_unable_to_compare()),
        };
        format!("{}\n\n{body}", TRANSLATOR.smart_sync())
    }

    pub fn body<'a>(&'a self, mut col: Column<'a>) -> Column<'a> {
        if let Some(target) = &self.target {
            col = col.push(text(format!(
                "{}: {}\n{}: {}",
                TRANSLATOR.smart_sync_this_computer(),
                target.local.render(),
                TRANSLATOR.cloud_label(),
                target.cloud_label()
            )));
        }
        if self.items.is_empty() {
            return col;
        }

        let order = |x: &Item| match x.planned {
            Action::Conflict => 0,
            Action::Blocked => 1,
            Action::Upload | Action::Download => 2,
            Action::Skip => 3,
            Action::InSync => 4,
        };

        let header = Row::new()
            .spacing(15)
            .push(text(TRANSLATOR.game_label()).width(Length::Fill))
            .push(text(TRANSLATOR.smart_sync_this_computer()).width(130))
            .push(text(TRANSLATOR.cloud_label()).width(130))
            .push(text("").width(230))
            .push(text("").width(70));

        let rows = self.items.iter().sorted_by_key(|x| order(x)).fold(
            Column::new().spacing(8).width(Length::Fill).push(header),
            |parent, item| parent.push(self.row(item)),
        );
        col.push(rows)
    }

    fn row<'a>(&'a self, item: &'a Item) -> Column<'a> {
        let action: Element = if item.planned == Action::Conflict && self.phase == Phase::Ready {
            let folder = item.folder.clone();
            Container::new(pick_list(item.choices(), item.choice, move |choice| {
                Message::SmartSync(Event::Choose {
                    folder: folder.clone(),
                    choice,
                })
            }))
            .width(230)
            .into()
        } else {
            text(TRANSLATOR.smart_sync_action(item.action())).width(230).into()
        };
        let status = match &item.status {
            Status::Pending => text(""),
            Status::Running => text(TRANSLATOR.smart_sync_status_running()),
            Status::Done => text(TRANSLATOR.smart_sync_status_done()),
            Status::Failed(_) => text(TRANSLATOR.smart_sync_status_failed()).class(style::Text::Failure),
        };
        let error = match &item.status {
            Status::Failed(e) => Some(e.as_str()),
            _ => item.problem(),
        }
        .map(|e| text(e).size(12).class(style::Text::Failure));

        Column::new()
            .push(
                Row::new()
                    .spacing(15)
                    .align_y(Alignment::Center)
                    .push(
                        Column::new()
                            .width(Length::Fill)
                            .push(text(&item.name))
                            .push(text(item.reason.describe()).size(12)),
                    )
                    .push(text(when(item.local.when())).width(130))
                    .push(text(when(item.cloud.when())).width(130))
                    .push(action)
                    .push(status.width(70)),
            )
            .push(error)
    }
}

fn when(when: Option<smart_sync::When>) -> String {
    when.map(|x| x.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "-".to_string())
}

/// Handle an event for the open dialog (`Open` is handled by the caller, which shows the dialog).
/// Closing the dialog stops the sync after the current game.
pub fn update(dialog: Option<&mut Dialog>, config: &Config, event: Event) -> iced::Task<Message> {
    let Some(dialog) = dialog else {
        return iced::Task::none();
    };

    match event {
        Event::Open => {
            let config = config.clone();
            blocking(move || Event::Planned(smart_sync::plan(&config)))
        }
        Event::Planned(result) => {
            if dialog.phase == Phase::Planning {
                match result {
                    Ok((target, items)) => {
                        smart_sync::record_in_sync(&target, &items);
                        dialog.target = Some(target);
                        dialog.items = items;
                        dialog.phase = Phase::Ready;
                    }
                    Err(e) => dialog.phase = Phase::Failed(e),
                }
            }
            iced::Task::none()
        }
        Event::Choose { folder, choice } => {
            if dialog.phase == Phase::Ready
                && let Some(item) = dialog.items.iter_mut().find(|x| x.folder == folder)
                && item.choices().contains(&choice)
            {
                item.choice = Some(choice);
            }
            iced::Task::none()
        }
        Event::Start => {
            if dialog.phase == Phase::Ready {
                dialog.phase = Phase::Syncing;
            }
            next(dialog, config)
        }
        Event::GameDone { folder, result } => {
            if let Some(item) = dialog.items.iter_mut().find(|x| x.folder == folder) {
                item.status = match result {
                    Ok(()) => Status::Done,
                    Err(e) => Status::Failed(e),
                };
            }
            next(dialog, config)
        }
    }
}

/// Start the next pending game, one at a time.
fn next(dialog: &mut Dialog, config: &Config) -> iced::Task<Message> {
    if dialog.phase != Phase::Syncing {
        return iced::Task::none();
    }
    let Some(target) = dialog.target.clone() else {
        return iced::Task::none();
    };
    let Some(item) = dialog
        .items
        .iter_mut()
        .find(|x| x.transfers() && x.status == Status::Pending)
    else {
        dialog.phase = Phase::Done;
        return iced::Task::none();
    };
    item.status = Status::Running;
    let item = item.clone();
    let config = config.clone();
    blocking(move || {
        let result = smart_sync::transfer(&config, &target, &item);
        Event::GameDone {
            folder: item.folder,
            result,
        }
    })
}

fn blocking(f: impl FnOnce() -> Event + Send + 'static) -> iced::Task<Message> {
    iced::Task::perform(async move { tokio::task::spawn_blocking(f).await }, |join| match join {
        Ok(event) => Message::SmartSync(event),
        Err(_) => Message::Ignore,
    })
}
