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
    let gain = Binding::new(message(CC_CENTER).control, Action::Gain(Side::A));
    let play = Binding::new(message(NOTE_ON).control, Action::Play(Side::A));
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
    mapper.bindings.bind(Binding::new(note.control, action));

    let run = Some(InputEvent::Run(action, 1.0));
    assert_eq!(mapper.receive(note), run);
    mapper.forget_disconnected(|id| id == SOURCE, &mut Vec::new());
    assert_eq!(mapper.receive(note), None);
    mapper.forget_disconnected(|_| false, &mut Vec::new());
    assert_eq!(mapper.receive(note), run);
    mapper.cancel_inputs(&mut Vec::new());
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
    bindings.bind(Binding::new(note, play));
    bindings.bind(Binding::new(cc, pad));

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

    bindings.bind(Binding::new(
        Control {
            source: 555,
            ..note
        },
        Action::Play(Side::B),
    ));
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

#[test]
fn portable_profile_remaps_sources_and_keeps_unrelated_catalog_mappings() {
    let folder = tempfile::tempdir().unwrap();
    let catalog = folder.path().join("catalog.sqlite");
    let file = folder.path().join("profile.json");
    let mut source = Bindings::default();
    source.bind(Binding::new(
        message(CC_HIGH).control,
        Action::Jog(Side::A, RelativeCc::BinaryOffset),
    ));
    Profile::new(&source, |id| {
        (id == SOURCE).then(|| "Deck controller".into())
    })
    .export(&file, &catalog)
    .unwrap();

    let profile = Profile::load(&file).unwrap();
    assert_eq!(profile.sources.get(&SOURCE).unwrap(), "Deck controller");

    let mut existing = Bindings::default();
    existing.bind(Binding::new(
        message(NOTE_ON).control,
        Action::Play(Side::B),
    ));
    let merged = profile
        .merge(&existing, &BTreeMap::from([(SOURCE, 71)]))
        .unwrap();
    merged.save(&catalog).unwrap();

    let mut mapper = Mapper {
        bindings: Bindings::load(&catalog).unwrap(),
        ..Mapper::default()
    };
    assert_eq!(mapper.receive(message(CC_HIGH)), None);
    assert_eq!(
        mapper.receive(decode_packet(71, &[CC_HIGH]).next().unwrap()),
        Some(InputEvent::Run(
            Action::Jog(Side::A, RelativeCc::BinaryOffset),
            63.0,
        )),
    );
    assert_eq!(
        mapper.receive(message(NOTE_ON)),
        Some(InputEvent::Run(Action::Play(Side::B), 1.0)),
    );
}

#[test]
fn portable_profile_requires_every_source_and_rejects_colliding_remaps() {
    let mut bindings = Bindings::default();
    let control = message(NOTE_ON).control;
    bindings.bind(Binding::new(control, Action::Play(Side::A)));
    bindings.bind(Binding::new(
        Control {
            source: 53,
            ..control
        },
        Action::Play(Side::B),
    ));
    let profile = Profile::new(&bindings, |_| None);
    let existing = Bindings::default();
    assert_eq!(profile.sources.len(), 2);
    assert!(
        profile
            .merge(&existing, &BTreeMap::from([(SOURCE, 71)]))
            .is_err()
    );
    assert!(
        profile
            .merge(&existing, &BTreeMap::from([(SOURCE, 71), (53, 71)]))
            .is_err()
    );
}

#[test]
fn portable_profile_rejects_unsupported_or_invalid_files() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("profile.json");
    for (version, note_number, valid) in [(1, 60, true), (2, 60, false), (1, 128, false)] {
        fs::write(
            &file,
            format!(
                r#"{{"profile_version":{version},"sources":{{"-17":"Deck"}},"bindings":[{{"control":{{"source":-17,"group":3,"channel":2,"kind":"note","number":{note_number}}},"action":{{"play":"A"}}}}]}}"#
            ),
        )
        .unwrap();
        assert_eq!(Profile::load(&file).is_ok(), valid);
    }
}

#[test]
fn portable_profile_cannot_overwrite_active_catalog_or_mapping_sidecar() {
    let folder = tempfile::tempdir().unwrap();
    let catalog = folder.path().join("catalog.sqlite");
    let sidecar = catalog.with_added_extension("midi.json");
    let mut bindings = Bindings::default();
    bindings.bind(Binding::new(
        message(NOTE_ON).control,
        Action::Play(Side::B),
    ));
    bindings.save(&catalog).unwrap();
    fs::write(&catalog, b"active catalog").unwrap();

    let profile = Profile::new(&bindings, |_| None);
    for path in [&catalog, &sidecar] {
        assert!(profile.export(path, &catalog).is_err());
    }
    assert_eq!(fs::read(&catalog).unwrap(), b"active catalog");
    assert_eq!(Bindings::load(&catalog).unwrap(), bindings);
}

