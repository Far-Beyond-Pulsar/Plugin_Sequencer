//! What a sequence tells the game, so scripts need not poll: it started, it
//! passed a marker, it ended. Each is offered to Blueprints and scripts as an
//! event of `SequencePlayerComponent` ("On SequenceEnded"), published on the
//! global channel and on the channel of the entity that played it (the player
//! component's object, or the script's), so a script can listen to its own.

use pulsar_events::gamma::{Channel, DynValue, EventDescriptor, FieldType};
use pulsar_events::EventHub;
use pulsar_world_registry::pulsar_script_vm::{EventDecl, EventField, Type};
use pulsar_world_registry::ComponentEventRegistration;

use crate::director::{Signal, SignalKind};

const CLASS: &str = "SequencePlayerComponent";
pub const STARTED: &str = "SequenceStarted";
pub const MARKER: &str = "SequenceMarker";
pub const ENDED: &str = "SequenceEnded";
pub const CHOICE: &str = "SequenceChoice";

/// The fields every one has: the playing entity (0 when none), the sequence
/// file and the play id `sequence::play` returned.
const SHARED: [(&str, FieldType); 3] = [
    ("entity", FieldType::U64),
    ("sequence", FieldType::Str),
    ("play", FieldType::I64),
];

fn fields(extra: Option<&'static str>) -> impl Iterator<Item = (&'static str, FieldType)> {
    SHARED
        .into_iter()
        .chain(extra.map(|name| (name, FieldType::Str)))
}

fn descriptor(name: &str, extra: Option<&'static str>) -> EventDescriptor {
    EventDescriptor::dynamic(name, fields(extra))
}

fn declaration(name: &str, extra: Option<&'static str>) -> EventDecl {
    EventDecl {
        name: name.to_owned(),
        fields: fields(extra)
            .map(|(field, ty)| {
                let ty = match ty {
                    FieldType::U64 => Type::Entity,
                    FieldType::I64 => Type::Int,
                    _ => Type::Str,
                };
                EventField::new(field, ty)
            })
            .collect(),
    }
}

inventory::submit! {
    ComponentEventRegistration {
        class_name: CLASS,
        descriptor: || descriptor(STARTED, None),
        declaration: || declaration(STARTED, None),
    }
}

inventory::submit! {
    ComponentEventRegistration {
        class_name: CLASS,
        descriptor: || descriptor(MARKER, Some("marker")),
        declaration: || declaration(MARKER, Some("marker")),
    }
}

inventory::submit! {
    ComponentEventRegistration {
        class_name: CLASS,
        descriptor: || descriptor(CHOICE, Some("marker")),
        declaration: || declaration(CHOICE, Some("marker")),
    }
}

inventory::submit! {
    ComponentEventRegistration {
        class_name: CLASS,
        descriptor: || descriptor(ENDED, Some("outcome")),
        declaration: || declaration(ENDED, Some("outcome")),
    }
}

/// Queue `signals` on `hub`.
pub fn publish(hub: &EventHub, signals: Vec<Signal>) {
    for signal in signals {
        let (name, extra) = match &signal.kind {
            SignalKind::Started => (STARTED, None),
            SignalKind::Marker(marker) => (MARKER, Some(marker.clone())),
            SignalKind::Choice(marker) => (CHOICE, Some(marker.clone())),
            SignalKind::Ended(outcome) => (ENDED, Some(format!("{outcome:?}"))),
        };
        let values = || {
            let mut values = vec![
                DynValue::U64(signal.owner.unwrap_or(0)),
                DynValue::Str(signal.sequence.clone()),
                DynValue::I64(signal.play as i64),
            ];
            values.extend(extra.clone().map(DynValue::Str));
            values
        };
        let own = signal.owner.map(Channel::Entity);
        for channel in std::iter::once(Channel::Global).chain(own) {
            if let Err(error) = hub.publish_named(channel, name, values()) {
                tracing::warn!(event = name, %error, "sequence event was refused");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_event_is_offered_and_a_signal_is_accepted_by_the_hub() {
        let hub = EventHub::new();
        let mut offered = 0;
        for registration in pulsar_world_registry::component_event_registrations() {
            if registration.class_name != CLASS {
                continue;
            }
            let descriptor = (registration.descriptor)();
            assert_eq!(descriptor.name, (registration.declaration)().name);
            hub.register(descriptor, pulsar_events::hub::EventCategory::Gameplay)
                .unwrap();
            offered += 1;
        }
        assert_eq!(offered, 4);
        hub.set_tap(true, 16);
        let signal = |kind| Signal {
            play: 1,
            sequence: "a.sequence".into(),
            owner: Some(7),
            kind,
        };
        publish(
            &hub,
            vec![
                signal(SignalKind::Started),
                signal(SignalKind::Marker("boom".into())),
                signal(SignalKind::Ended(crate::Outcome::Finished)),
            ],
        );
        // Each on the global channel and on the owner's.
        assert_eq!(hub.queued_len(), 6);
    }
}
