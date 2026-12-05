use super::*;

const SOURCE: i32 = -17;
const NOTE_ON: u32 = 0x23923c7f;
const NOTE_OFF: u32 = 0x23823c40;
const NOTE_ZERO: u32 = 0x23923c00;
const CC_LOW: u32 = 0x23b20700;
const CC_CENTER: u32 = 0x23b20740;
const CC_HIGH: u32 = 0x23b2077f;

fn message(word: u32) -> Message {
    decode_packet(SOURCE, &[word]).next().unwrap()
}

#[test]
fn ump_decoder_skips_other_messages_and_preserves_group_channel_and_source() {
    let words = [
        0x30010000, NOTE_ON, 0x10f80000, NOTE_ON, NOTE_OFF, CC_CENTER,
    ];
    let messages: Vec<_> = decode_packet(SOURCE, &words).collect();
    assert_eq!(
        messages,
        [
            Message {
                control: Control {
                    source: SOURCE,
                    group: 3,
                    channel: 2,
                    kind: Kind::Note,
                    number: 60,
                },
                value: 127,
            },
            message(NOTE_OFF),
            message(CC_CENTER),
        ]
    );
    assert_eq!(message(NOTE_OFF), message(NOTE_ZERO));
    assert_eq!(message(CC_CENTER).control.kind, Kind::Cc);
    assert!(
        decode_packet(SOURCE, &[0x23b27b00, 0x2392bc01, 0x23923c81])
            .next()
            .is_none()
    );
}

#[test]
fn learn_consumes_press_and_only_a_fresh_press_from_the_same_control_runs_the_action() {
    let mut mapper = Mapper {
        learning: Some(Action::Play(Side::B)),
        ..Mapper::default()
    };
    assert_eq!(mapper.receive(message(NOTE_OFF)), None);
    let Some(InputEvent::Learn(binding)) = mapper.receive(message(NOTE_ON)) else {
        panic!("note onset did not create a binding");
    };
    let mut bindings = mapper.bindings.clone();
    bindings.bind(binding);
    mapper.update_bindings(bindings);
    assert_eq!(mapper.receive(message(NOTE_ON)), None);
    assert_eq!(mapper.receive(message(NOTE_ZERO)), None);
    for word in [0x22923c7f, 0x23933c7f, 0x23923d7f] {
        assert_eq!(mapper.receive(message(word)), None);
    }
    assert_eq!(
        mapper.receive(decode_packet(19, &[NOTE_ON]).next().unwrap()),
        None
    );
    assert_eq!(
        mapper.receive(message(NOTE_ON)),
        Some(InputEvent::Run(Action::Play(Side::B), 1.0))
    );
}

#[test]
fn cc_buttons_use_press_edges_and_absolute_faders_keep_an_exact_midpoint() {
    let mut mapper = Mapper {
        learning: Some(Action::HotCue(Side::A, 7)),
        ..Mapper::default()
    };
    assert_eq!(mapper.receive(message(CC_LOW)), None);
    let Some(InputEvent::Learn(binding)) = mapper.receive(message(CC_HIGH)) else {
        panic!("CC onset did not create a binding");
    };
    let mut bindings = mapper.bindings.clone();
    bindings.bind(binding);
    mapper.update_bindings(bindings);
    assert_eq!(mapper.receive(message(CC_CENTER)), None);
    assert_eq!(mapper.receive(message(CC_LOW)), None);
    assert_eq!(
        mapper.receive(message(CC_CENTER)),
        Some(InputEvent::Run(Action::HotCue(Side::A, 7), 1.0))
    );
    assert_eq!(mapper.receive(message(CC_HIGH)), None);

    mapper.learning = Some(Action::Crossfader);
    assert_eq!(mapper.receive(message(NOTE_ON)), None);
    let Some(InputEvent::Learn(binding)) = mapper.receive(message(CC_LOW)) else {
        panic!("absolute CC did not create a binding");
    };
    let mut bindings = mapper.bindings.clone();
    bindings.bind(binding);
    mapper.update_bindings(bindings);
    assert!(!mapper.bindings.contains(Action::HotCue(Side::A, 7)));
    for (word, position) in [(CC_LOW, 0.0), (CC_CENTER, 0.5), (CC_HIGH, 1.0)] {
        assert_eq!(
            mapper.receive(message(word)),
            Some(InputEvent::Run(Action::Crossfader, position))
        );
    }
}