#[test]
fn midi_learn_keeps_distinct_deck_controls_across_catalog_reload() {
    let folder = tempfile::tempdir().unwrap();
    let catalog = folder.path().join("catalog.sqlite");
    let actions = [
        Action::MemoryCue(Side::A, MemoryStep::Previous),
        Action::ManualLoop(Side::A, ManualLoopAction::In),
        Action::ExitLoop(Side::A),
        Action::Sync(Side::D),
        Action::Master(Side::D),
        Action::SetPadMode(Side::A, PadMode::BeatJump),
        Action::SetPadMode(Side::A, PadMode::BeatLoop),
        Action::SetPadMode(Side::A, PadMode::Slicer),
        Action::ActivePad(Side::A, 0),
        Action::HotCue(Side::A, 0),
    ];
    let note = |index: usize, value: u32| message(0x23920000 | ((60 + index as u32) << 8) | value);
    let mut mapper = Mapper::default();
    for (index, action) in actions.into_iter().enumerate() {
        mapper.learning = Some(action);
        let Some(InputEvent::Learn(binding)) = mapper.receive(note(index, 127)) else {
            panic!("could not learn {action:?}");
        };
        mapper.bindings.bind(binding);
    }
    mapper.bindings.save(&catalog).unwrap();

    let mut mapper = Mapper {
        bindings: Bindings::load(&catalog).unwrap(),
        ..Mapper::default()
    };
    for (index, action) in actions.into_iter().enumerate() {
        let control = note(index, 127).control;
        let press = || {
            Some(match action {
                Action::ActivePad(side, slot) => InputEvent::PadPress(side, slot, control),
                _ => InputEvent::Run(action, 1.0),
            })
        };
        assert_eq!(mapper.receive(note(index, 127)), press());
        assert_eq!(mapper.receive(note(index, 127)), None);
        let release =
            matches!(action, Action::ActivePad(_, _)).then_some(InputEvent::PadRelease(control));
        assert_eq!(mapper.receive(note(index, 0)), release);
        assert_eq!(mapper.receive(note(index, 127)), press());
    }
}

#[test]
fn midi_rejects_a_saved_active_pad_outside_the_pad_bank() {
    let folder = tempfile::tempdir().unwrap();
    let catalog = folder.path().join("catalog.sqlite");
    fs::write(
        catalog.with_added_extension("midi.json"),
        r#"{"version":1,"bindings":[{"control":{"source":-17,"group":3,"channel":2,"kind":"note","number":60},"action":{"active_pad":["A",8]}}]}"#,
    )
    .unwrap();
    assert!(Bindings::load(&catalog).is_err());
}

#[test]
fn active_midi_pad_releases_only_the_original_note_or_cc() {
    let note = message(NOTE_ON).control;
    let cc = message(CC_HIGH).control;
    let mut mapper = Mapper::default();
    for (control, slot) in [(note, 0), (cc, 1)] {
        mapper
            .bindings
            .bind(Binding::new(control, Action::ActivePad(Side::C, slot)));
    }

    assert_eq!(
        mapper.receive(message(NOTE_ON)),
        Some(InputEvent::PadPress(Side::C, 0, note))
    );
    assert_eq!(mapper.receive(message(NOTE_ON)), None);
    assert_eq!(
        mapper.receive(decode_packet(42, &[NOTE_OFF]).next().unwrap()),
        None
    );
    for wrong in [0x22823c40, 0x23833c40, 0x23823d40, 0x23b23c00] {
        assert_eq!(mapper.receive(message(wrong)), None);
    }
    assert_eq!(
        mapper.receive(message(NOTE_OFF)),
        Some(InputEvent::PadRelease(note))
    );
    assert_eq!(mapper.receive(message(NOTE_ZERO)), None);
    assert_eq!(
        mapper.receive(message(NOTE_ON)),
        Some(InputEvent::PadPress(Side::C, 0, note))
    );
    assert_eq!(
        mapper.receive(message(NOTE_ZERO)),
        Some(InputEvent::PadRelease(note))
    );

    assert_eq!(
        mapper.receive(message(CC_CENTER)),
        Some(InputEvent::PadPress(Side::C, 1, cc))
    );
    assert_eq!(mapper.receive(message(CC_HIGH)), None);
    assert_eq!(
        mapper.receive(message(CC_LOW)),
        Some(InputEvent::PadRelease(cc))
    );
    assert_eq!(mapper.receive(message(CC_LOW)), None);
}

