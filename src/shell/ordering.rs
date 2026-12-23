//! Keeps native input in the order and at the pointer position it arrived in.
//!
//! Events are batched until the next draw, and Iced handles a batch at a single pointer position,
//! before the messages that wait for the same draw.
//! A slow draw can therefore see a press after the pointer has left the pressed widget,
//! or a click before the focus change that an earlier key requested.

use baseview::MouseEvent;
use iced_core::mouse;

/// Returns whether the waiting events and messages must be handled before `next` is applied.
///
/// Pointer movement alone keeps batching, so a fast pointer costs one update per draw.
pub(super) fn must_settle_before<'a>(
    next: &baseview::Event,
    mut waiting: impl Iterator<Item = &'a iced_core::Event>,
    has_messages: bool,
) -> bool {
    match next {
        baseview::Event::Mouse(MouseEvent::CursorMoved { .. } | MouseEvent::CursorLeft) => {
            waiting.any(happens_at_pointer)
        }
        baseview::Event::Mouse(MouseEvent::ButtonPressed { .. }) | baseview::Event::Keyboard(_) => {
            has_messages
        }
        _ => false,
    }
}

/// Returns whether widgets handle this event by the pointer position without receiving it.
fn happens_at_pointer(event: &iced_core::Event) -> bool {
    matches!(
        event,
        iced_core::Event::Mouse(
            mouse::Event::ButtonPressed(_)
                | mouse::Event::ButtonReleased(_)
                | mouse::Event::WheelScrolled { .. }
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use baseview::dpi::PhysicalPosition;
    use iced_core::Point;
    use keyboard_types::Modifiers;

    fn moved() -> baseview::Event {
        baseview::Event::Mouse(MouseEvent::CursorMoved {
            position: PhysicalPosition::new(1.0, 1.0),
            modifiers: Modifiers::empty(),
        })
    }

    fn pressed() -> baseview::Event {
        baseview::Event::Mouse(MouseEvent::ButtonPressed {
            button: baseview::MouseButton::Left,
            modifiers: Modifiers::empty(),
        })
    }

    fn settles(next: &baseview::Event, waiting: &[mouse::Event], has_messages: bool) -> bool {
        let waiting: Vec<_> = waiting
            .iter()
            .copied()
            .map(iced_core::Event::Mouse)
            .collect();
        must_settle_before(next, waiting.iter(), has_messages)
    }

    #[test]
    fn button_and_wheel_events_settle_before_the_pointer_moves_or_leaves() {
        let left = baseview::Event::Mouse(MouseEvent::CursorLeft);
        for waiting in [
            mouse::Event::ButtonPressed(mouse::Button::Left),
            mouse::Event::ButtonReleased(mouse::Button::Left),
            mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 },
            },
        ] {
            assert!(settles(&moved(), &[waiting], false));
            assert!(settles(&left, &[waiting], false));
            assert!(!settles(&pressed(), &[waiting], false));
        }
    }

    #[test]
    fn pointer_movement_keeps_batching() {
        let position = Point::ORIGIN;
        let waiting = [
            mouse::Event::CursorEntered,
            mouse::Event::CursorMoved { position },
        ];
        assert!(!settles(&moved(), &waiting, false));
        assert!(!settles(&moved(), &waiting, true));
        assert!(!settles(&pressed(), &waiting, false));
    }

    #[test]
    fn messages_settle_before_a_press() {
        assert!(settles(&pressed(), &[], true));
        assert!(!settles(&pressed(), &[], false));
    }
}