#[test]
fn mappings_round_trip_per_catalog_and_keep_a_single_binding_for_each_control_and_action() {
    let folder = tempfile::tempdir().unwrap();
    let first = folder.path().join("first.sqlite");
    let second = folder.path().join("second.sqlite");
    let mut bindings = Bindings::default();
    let gain = Binding {
        control: message(CC_CENTER).control,
        action: Action::Gain(Side::A),
    };
    let play = Binding {
        control: message(NOTE_ON).control,
        action: Action::Play(Side::A),
    };
    bindings.bind(gain);
    bindings.bind(play);
    bindings.bind(Binding {
        action: Action::Play(Side::B),
        ..play
    });
    bindings.save(&first).unwrap();

    let mut loaded = Bindings::load(&first).unwrap();
    assert_eq!(loaded, bindings);
    assert_eq!(Bindings::load(&second).unwrap(), Bindings::default());
    assert!(!loaded.contains(Action::Play(Side::A)));
    assert!(loaded.contains(Action::Play(Side::B)));
    loaded.unbind(Action::Play(Side::B));
    loaded.save(&first).unwrap();
    assert_eq!(Bindings::load(&first).unwrap().bindings, [gain]);
}

#[test]
fn input_disconnection_and_mute_rearm_learned_buttons() {
    let mut mapper = Mapper::default();
    let note = message(NOTE_ON);
    let action = Action::Play(Side::A);
    mapper.bindings.bind(Binding {
        control: note.control,
        action,
    });

    let run = Some(InputEvent::Run(action, 1.0));
    assert_eq!(mapper.receive(note), run);
    mapper.forget_disconnected(|id| id == SOURCE);
    assert_eq!(mapper.receive(note), None);
    mapper.forget_disconnected(|_| false);
    assert_eq!(mapper.receive(note), run);
    mapper.clear_pressed();
    assert_eq!(mapper.receive(note), run);
}

#[test]
fn jog_encodings_are_directional_and_ignore_neutral_cc() {
    for (encoding, neutral, positive, negative) in [
        (RelativeCc::TwosComplement, 0, 1, 127),
        (RelativeCc::BinaryOffset, 64, 65, 63),
        (RelativeCc::SignMagnitude, 0, 1, 65),
    ] {
        let action = Action::Jog(Side::A, encoding);
        let mut mapper = Mapper {
            learning: Some(action),
            ..Mapper::default()
        };
        let send = |value| message(CC_LOW | value);
        assert_eq!(mapper.receive(send(neutral)), None);
        let Some(InputEvent::Learn(binding)) = mapper.receive(send(positive)) else {
            panic!("relative movement did not create a binding");
        };
        mapper.bindings.bind(binding);
        assert_eq!(
            mapper.receive(send(positive)),
            Some(InputEvent::Run(action, 1.0))
        );
        assert_eq!(
            mapper.receive(send(negative)),
            Some(InputEvent::Run(action, -1.0))
        );
        assert_eq!(mapper.receive(send(neutral)), None);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn feedback_is_deduplicated_tracks_changes_and_releases_removed_addresses() {
    let mut bindings = Bindings::default();
    let mut feedback = Feedback::default();
    let note = message(NOTE_ON).control;
    let cc = message(CC_HIGH).control;
    let play = Action::Play(Side::A);
    let pad = Action::HotCue(Side::A, 1);
    bindings.bind(Binding {
        control: note,
        action: play,
    });
    bindings.bind(Binding {
        control: cc,
        action: pad,
    });

    let level = |action| action == play;
    assert_eq!(
        feedback.update(&bindings, NoteRelease::Explicit, level),
        [NOTE_ON, CC_LOW]
    );
    assert!(
        feedback
            .update(&bindings, NoteRelease::Explicit, level)
            .is_empty()
    );
    assert_eq!(
        feedback.update(&bindings, NoteRelease::Explicit, |_| true),
        [CC_HIGH]
    );
    assert_eq!(
        feedback.update(&bindings, NoteRelease::ZeroVelocity, |_| false),
        [NOTE_ZERO, CC_LOW]
    );
    assert_eq!(
        feedback.update(&bindings, NoteRelease::Explicit, level),
        [NOTE_ON]
    );

    bindings.bind(Binding {
        control: Control {
            source: 555,
            ..note
        },
        action: Action::Play(Side::B),
    });
    assert_eq!(
        feedback.update(&bindings, NoteRelease::Explicit, |_| true),
        [0x23823c00, CC_HIGH]
    );
    assert!(
        feedback
            .update(&bindings, NoteRelease::Explicit, |_| true)
            .is_empty()
    );
}