#[test]
fn midi_disconnect_releases_only_the_held_pad_on_the_missing_source() {
    let a = message(NOTE_ON).control;
    let b = decode_packet(42, &[NOTE_ON]).next().unwrap().control;
    let mut mapper = Mapper::default();
    mapper
        .bindings
        .bind(Binding::new(a, Action::ActivePad(Side::A, 0)));
    mapper
        .bindings
        .bind(Binding::new(b, Action::ActivePad(Side::B, 0)));
    mapper.receive(message(NOTE_ON));
    mapper.receive(decode_packet(42, &[NOTE_ON]).next().unwrap());

    let mut released = Vec::new();
    mapper.forget_disconnected(|id| id != SOURCE, &mut released);
    assert_eq!(released, [InputEvent::PadRelease(a)]);
    assert_eq!(
        mapper.receive(decode_packet(42, &[NOTE_OFF]).next().unwrap()),
        Some(InputEvent::PadRelease(b)),
    );
    assert_eq!(mapper.receive(message(NOTE_OFF)), None);
}

#[test]
fn rx3_profile_dispatches_the_documented_messages_after_source_remapping() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("profiles/midi/xdj-rx3.json");
    let profile = Profile::load(&path).unwrap();
    assert_eq!(profile.sources.len(), 1);
    assert_eq!(profile.bindings.len(), 48);
    let reference = *profile.sources.keys().next().unwrap();
    assert_ne!(reference, SOURCE);
    let mut mapper = Mapper::default();
    mapper.update_bindings(
        profile
            .merge(&Bindings::default(), &BTreeMap::from([(reference, SOURCE)]))
            .unwrap(),
    );
    let mut receive = |source, status, number, value| {
        let packet = [u32::from_be_bytes([0x20, status, number, value])];
        mapper.receive(decode_packet(source, &packet).next().unwrap())
    };

    assert_eq!(receive(reference, 0x90, 0x00, 0x7f), None);
    for (side, deck_note, pad_note, jog_cc, fader_number) in [
        (Side::A, 0x90, 0x95, 0xb0, 0x11),
        (Side::B, 0x91, 0x96, 0xb1, 0x12),
    ] {
        for (number, action) in [
            (0x00, Action::Play(side)),
            (0x06, Action::ManualLoop(side, ManualLoopAction::In)),
            (0x07, Action::ManualLoop(side, ManualLoopAction::Out)),
            (0x08, Action::ExitLoop(side)),
            (0x0b, Action::MemoryCue(side, MemoryStep::Next)),
            (0x0c, Action::MemoryCue(side, MemoryStep::Previous)),
            (0x1e, Action::Master(side)),
            (0x1f, Action::Sync(side)),
        ] {
            let pressed = Some(InputEvent::Run(action, 1.0));
            assert_eq!(receive(SOURCE, deck_note, number, 0x7f), pressed);
            assert_eq!(receive(SOURCE, deck_note, number, 0x7f), None);
            assert_eq!(receive(SOURCE, deck_note, number, 0x00), None);
            assert_eq!(receive(SOURCE, deck_note, number, 0x7f), pressed);
        }
        for slot in 0..8 {
            assert_eq!(
                receive(SOURCE, pad_note, slot, 0x7f),
                Some(InputEvent::Run(Action::HotCue(side, slot), 1.0))
            );
            assert_eq!(receive(SOURCE, pad_note, slot + 8, 0x7f), None);
        }
        let jog = Action::Jog(side, RelativeCc::BinaryOffset);
        assert_eq!(
            receive(SOURCE, jog_cc, 0x21, 0x3f),
            Some(InputEvent::Run(jog, -1.0))
        );
        assert_eq!(receive(SOURCE, jog_cc, 0x21, 0x40), None);
        assert_eq!(
            receive(SOURCE, jog_cc, 0x21, 0x41),
            Some(InputEvent::Run(jog, 1.0))
        );
        assert_eq!(
            receive(SOURCE, jog_cc, 0x22, 0x41),
            Some(InputEvent::Run(
                Action::JogPlatter(side, RelativeCc::BinaryOffset),
                1.0
            )),
        );
        assert_eq!(receive(SOURCE, jog_cc, 0x00, 0x40), None);
        assert_eq!(
            receive(SOURCE, jog_cc, 0x20, 0x00),
            Some(InputEvent::Run(Action::Tempo(side), 0.5)),
        );
        assert_eq!(
            receive(SOURCE, 0xb4, fader_number, 0x7f),
            Some(InputEvent::Run(Action::Gain(side), 1.0))
        );
    }
    for (value, position) in [(0x00, 0.0), (0x40, 0.5), (0x7f, 1.0)] {
        assert_eq!(
            receive(SOURCE, 0xb4, 0x0b, value),
            Some(InputEvent::Run(Action::Crossfader, position))
        );
    }
}

