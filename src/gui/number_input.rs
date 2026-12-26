use std::ops::RangeInclusive;

use iced::{
    Element, Length, Rectangle, Size,
    advanced::{
        Clipboard, Layout, Shell, Widget, layout, renderer,
        widget::{Operation, Tree, tree},
    },
    alignment,
    event::Event,
    keyboard::{self, Key, key},
    mouse, overlay,
    widget::{TextInput, text_input},
};

#[derive(Clone, Debug)]
enum InternalEvent {
    Input(String),
    Submit,
}

#[derive(Debug)]
struct State {
    draft: Option<String>,
    last_value: i32,
    was_focused: bool,
}

impl State {
    fn new(value: i32) -> Self {
        Self {
            draft: None,
            last_value: value,
            was_focused: false,
        }
    }
}

pub struct NumberField<'a, Message, Theme = crate::gui::style::Theme, Renderer = iced::Renderer>
where
    Theme: text_input::Catalog,
    Renderer: iced::advanced::text::Renderer,
{
    value: i32,
    value_text: String,
    current_text: String,
    range: RangeInclusive<i32>,
    width: f32,
    on_change: Box<dyn Fn(i32) -> Message + 'a>,
    text_input: TextInput<'a, InternalEvent, Theme, Renderer>,
}

impl<'a, Message, Theme, Renderer> NumberField<'a, Message, Theme, Renderer>
where
    Theme: text_input::Catalog,
    Renderer: iced::advanced::text::Renderer,
{
    pub fn new(value: i32, range: RangeInclusive<i32>, on_change: impl Fn(i32) -> Message + 'a) -> Self {
        let value_text = value.to_string();
        let width = default_width(&range);
        let text_input = build_text_input(&value_text, &value_text, width);

        Self {
            value,
            current_text: value_text.clone(),
            value_text,
            range,
            width,
            on_change: Box::new(on_change),
            text_input,
        }
    }

    fn reset_text_input(&mut self, text: &str) {
        self.current_text.clear();
        self.current_text.push_str(text);
        self.text_input = build_text_input(&self.value_text, &self.current_text, self.width);
    }

    fn sync_text_input(&mut self, target: &str) -> bool {
        if self.current_text != target {
            self.reset_text_input(target);
            true
        } else {
            false
        }
    }

    fn commit_draft(&self, state: &mut State, shell: &mut Shell<'_, Message>) -> Option<String> {
        let draft = state.draft.take()?;
        if let Some(clamped) = parse_clamped(&draft, &self.range) {
            state.last_value = clamped;
            if clamped != self.value {
                shell.publish((self.on_change)(clamped));
            }
            Some(clamped.to_string())
        } else {
            Some(self.value_text.clone())
        }
    }

    fn step_and_sync(&mut self, state: &mut State, child_tree: &mut Tree, delta: i32, shell: &mut Shell<'_, Message>) {
        let base = state
            .draft
            .as_deref()
            .and_then(|d| parse_clamped(d, &self.range))
            .unwrap_or(self.value);
        let next = base.saturating_add(delta).clamp(*self.range.start(), *self.range.end());
        state.draft = None;
        state.last_value = next;

        let next_text = next.to_string();
        if self.sync_text_input(&next_text) {
            child_tree
                .state
                .downcast_mut::<text_input::State<Renderer::Paragraph>>()
                .move_cursor_to_end();
            shell.invalidate_layout();
            shell.request_redraw();
        }
        if next != self.value {
            shell.publish((self.on_change)(next));
        }
        shell.capture_event();
    }
}

fn default_width(range: &RangeInclusive<i32>) -> f32 {
    let max_chars = range.start().to_string().len().max(range.end().to_string().len());
    (max_chars.max(3) as f32) * 10.0 + 20.0
}

fn build_text_input<'a, Theme, Renderer>(
    placeholder: &str,
    value: &str,
    width: f32,
) -> TextInput<'a, InternalEvent, Theme, Renderer>
where
    Theme: text_input::Catalog,
    Renderer: iced::advanced::text::Renderer,
{
    TextInput::new(placeholder, value)
        .on_input(InternalEvent::Input)
        .on_submit(InternalEvent::Submit)
        .width(Length::Fixed(width))
        .padding([4, 6])
        .align_x(alignment::Horizontal::Center)
}

fn is_allowed_char(c: char, range: &RangeInclusive<i32>) -> bool {
    c.is_ascii_digit() || (c == '-' && *range.start() < 0)
}

fn is_valid_draft(text: &str, range: &RangeInclusive<i32>) -> bool {
    if text.is_empty() {
        return true;
    }

    let digits = if let Some(rest) = text.strip_prefix('-') {
        if *range.start() >= 0 {
            return false;
        }
        rest
    } else {
        text
    };

    digits.chars().all(|c| c.is_ascii_digit())
}

fn parse_clamped(text: &str, range: &RangeInclusive<i32>) -> Option<i32> {
    match text.parse::<i32>() {
        Ok(value) => Some(value.clamp(*range.start(), *range.end())),
        Err(err) => match err.kind() {
            std::num::IntErrorKind::PosOverflow => Some(*range.end()),
            std::num::IntErrorKind::NegOverflow => Some(*range.start()),
            _ => None,
        },
    }
}

