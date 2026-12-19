use kikyo_core::{
    CandidateRejection, CandidateStatus, Context, Decision, Definition, Engine, Input, Key, Layout,
    Timing,
};

const ACTIVE: Context = Context {
    generation: 0,
    enabled: true,
};
const FIXED: Timing = Timing::Fixed {
    max_skew: 25_000,
    min_overlap: 5_000,
};
const LEAD: Timing = Timing::Lead {
    maximum_percent: 50,
};
const OVERLAP: Timing = Timing::Overlap {
    minimum_percent: 35,
};

fn key(letter: char) -> Key {
    Key(letter as u16)
}

fn down(letter: char) -> Input {
    Input::Down(key(letter))
}
fn up(letter: char) -> Input {
    Input::Up(key(letter))
}

fn definition(keys: &str, shift: &str, action: &'static str) -> Definition<&'static str> {
    Definition {
        keys: keys.chars().map(key).collect(),
        continuous: shift.chars().map(key).collect(),
        continuous_thumb: None,
        priority: 0,
        on_release: keys == " ",
        repeat_on_hold: false,
        action,
    }
}

fn engine(timing: Timing, definitions: &[(&str, &str, &'static str)]) -> Engine<&'static str> {
    let layout = Layout::new(
        definitions
            .iter()
            .map(|&(keys, shift, action)| definition(keys, shift, action))
            .collect(),
    )
    .unwrap();
    Engine::new(layout, timing, ACTIVE)
}

fn replay(engine: &mut Engine<&'static str>, events: &[(u64, Input)]) -> (String, Vec<Decision>) {
    let mut text = String::new();
    let mut decisions = Vec::new();
    for &(ms, input) in events {
        for decision in engine.step(ms * 1000, ACTIVE, input).unwrap().decisions {
            text.push_str(engine.layout().definition(decision.definition).action);
            decisions.push(decision);
        }
    }
    (text, decisions)
}

#[test]
fn shingeta_compares_chord_split_and_rollover_merge() {
    let definitions = [
        ("o", "", "が"),
        ("a", "", "の"),
        ("t", "", "て"),
        ("ot", "", "にゅ"),
        ("j", "", "う"),
        ("ao", "", "りょ"),
        ("h", "", "く"),
    ];
    let input = [
        (0, down('o')),
        (6, down('t')),
        (38, up('t')),
        (42, up('o')),
        (61, down('j')),
        (95, up('j')),
        (110, down('a')),
        (124, down('o')),
        (139, up('a')),
        (175, up('o')),
        (190, down('h')),
        (222, up('h')),
    ];
    for (timing, expected) in [
        (OVERLAP, "にゅうのがく"),
        (LEAD, "にゅうりょく"),
        (FIXED, "にゅうりょく"),
    ] {
        assert_eq!(
            replay(&mut engine(timing, &definitions), &input).0,
            expected
        );
    }
    let mut traced = engine(OVERLAP, &definitions);
    traced.start_diagnostics();
    let actual = replay(&mut traced, &input);
    assert_eq!(actual, replay(&mut engine(OVERLAP, &definitions), &input));
    assert!(
        traced
            .finish_diagnostics()
            .candidates
            .iter()
            .any(|candidate| {
                candidate.at == 175_000
                    && candidate.keys == [key('a'), key('o')]
                    && candidate.status == CandidateStatus::Rejected(CandidateRejection::Ratio)
            })
    );
    let rollover = [
        (0, down('a')),
        (60, down('o')),
        (90, up('o')),
        (95, up('a')),
    ];
    for (timing, expected) in [(OVERLAP, "りょ"), (LEAD, "のが"), (FIXED, "のが")] {
        assert_eq!(
            replay(&mut engine(timing, &definitions), &rollover).0,
            expected
        );
    }
}

#[test]
fn four_keys_and_release_of_an_extension() {
    let definitions = [
        ("a", "", "a"),
        ("ab", "", "2"),
        ("abc", "", "3"),
        ("abcd", "", "4"),
    ];
    let start = [(0, down('a')), (5, down('b')), (10, down('c'))];
    let mut four = engine(FIXED, &definitions);
    assert_eq!(replay(&mut four, &start).0, "");
    assert_eq!(
        replay(&mut four, &[(25, down('d')), (30, Input::Clock)]).0,
        "4"
    );

    let mut three = engine(FIXED, &definitions);
    assert_eq!(replay(&mut three, &start).0, "");
    let (output, decisions) = replay(&mut three, &[(15, up('c')), (26, Input::Clock)]);
    assert_eq!(output, "3");
    // A+B+C+D still has a possible future C until the join window closes.
    assert_eq!(decisions[0].at, 25_001);

    let mut two = engine(FIXED, &definitions);
    assert_eq!(replay(&mut two, &start[..2]).0, "");
    assert_eq!(replay(&mut two, &[(10, up('a'))]).0, "2");
}

#[test]
fn three_keys_are_unordered() {
    for order in ["abc", "acb", "bac", "bca", "cab", "cba"] {
        let mut engine = engine(FIXED, &[("abc", "", "外来音")]);
        let mut events: Vec<_> = order
            .chars()
            .enumerate()
            .map(|(i, k)| (i as u64, down(k)))
            .collect();
        events.push((7, Input::Clock));
        assert_eq!(replay(&mut engine, &events).0, "外来音");
    }
}

#[test]
fn space_tap_and_reuse_held_shift_with_rollover() {
    let definitions = [
        (" ", "", "_"),
        (" a", " ", "A"),
        (" b", " ", "B"),
        ("a", "", "a"),
    ];
    let mut engine = engine(FIXED, &definitions);
    assert_eq!(
        replay(
            &mut engine,
            &[(0, down(' ')), (100, Input::Clock), (101, up(' '))]
        )
        .0,
        "_"
    );
    let events = [
        (110, down(' ')),
        (112, down('a')),
        (117, Input::Clock),
        (150, down('b')),
        (153, up('a')),
        (155, up(' ')),
        (158, up('b')),
    ];
    let (output, decisions) = replay(&mut engine, &events);
    assert_eq!(output, "AB");
    assert_eq!(decisions[0].presses[0], decisions[1].presses[0]);
}

#[test]
fn repeat_keeps_id_and_repress_gets_new_id() {
    let mut engine = engine(FIXED, &[("a", "", "a"), ("ab", "", "X")]);
    let (output, decisions) = replay(
        &mut engine,
        &[
            (0, down('a')),
            (5, up('a')),
            (5, down('a')),
            (31, Input::Clock),
            (32, Input::Repeat(key('a'))),
            (33, up('a')),
        ],
    );
    assert_eq!(output, "aaa");
    assert_ne!(decisions[0].presses, decisions[1].presses);
    assert_eq!(decisions[1].presses, decisions[2].presses);
    assert!(decisions[2].repeat);
}

#[test]
fn switching_context_cancels_pending_input_and_drains_held_keys() {
    let mut engine = engine(FIXED, &[("a", "", "a"), ("ab", "", "X")]);
    assert!(engine.step(0, ACTIVE, down('a')).unwrap().intercept);
    let next = Context {
        generation: 1,
        enabled: true,
    };
    assert!(
        engine
            .step(100_000, next, Input::Clock)
            .unwrap()
            .decisions
            .is_empty()
    );
    let release = engine.step(100_000, next, up('a')).unwrap();
    assert!(release.intercept);
    assert!(release.decisions.is_empty());
    assert!(!engine.step(101_000, next, down('z')).unwrap().intercept);
    assert!(engine.step(100_999, next, Input::Clock).is_err());
    assert!(engine.step(102_000, next, down('a')).unwrap().intercept);
    assert_eq!(
        engine.step(103_000, next, up('a')).unwrap().decisions.len(),
        1
    );
}

#[test]
fn timing_boundaries_with_arrival_order_and_an_undefined_key() {
    let definitions = [("a", "", "a"), ("b", "", "b"), ("ab", "", "X")];
    for (press, release, expected) in [
        (25_000, 30_000, "X"),
        (25_001, 30_001, "ab"),
        (25_000, 29_999, "ab"),
    ] {
        let mut engine = engine(FIXED, &definitions);
        let mut output = String::new();
        for (at, input) in [
            (0, down('a')),
            (press, down('b')),
            (release, up('a')),
            (release + 1, up('b')),
        ] {
            for decision in engine.step(at, ACTIVE, input).unwrap().decisions {
                output.push_str(engine.layout().definition(decision.definition).action);
            }
        }
        assert_eq!(output, expected);
    }
    let mut engine = engine(FIXED, &definitions);
    let (output, decisions) = replay(
        &mut engine,
        &[
            (0, down('a')),
            (0, up('a')),
            (0, down('b')),
            (1, down('z')),
            (2, up('b')),
        ],
    );
    assert_eq!(output, "ab");
    assert_eq!(decisions[0].at, 0);

    let mut engine = self::engine(FIXED, &definitions);
    assert_eq!(
        replay(
            &mut engine,
            &[
                (0, down('a')),
                (1, down('b')),
                (2, down('z')),
                (6, Input::Clock)
            ]
        )
        .0,
        "X"
    );
}

#[test]
fn lead_interval_ends_at_next_physical_down() {
    let definitions = [("a", "", "a"), ("b", "", "b"), ("ab", "", "X")];
    let events = [
        (0, down('a')),
        (14, down('b')),
        (17, down('z')),
        (45, up('a')),
        (65, up('b')),
    ];
    let (output, decisions) = replay(&mut engine(LEAD, &definitions), &events);
    assert_eq!(output, "ab");
    assert_eq!(decisions[0].at, 17_000);
}

#[test]
fn character_shift_can_be_reused_and_release_stops_reuse() {
    let definitions = [
        ("a", "", "a"),
        ("ab", "a", "X"),
        ("ac", "a", "Y"),
        ("c", "", "c"),
    ];
    let (output, decisions) = replay(
        &mut engine(FIXED, &definitions),
        &[
            (0, down('b')),
            (1, down('a')),
            (6, Input::Clock),
            (40, down('c')),
            (45, Input::Clock),
            (46, up('a')),
            (47, up('c')),
            (48, down('c')),
            (49, up('c')),
        ],
    );
    assert_eq!(output, "XYc");
    assert_eq!(decisions[0].presses[1], decisions[1].presses[0]);
    assert_ne!(decisions[1].presses[1], decisions[2].presses[0]);
}

#[test]
fn ready_candidates_use_priority_then_arrival_order() {
    for (priority, expected) in [(0, "B"), (1, "C")] {
        let mut ac = definition("ac", "", "C");
        ac.priority = priority;
        let mut engine = Engine::new(
            Layout::new(vec![definition("ab", "", "B"), ac]).unwrap(),
            FIXED,
            ACTIVE,
        );
        assert_eq!(
            replay(
                &mut engine,
                &[
                    (0, down('a')),
                    (1, down('b')),
                    (1, down('c')),
                    (6, Input::Clock),
                ]
            )
            .0,
            expected
        );
    }
}

#[test]
fn changing_layout_drains_old_presses_and_no_output_can_be_defined() {
    let mut engine = engine(FIXED, &[("a", "", "a"), ("ab", "", "B")]);
    engine.step(0, ACTIVE, down('a')).unwrap();
    let new = Layout::new(vec![definition("a", "", "")]).unwrap();
    engine.replace_layout(new, FIXED);
    assert_eq!(engine.next_deadline(), None);
    assert!(
        engine
            .step(1000, ACTIVE, Input::Repeat(key('a')))
            .unwrap()
            .decisions
            .is_empty()
    );
    let result = engine.step(2000, ACTIVE, up('a')).unwrap();
    assert!(result.intercept);
    assert!(result.decisions.is_empty());
    let (output, decisions) = replay(&mut engine, &[(3, down('a')), (4, up('a'))]);
    assert!(output.is_empty());
    assert_eq!(decisions.len(), 1);
}

#[test]
fn ordering_boundary_commits_pending_single_before_external_action() {
    let mut engine = engine(FIXED, &[("a", "", "a"), ("b", "", "b"), ("ab", "", "x")]);
    let (output, decisions) = replay(
        &mut engine,
        &[
            (0, down('a')),
            (5, Input::Boundary),
            (6, down('b')),
            (12, up('a')),
            (13, up('b')),
        ],
    );
    assert_eq!(output, "ab");
    assert_eq!(decisions[0].at, 5_000);
    assert_ne!(decisions[0].presses, decisions[1].presses);
}