#[test]
fn rx3_profile_dispatches_cue_touch_tempo_browse_and_load() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("profiles/midi/xdj-rx3.json");
    let profile = Profile::load(&path).unwrap();
    let mut mapper = Mapper {
        bindings: profile
            .merge(&Bindings::default(), &BTreeMap::from([(1, SOURCE)]))
            .unwrap(),
        ..Mapper::default()
    };

    for (address, action) in [
        (0x20900100, Action::DeckCue(Side::A)),
        (0x20912000, Action::JogTouch(Side::B)),
    ] {
        assert_eq!(
            mapper.receive(message(address | 0x7f)),
            Some(InputEvent::Hold(action, true))
        );
        assert_eq!(mapper.receive(message(address | 0x7f)), None);
        assert_eq!(
            mapper.receive(decode_packet(42, &[address]).next().unwrap()),
            None,
        );
        assert_eq!(
            mapper.receive(message(address)),
            Some(InputEvent::Hold(action, false))
        );
        assert_eq!(mapper.receive(message(address)), None);
    }

    let cue = Action::DeckCue(Side::A);
    assert_eq!(
        mapper.receive(message(0x2090017f)),
        Some(InputEvent::Hold(cue, true))
    );
    let mut releases = Vec::new();
    mapper.forget_disconnected(|_| false, &mut releases);
    assert_eq!(releases, [InputEvent::Hold(cue, false)]);
    assert_eq!(mapper.receive(message(0x20800140)), None);

    assert_eq!(
        mapper.receive(message(0x20b04f7f)),
        Some(InputEvent::Run(
            Action::Browse(RelativeCc::TwosComplement),
            -1.0
        )),
    );
    assert_eq!(
        mapper.receive(message(0x2091517f)),
        Some(InputEvent::Run(Action::Load(Side::B), 1.0)),
    );
}

#[test]
fn high_resolution_tempo_pairs_each_deck_and_discards_missing_or_stale_halves() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("profiles/midi/xdj-rx3.json");
    let mut mapper = Mapper {
        bindings: Profile::load(&path)
            .unwrap()
            .merge(&Bindings::default(), &BTreeMap::from([(1, SOURCE)]))
            .unwrap(),
        ..Mapper::default()
    };
    let now = Instant::now();
    let later = now + Duration::from_millis(51);
    assert_eq!(mapper.receive_at(message(0x20b0207f), now), None);
    assert_eq!(mapper.receive_at(message(0x20b00040), now), None);
    assert_eq!(mapper.receive_at(message(0x20b1007f), now), None);
    assert_eq!(
        mapper.receive_at(message(0x20b1207f), now),
        Some(InputEvent::Run(Action::Tempo(Side::B), 1.0)),
    );
    assert_eq!(mapper.receive_at(message(0x20b02001), later), None);
    assert_eq!(mapper.receive_at(message(0x20b00040), later), None);
    assert_eq!(
        mapper.receive_at(message(0x20b02000), later),
        Some(InputEvent::Run(Action::Tempo(Side::A), 0.5))
    );
    assert_eq!(mapper.receive_at(message(0x20b02001), later), None);
    assert_eq!(mapper.receive_at(message(0x20b00040), later), None);
    let Some(InputEvent::Run(Action::Tempo(Side::A), fine)) =
        mapper.receive_at(message(0x20b02001), later)
    else {
        panic!("Did not dispatch fine tempo");
    };
    assert!(fine > 0.5);
    assert!(fine < 0.5001);
    assert_eq!(mapper.receive_at(message(0x20b00000), later), None);
    mapper.cancel_inputs(&mut Vec::new());
    assert_eq!(mapper.receive_at(message(0x20b02000), later), None);
    assert_eq!(mapper.receive_at(message(0x20b00000), later), None);
    assert_eq!(
        mapper.receive_at(message(0x20b02000), later),
        Some(InputEvent::Run(Action::Tempo(Side::A), 0.0))
    );
}

#[cfg(target_os = "macos")]
#[test]
fn rx3_feedback_uses_expected_pad_and_transport_velocities() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("profiles/midi/xdj-rx3.json");
    let bindings = Profile::load(&path)
        .unwrap()
        .merge(&Bindings::default(), &BTreeMap::from([(1, SOURCE)]))
        .unwrap();
    let mut feedback = Feedback::default();
    let lit = feedback.update(&bindings, NoteRelease::ZeroVelocity, |_| true);
    for word in [0x2090007f, 0x2091017f, 0x2091517f, 0x20950001, 0x20960701] {
        assert!(lit.contains(&word), "Missing {word:08x}");
    }
    assert!(!lit.contains(&0x20901f7f));
    let off = feedback.update(&bindings, NoteRelease::ZeroVelocity, |_| false);
    for word in [0x20900000, 0x20910100, 0x20915100, 0x20950000, 0x20960700] {
        assert!(off.contains(&word), "Missing {word:08x}");
    }
}