fn restore_cursor<P: iced::advanced::text::Paragraph>(
    text_input_state: &mut text_input::State<P>,
    cursor: text_input::cursor::State,
) {
    match cursor {
        text_input::cursor::State::Index(index) => text_input_state.move_cursor_to(index),
        text_input::cursor::State::Selection { start, end } => text_input_state.select_range(start, end),
    }
}

impl<'a, Message, Theme, Renderer> Widget<Message, Theme, Renderer> for NumberField<'a, Message, Theme, Renderer>
where
    Theme: text_input::Catalog,
    Renderer: iced::advanced::text::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::new(self.value))
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.text_input as &dyn Widget<_, _, _>)]
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.last_value != self.value {
            state.last_value = self.value;
            state.draft = None;
        }
        tree.diff_children(&[&self.text_input as &dyn Widget<_, _, _>]);
    }

    fn size(&self) -> Size<Length> {
        Widget::<InternalEvent, Theme, Renderer>::size(&self.text_input)
    }

    fn size_hint(&self) -> Size<Length> {
        Widget::<InternalEvent, Theme, Renderer>::size_hint(&self.text_input)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_ref::<State>();
        let target = state.draft.as_deref().unwrap_or(&self.value_text).to_string();
        self.sync_text_input(&target);

        Widget::<InternalEvent, Theme, Renderer>::layout(&mut self.text_input, &mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        Widget::<InternalEvent, Theme, Renderer>::operate(
            &mut self.text_input,
            &mut tree.children[0],
            layout,
            renderer,
            operation,
        );
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let was_focused_before = tree.children[0]
            .state
            .downcast_ref::<text_input::State<Renderer::Paragraph>>()
            .is_focused();

        // Handle focus loss triggered outside `update` (e.g. via `operate` / Tab navigation).
        if state.was_focused && !was_focused_before {
            state.was_focused = false;
            if let Some(target) = self.commit_draft(state, shell)
                && self.sync_text_input(&target)
            {
                shell.invalidate_layout();
                shell.request_redraw();
            }
        }

        let target = state.draft.as_deref().unwrap_or(&self.value_text).to_string();
        self.sync_text_input(&target);

        if was_focused_before
            && let Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modified_key,
                modifiers,
                text,
                ..
            }) = event
        {
            if !modifiers.command() && !modifiers.alt() {
                match modified_key.as_ref() {
                    Key::Named(key::Named::ArrowUp) => {
                        self.step_and_sync(state, &mut tree.children[0], 1, shell);
                        return;
                    }
                    Key::Named(key::Named::ArrowDown) => {
                        self.step_and_sync(state, &mut tree.children[0], -1, shell);
                        return;
                    }
                    Key::Named(key::Named::Escape) => {
                        state.draft = None;
                        state.was_focused = false;
                        tree.children[0]
                            .state
                            .downcast_mut::<text_input::State<Renderer::Paragraph>>()
                            .unfocus();
                        let reverted = self.value_text.clone();
                        if self.sync_text_input(&reverted) {
                            shell.invalidate_layout();
                        }
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                    _ => {}
                }
            }

            if !modifiers.command()
                && !matches!(key, Key::Named(_))
                && let Some(text) = text
                && let Some(c) = text.chars().next().filter(|c| !c.is_control())
                && !is_allowed_char(c, &self.range)
            {
                shell.capture_event();
                return;
            }
        }

        let text_before = self.current_text.clone();
        let cursor_before = {
            let text_input_state = tree.children[0]
                .state
                .downcast_ref::<text_input::State<Renderer::Paragraph>>();
            text_input_state.cursor().state(&text_input::Value::new(&text_before))
        };

        let mut local_messages = Vec::new();
        let mut local_shell = Shell::new(&mut local_messages);

        Widget::<InternalEvent, Theme, Renderer>::update(
            &mut self.text_input,
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            &mut local_shell,
            viewport,
        );

        if local_shell.is_event_captured() {
            shell.capture_event();
        }
        if local_shell.is_layout_invalid() {
            shell.invalidate_layout();
        }
        if local_shell.are_widgets_invalid() {
            shell.invalidate_widgets();
        }
        shell.request_redraw_at(local_shell.redraw_request());
        shell.request_input_method(local_shell.input_method());

        for message in local_messages {
            match message {
                InternalEvent::Input(raw) => {
                    let trimmed = raw.trim();
                    if is_valid_draft(trimmed, &self.range) {
                        let normalized = trimmed.to_string();
                        state.draft = Some(normalized.clone());
                        if normalized == raw {
                            self.current_text = normalized;
                        } else {
                            self.reset_text_input(&normalized);
                            tree.children[0]
                                .state
                                .downcast_mut::<text_input::State<Renderer::Paragraph>>()
                                .move_cursor_to_end();
                            shell.invalidate_layout();
                        }

                        if let Some(draft) = state.draft.as_deref()
                            && let Ok(parsed) = draft.parse::<i32>()
                            && self.range.contains(&parsed)
                        {
                            state.last_value = parsed;
                            if parsed != self.value {
                                shell.publish((self.on_change)(parsed));
                            }
                        }
                    } else {
                        self.reset_text_input(&text_before);
                        let text_input_state = tree.children[0]
                            .state
                            .downcast_mut::<text_input::State<Renderer::Paragraph>>();
                        restore_cursor(text_input_state, cursor_before);
                        shell.invalidate_layout();
                    }
                    // `TextInput::update` relies on its published message to trigger a redraw;
                    // since we intercept `InternalEvent::Input`, always request one here.
                    shell.request_redraw();
                }
                InternalEvent::Submit => {
                    if let Some(target) = self.commit_draft(state, shell)
                        && self.sync_text_input(&target)
                    {
                        tree.children[0]
                            .state
                            .downcast_mut::<text_input::State<Renderer::Paragraph>>()
                            .move_cursor_to_end();
                        shell.invalidate_layout();
                        shell.request_redraw();
                    }
                }
            }
        }

        let is_focused_after = tree.children[0]
            .state
            .downcast_ref::<text_input::State<Renderer::Paragraph>>()
            .is_focused();

        if (was_focused_before || state.was_focused)
            && !is_focused_after
            && let Some(target) = self.commit_draft(state, shell)
            && self.sync_text_input(&target)
        {
            shell.invalidate_layout();
            shell.request_redraw();
        }

        state.was_focused = is_focused_after;
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        Widget::<InternalEvent, Theme, Renderer>::mouse_interaction(
            &self.text_input,
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        Widget::<InternalEvent, Theme, Renderer>::draw(
            &self.text_input,
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let _ = (tree, layout, renderer, viewport, translation);
        None
    }
}

impl<'a, Message, Theme, Renderer> From<NumberField<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: text_input::Catalog + 'a,
    Renderer: iced::advanced::text::Renderer + 'a,
{
    fn from(field: NumberField<'a, Message, Theme, Renderer>) -> Self {
        Self::new(field)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_draft_respects_sign_and_digits() {
        assert!(is_valid_draft("", &(1..=600)));
        assert!(is_valid_draft("0", &(1..=600)));
        assert!(is_valid_draft("600", &(1..=600)));
        assert!(is_valid_draft("9999", &(1..=600)));
        assert!(!is_valid_draft("-", &(1..=600)));
        assert!(!is_valid_draft("-5", &(0..=600)));
        assert!(!is_valid_draft("12a", &(1..=600)));
        assert!(!is_valid_draft("1.5", &(1..=600)));
        assert!(!is_valid_draft("+5", &(1..=600)));

        assert!(is_valid_draft("-", &(-7..=22)));
        assert!(is_valid_draft("-7", &(-7..=22)));
        assert!(is_valid_draft("-99", &(-7..=22)));
        assert!(!is_valid_draft("--7", &(-7..=22)));
        assert!(!is_valid_draft("7-", &(-7..=22)));
    }

    #[test]
    fn parse_clamped_clamps_bounds_and_overflows() {
        assert_eq!(parse_clamped("42", &(1..=600)), Some(42));
        assert_eq!(parse_clamped("0", &(1..=600)), Some(1));
        assert_eq!(parse_clamped("999", &(1..=600)), Some(600));
        assert_eq!(parse_clamped("99999999999999999999", &(1..=600)), Some(600));
        assert_eq!(parse_clamped("-99999999999999999999", &(-7..=22)), Some(-7));
        assert_eq!(parse_clamped("-10", &(-7..=22)), Some(-7));
        assert_eq!(parse_clamped("", &(1..=600)), None);
        assert_eq!(parse_clamped("-", &(-7..=22)), None);
    }

    #[test]
    fn is_allowed_char_respects_digits_and_range_sign() {
        for digit in '0'..='9' {
            assert!(is_allowed_char(digit, &(1..=600)));
            assert!(is_allowed_char(digit, &(0..=10)));
            assert!(is_allowed_char(digit, &(-7..=22)));
        }

        assert!(is_allowed_char('-', &(-7..=22)));
        assert!(is_allowed_char('-', &(-1..=0)));
        assert!(!is_allowed_char('-', &(0..=600)));
        assert!(!is_allowed_char('-', &(1..=600)));

        for invalid in ['+', '.', ',', ' ', 'a', 'A', '\n'] {
            assert!(!is_allowed_char(invalid, &(-7..=22)));
            assert!(!is_allowed_char(invalid, &(1..=600)));
        }
    }

    #[test]
    fn default_width_scales_with_longest_bound_with_minimum() {
        assert_eq!(default_width(&(1..=9)), 50.0);
        assert_eq!(default_width(&(0..=600)), 50.0);
        assert_eq!(default_width(&(1..=1000)), 60.0);
        assert_eq!(default_width(&(-7..=22)), 50.0);
        assert_eq!(default_width(&(-1000..=10)), 70.0);
    }
}
