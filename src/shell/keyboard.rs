//! Keyboard event ownership reported back to baseview.
//!
//! Baseview passes a keyboard event that the window reports as [`Ignored`] on to the parent
//! window, which is the host for an embedded plugin editor. A key therefore belongs to the editor
//! only when a widget captured it, or when the application claims it as a shortcut.
//!
//! [`Ignored`]: baseview::EventStatus::Ignored

use std::fmt;
use std::sync::Arc;

use iced_core::event::Status;
use iced_core::keyboard::key::Physical;
use iced_core::keyboard::{Event as KeyEvent, Key, Modifiers};

/// A predicate on a key press that the application handles without a widget capturing it,
/// such as a global undo shortcut handled in a subscription.
///
/// The window evaluates it only for key presses that no widget captured.
/// Keys it accepts are reported to baseview as captured, so they do not also reach the host.
#[derive(Clone)]
pub struct KeyClaim(Arc<ClaimPredicate>);

/// The predicate type behind a [`KeyClaim`].
type ClaimPredicate = dyn Fn(&Key, Modifiers) -> bool + Send + Sync;

impl KeyClaim {
    /// Creates a claim from a predicate on the logical key and the active modifiers.
    pub fn new(claims: impl Fn(&Key, Modifiers) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(claims))
    }

    /// Returns whether the application claims this key press.
    pub fn claims(&self, key: &Key, modifiers: Modifiers) -> bool {
        (self.0)(key, modifiers)
    }
}

impl fmt::Debug for KeyClaim {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("KeyClaim(..)")
    }
}

