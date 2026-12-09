use std::time::Instant;

use iced::{alignment, padding};

use crate::gui::{
    style,
    widget::{Container, text},
};

pub struct Notification {
    text: String,
    created: Instant,
    expires: Option<u64>,
}

impl Notification {
    pub fn new(text: String) -> Self {
        Self {
            text,
            created: Instant::now(),
            expires: None,
        }
    }

    pub fn expires(mut self, expires: u64) -> Self {
        self.expires = Some(expires);
        self
    }

    pub fn expired(&self) -> bool {
        match self.expires {
            None => false,
            Some(expires) => (Instant::now() - self.created).as_secs() > expires,
        }
    }

    pub fn view(&self) -> Container {
        Container::new(
            Container::new(text(self.text.clone()))
                .padding([3, 40])
                .align_x(alignment::Horizontal::Center)
                .align_y(alignment::Vertical::Center)
                .class(style::Container::Notification),
        )
        .padding(padding::bottom(5))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn expired_respects_none_future_and_past_deadlines() {
        let persistent = Notification::new("indefinite".to_string());
        assert!(!persistent.expired());

        let old_persistent = Notification {
            text: "old indefinite".to_string(),
            created: Instant::now() - Duration::from_secs(60),
            expires: None,
        };
        assert!(!old_persistent.expired());

        let future = Notification::new("future".to_string()).expires(60);
        assert!(!future.expired());

        let past = Notification {
            text: "past".to_string(),
            created: Instant::now() - Duration::from_secs(10),
            expires: Some(3),
        };
        assert!(past.expired());

        let zero_elapsed_past = Notification {
            text: "zero".to_string(),
            created: Instant::now() - Duration::from_secs(2),
            expires: Some(0),
        };
        assert!(zero_elapsed_past.expired());
    }
}