impl PartialEq for KeyClaim {
    /// Compares by identity, because predicates have no structural equality.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A key whose press the window reported as captured.
#[derive(Debug, Clone, PartialEq)]
struct CapturedKey {
    physical_key: Physical,
    key: Key,
}

impl CapturedKey {
    /// Matches a release by its physical key, or by its logical key when the code is unknown,
    /// because every unidentified physical key compares equal.
    fn matches(&self, physical_key: &Physical, key: &Key) -> bool {
        match physical_key {
            Physical::Code(_) => self.physical_key == *physical_key,
            Physical::Unidentified(_) => {
                matches!(self.physical_key, Physical::Unidentified(_)) && self.key == *key
            }
        }
    }
}

/// Decides the baseview status of each native keyboard event from the Iced results.
///
/// The release of a captured key is captured too,
/// so the host never receives a key release without its press.
#[derive(Debug, Default)]
pub(crate) struct KeyOwnership {
    captured: Vec<CapturedKey>,
}

impl KeyOwnership {
    /// Evaluates the claim for each event, before the application updates for them,
    /// so a shortcut that closes a dialog is judged by the state it was pressed in.
    pub fn claims<'a>(
        events: impl IntoIterator<Item = &'a iced_core::Event>,
        claim: Option<&KeyClaim>,
    ) -> Vec<bool> {
        events
            .into_iter()
            .map(|event| match (claim, event) {
                (
                    Some(claim),
                    iced_core::Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, .. }),
                ) => claim.claims(key, *modifiers),
                _ => false,
            })
            .collect()
    }

    /// Returns the status of one native keyboard event,
    /// given the Iced events it produced, the status Iced returned for each of them,
    /// and whether the application claimed each of them, as [`Self::claims`] returns.
    ///
    /// Modifier changes never decide the status, so the host keeps tracking modifiers.
    pub fn status(
        &mut self,
        events: &[iced_core::Event],
        statuses: &[Status],
        claimed: &[bool],
    ) -> baseview::EventStatus {
        let mut captured = false;
        let claimed = claimed.iter().copied().chain(std::iter::repeat(false));

        for ((event, status), claimed) in events.iter().zip(statuses).zip(claimed) {
            let iced_core::Event::Keyboard(event) = event else {
                continue;
            };

            match event {
                KeyEvent::KeyPressed {
                    key, physical_key, ..
                } => {
                    if *status == Status::Captured || claimed {
                        captured = true;

                        if !self
                            .captured
                            .iter()
                            .any(|captured| captured.matches(physical_key, key))
                        {
                            self.captured.push(CapturedKey {
                                physical_key: *physical_key,
                                key: key.clone(),
                            });
                        }
                    }
                }
                KeyEvent::KeyReleased {
                    key, physical_key, ..
                } => {
                    let pressed = self
                        .captured
                        .iter()
                        .position(|captured| captured.matches(physical_key, key));

                    if let Some(index) = pressed {
                        self.captured.swap_remove(index);
                        captured = true;
                    } else if *status == Status::Captured {
                        captured = true;
                    }
                }
                KeyEvent::ModifiersChanged(_) => {}
            }
        }

        if captured {
            baseview::EventStatus::Captured
        } else {
            baseview::EventStatus::Ignored
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_core::event::Status;
    use iced_core::keyboard::key::{Code, Named, NativeCode, Physical};
    use iced_core::keyboard::{Event as KeyEvent, Key, Location, Modifiers};

    fn pressed(key: Key, code: Code, modifiers: Modifiers) -> iced_core::Event {
        iced_core::Event::Keyboard(KeyEvent::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    fn released(key: Key, physical_key: Physical) -> iced_core::Event {
        iced_core::Event::Keyboard(KeyEvent::KeyReleased {
            key: key.clone(),
            modified_key: key,
            physical_key,
            location: Location::Standard,
            modifiers: Modifiers::empty(),
        })
    }

    fn character(text: &str) -> Key {
        Key::Character(text.into())
    }

    fn command_z_claim() -> KeyClaim {
        KeyClaim::new(|key, modifiers| {
            modifiers.command() && matches!(key, Key::Character(text) if text.as_str() == "z")
        })
    }

    #[test]
    fn a_key_captured_by_a_widget_is_captured() {
        let mut ownership = KeyOwnership::default();
        let event = pressed(character("1"), Code::Digit1, Modifiers::empty());
        let status = ownership.status(&[event], &[Status::Captured], &[]);
        assert_eq!(status, baseview::EventStatus::Captured);
    }

    #[test]
    fn a_key_no_widget_captured_is_ignored() {
        let mut ownership = KeyOwnership::default();
        let event = pressed(Key::Named(Named::Space), Code::Space, Modifiers::empty());
        let status = {
            let claimed = KeyOwnership::claims([&event], Some(&command_z_claim()));
            ownership.status(&[event], &[Status::Ignored], &claimed)
        };
        assert_eq!(status, baseview::EventStatus::Ignored);
    }

    #[test]
    fn a_claimed_key_is_captured_when_no_widget_captured_it() {
        let mut ownership = KeyOwnership::default();
        let event = pressed(character("z"), Code::KeyZ, Modifiers::COMMAND);
        let status = {
            let claimed = KeyOwnership::claims([&event], Some(&command_z_claim()));
            ownership.status(&[event], &[Status::Ignored], &claimed)
        };
        assert_eq!(status, baseview::EventStatus::Captured);
    }

    #[test]
    fn modifier_changes_alone_stay_ignored() {
        let mut ownership = KeyOwnership::default();
        let event = iced_core::Event::Keyboard(KeyEvent::ModifiersChanged(Modifiers::COMMAND));
        let status = {
            let claimed = KeyOwnership::claims([&event], Some(&command_z_claim()));
            ownership.status(&[event], &[Status::Captured], &claimed)
        };
        assert_eq!(status, baseview::EventStatus::Ignored);
    }

    #[test]
    fn a_modifier_change_before_a_captured_key_keeps_the_key_status() {
        let mut ownership = KeyOwnership::default();
        let events = [
            iced_core::Event::Keyboard(KeyEvent::ModifiersChanged(Modifiers::COMMAND)),
            pressed(character("z"), Code::KeyZ, Modifiers::COMMAND),
        ];
        let statuses = [Status::Ignored, Status::Ignored];
        let status = ownership.status(
            &events,
            &statuses,
            &KeyOwnership::claims(&events, Some(&command_z_claim())),
        );
        assert_eq!(status, baseview::EventStatus::Captured);
    }

    #[test]
    fn the_release_of_a_captured_key_is_captured_once() {
        let mut ownership = KeyOwnership::default();
        let press = pressed(character("1"), Code::Digit1, Modifiers::empty());
        ownership.status(&[press], &[Status::Captured], &[]);
        let release = released(character("1"), Physical::Code(Code::Digit1));
        let status = ownership.status(std::slice::from_ref(&release), &[Status::Ignored], &[]);
        assert_eq!(status, baseview::EventStatus::Captured);
        let status = ownership.status(&[release], &[Status::Ignored], &[]);
        assert_eq!(status, baseview::EventStatus::Ignored);
    }

    #[test]
    fn the_release_of_an_ignored_key_is_ignored() {
        let mut ownership = KeyOwnership::default();
        let press = pressed(Key::Named(Named::Space), Code::Space, Modifiers::empty());
        ownership.status(&[press], &[Status::Ignored], &[]);
        let release = released(Key::Named(Named::Space), Physical::Code(Code::Space));
        let status = ownership.status(&[release], &[Status::Ignored], &[]);
        assert_eq!(status, baseview::EventStatus::Ignored);
    }

    #[test]
    fn unidentified_physical_keys_match_releases_by_logical_key() {
        let mut ownership = KeyOwnership::default();
        let unidentified = Physical::Unidentified(NativeCode::Unidentified);
        let press = iced_core::Event::Keyboard(KeyEvent::KeyPressed {
            key: character("ä"),
            modified_key: character("ä"),
            physical_key: unidentified,
            location: Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        });
        ownership.status(&[press], &[Status::Captured], &[]);
        let other = released(character("ö"), unidentified);
        let status = ownership.status(&[other], &[Status::Ignored], &[]);
        assert_eq!(status, baseview::EventStatus::Ignored);
        let same = released(character("ä"), unidentified);
        let status = ownership.status(&[same], &[Status::Ignored], &[]);
        assert_eq!(status, baseview::EventStatus::Captured);
    }

    #[test]
    fn key_claims_compare_by_identity() {
        let claim = command_z_claim();
        assert_eq!(claim, claim.clone());
        assert_ne!(claim, command_z_claim());
        assert_eq!(format!("{claim:?}"), "KeyClaim(..)");
    }
}
