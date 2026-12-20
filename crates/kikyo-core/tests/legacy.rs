use std::path::{Path, PathBuf};

use kikyo_core::legacy::{
    Cell, Document, KeySpec, KeyboardMap, Position, ReadError, new_jis_106, new_us_101,
};
use kikyo_core::{Context, Engine, Input, Timing};

const ROMAJI: &str = "ローマ字シフト無し";
const ACTIVE: Context = Context {
    generation: 0,
    enabled: true,
};
const FIXED: Timing = Timing::Fixed {
    max_skew: 25_000,
    min_overlap: 5_000,
};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn all_distributed_layouts_and_maps_are_readable() {
    let map = new_jis_106();
    let bundled = include_str!("../../../scripts/release-assets.txt");
    let layouts = bundled.lines().filter(|path| path.starts_with("layout/"));
    let mut count = 0;
    for file in layouts {
        let path = root().join(file);
        let doc =
            Document::load(&path, &map).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        for section in &doc.sections {
            if !section.planes.iter().all(|plane| plane.cells.is_empty()) {
                doc.compile(&section.name, &map, true)
                    .unwrap_or_else(|err| panic!("{} [{}]: {err}", path.display(), section.name));
            }
        }
        count += 1;
    }
    assert_eq!(count, 15);
    for (filename, builtin) in [
        ("jis106_sample.txt", new_jis_106()),
        ("us101_sample.txt", new_us_101()),
    ] {
        let bytes = std::fs::read(root().join("map").join(filename)).unwrap();
        let custom = KeyboardMap::from_bytes(&bytes).unwrap();
        for name in ["a", "o", ",", "space"] {
            assert_eq!(
                custom.key_named(name),
                builtin.key_named(name),
                "{filename}: {name}"
            );
        }
    }
}

fn output(filename: &str, section: &str, keys: &[&str]) -> Cell {
    let map = new_jis_106();
    let doc = Document::load(root().join("layout").join(filename), &map).unwrap();
    let mut engine = Engine::new(
        doc.compile(section, &map, false).unwrap().layout,
        FIXED,
        ACTIVE,
    );
    let mut decisions = Vec::new();
    for (index, key) in keys.iter().enumerate() {
        decisions.extend(
            engine
                .step(
                    index as u64 * 1000,
                    ACTIVE,
                    Input::Down(map.key_named(key).unwrap()),
                )
                .unwrap()
                .decisions,
        );
    }
    for (index, key) in keys.iter().enumerate() {
        decisions.extend(
            engine
                .step(
                    10_000 + index as u64 * 1000,
                    ACTIVE,
                    Input::Up(map.key_named(key).unwrap()),
                )
                .unwrap()
                .decisions,
        );
    }
    assert_eq!(decisions.len(), 1, "{filename}: {keys:?}");
    engine
        .layout()
        .definition(decisions[0].definition)
        .action
        .clone()
}

fn plain(cell: Cell) -> String {
    let Cell::Sequence(seq) = cell else {
        panic!("expected sequence, got {cell:?}")
    };
    seq.into_iter()
        .map(|stroke| match stroke.key {
            KeySpec::Char(c) => c,
            other => panic!("expected character, got {other:?}"),
        })
        .collect()
}

#[test]
fn shingeta_reuses_a_held_character_key_from_the_matrix_cell() {
    let map = new_jis_106();
    let doc = Document::load(root().join("layout/新下駄配列.kky"), &map).unwrap();
    let [f, k, l] = ["f", "k", "l"].map(|name| map.key_named(name).unwrap());
    for (continuous, middle, expected) in [
        (
            false,
            [(30_000, Input::Up(k)), (50_000, Input::Down(l))],
            "moshi",
        ),
        (
            true,
            [(30_000, Input::Up(k)), (50_000, Input::Down(l))],
            "mori",
        ),
        (
            true,
            [(25_000, Input::Down(l)), (30_000, Input::Up(k))],
            "mori",
        ),
    ] {
        let layout = doc.compile(ROMAJI, &map, continuous).unwrap().layout;
        let mut engine = Engine::new(
            layout,
            Timing::Overlap {
                minimum_percent: 35,
            },
            ACTIVE,
        );
        let mut actual = String::new();
        for (at, input) in [
            (0, Input::Down(f)),
            (8_000, Input::Down(k)),
            middle[0],
            middle[1],
            (70_000, Input::Up(l)),
            (80_000, Input::Up(f)),
        ] {
            for decision in engine.step(at, ACTIVE, input).unwrap().decisions {
                actual += &plain(
                    engine
                        .layout()
                        .definition(decision.definition)
                        .action
                        .clone(),
                );
            }
        }
        assert_eq!(actual, expected, "continuous={continuous}, {middle:?}");
    }
}

#[test]
fn actual_shingeta_cells_produce_romaji_and_kana_sequences() {
    assert_eq!(
        plain(output("新下駄配列.kky", ROMAJI, &["a", "o"])),
        "rilyo"
    );
    assert_eq!(
        plain(output("新下駄配列.kky", ROMAJI, &["o", "t"])),
        "nilyu"
    );
    assert_eq!(plain(output("新下駄.bnz", ROMAJI, &["a"])), "no");
    assert_eq!(plain(output("新下駄.yab", ROMAJI, &["o"])), "ga");
    assert!(matches!(
        output("新下駄配列かな.kky", "かなシフト無し", &["a"]),
        Cell::Sequence(_)
    ));
}

#[test]
fn blanks_and_explicit_suppression_are_distinct() {
    let map = new_jis_106();
    let source = format!("[{ROMAJI}]\n,無,xx,\"\",\"a,b\"左,V1B");
    let doc = Document::from_bytes(source.as_bytes(), &map).unwrap();
    let plane = &doc.sections[0].planes[0];
    assert!(
        plane.cells[..3]
            .iter()
            .all(|cell| cell.value == Cell::Transparent)
    );
    assert_eq!(plane.cells[3].value, Cell::Suppress);
    assert_eq!(plane.cells[3].position, Position(0, 3));
    let Cell::Sequence(seq) = &plane.cells[4].value else {
        panic!("expected mixed sequence")
    };
    assert_eq!(seq[0].key, KeySpec::DirectString("a,b".into()));
    assert_eq!(seq[1].key, KeySpec::Scancode(0x4b, true));
    assert!(
        matches!(&plane.cells[5].value, Cell::Sequence(seq) if seq[0].key == KeySpec::VirtualKey(0x1b))
    );

    let compiled = doc.compile(ROMAJI, &map, false).unwrap();
    let mut engine = Engine::new(compiled.layout, FIXED, ACTIVE);
    let first = engine
        .step(0, ACTIVE, Input::Down(map.key_named("1").unwrap()))
        .unwrap();
    assert!(!first.intercept);
    let suppressed = engine
        .step(1, ACTIVE, Input::Down(map.key_named("4").unwrap()))
        .unwrap();
    assert!(suppressed.intercept);
    assert_eq!(
        engine
            .layout()
            .definition(suppressed.decisions[0].definition)
            .action,
        Cell::Suppress
    );
}

#[test]
fn errors_point_to_the_source() {
    let map = new_jis_106();
    let invalid = format!("[{ROMAJI}]\n<unknown>\na");
    let doc = Document::from_bytes(invalid.as_bytes(), &map).unwrap();
    assert!(
        matches!(doc.compile(ROMAJI, &map, false), Err(ReadError::Syntax(at, _)) if at.line == 2 && at.column == 1)
    );
    let invalid = format!("[{ROMAJI}]\nあ,\"a");
    assert!(
        matches!(Document::from_bytes(invalid.as_bytes(), &map), Err(ReadError::Syntax(at, _)) if at.line == 2 && at.column == 3)
    );
    assert!(matches!(
        Document::from_bytes(&[0xef, 0xbb, 0xbf, 0xff], &map),
        Err(ReadError::Encoding)
    ));
}

#[test]
fn naginata_v17_three_key_and_directional_editing_use_distributed_cells() {
    for direction in ["横", "縦"] {
        let filename = format!("薙刀式配列v17ベスト版(JIS{direction}書き).kky");
        for keys in [
            ["m", "e", "k"],
            ["m", "k", "e"],
            ["e", "m", "k"],
            ["e", "k", "m"],
            ["k", "e", "m"],
            ["k", "m", "e"],
        ] {
            assert_eq!(plain(output(&filename, ROMAJI, &keys)), "teli");
        }
        let Cell::Sequence(seq) = output(&filename, ROMAJI, &["d", "f", "j"]) else {
            panic!("expected an editing key");
        };
        assert_eq!(
            seq[0].key,
            KeySpec::Scancode(if direction == "横" { 0x4b } else { 0x48 }, true)
        );
    }
}

#[test]
fn alternate_legacy_planes_keep_press_order_for_the_same_key_set() {
    let map = new_jis_106();
    let source = format!("[{ROMAJI}]\n<1>\n, q\n<2>\nw");
    let doc = Document::from_bytes(source.as_bytes(), &map).unwrap();
    for (first, second, expected) in [("1", "2", "q"), ("2", "1", "w")] {
        let layout = doc.compile(ROMAJI, &map, false).unwrap().layout;
        let mut engine = Engine::new(layout, FIXED, ACTIVE);
        for (time, name) in [(0, first), (1000, second)] {
            assert!(
                engine
                    .step(time, ACTIVE, Input::Down(map.key_named(name).unwrap()))
                    .unwrap()
                    .decisions
                    .is_empty()
            );
        }
        let decisions = engine.step(6000, ACTIVE, Input::Clock).unwrap().decisions;
        assert_eq!(
            plain(
                engine
                    .layout()
                    .definition(decisions[0].definition)
                    .action
                    .clone()
            ),
            expected
        );
    }
}

#[test]
fn actual_shift_planes_and_function_mappings_are_preserved() {
    use kikyo_core::legacy::{FunctionTarget, physical_key};

    let filename = "薙刀式配列v17ベスト版(JIS横書き).kky";
    assert_eq!(
        plain(output(filename, "ローマ字左親指シフト", &["a"])),
        "se"
    );
    let Cell::Sequence(seq) = output(filename, "英数小指シフト", &["a"]) else {
        panic!("expected shifted A");
    };
    assert_eq!(seq[0].key, KeySpec::Char('A'));

    let map = new_jis_106();
    let doc = Document::load(root().join("layout/新下駄.yab"), &map).unwrap();
    assert_eq!(doc.function_swaps[0].from, physical_key(0x38, false));
    assert_eq!(
        doc.function_swaps[0].to,
        FunctionTarget::Key(physical_key(0x201, false))
    );
    let shifted = output("新下駄.yab", "拡張親指シフト1", &["a"]);
    assert!(matches!(shifted, Cell::Sequence(seq) if seq[0].mods.ctrl));
}

#[test]
fn utf8_bom_and_shift_jis_decode_to_the_same_cell() {
    let source = "[ローマ字シフト無し]\nの";
    let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
    utf8_bom.extend_from_slice(source.as_bytes());
    let (sjis, _, had_errors) = encoding_rs::SHIFT_JIS.encode(source);
    assert!(!had_errors);
    let map = new_jis_106();
    for bytes in [source.as_bytes(), &utf8_bom, &sjis] {
        let doc = Document::from_bytes(bytes, &map).unwrap();
        assert_eq!(
            plain(doc.sections[0].planes[0].cells[0].value.clone()),
            "no"
        );
    }
}

#[test]
fn kky_profile_uses_the_layout_encoding_and_leaves_the_display_name_alone() {
    let map = new_jis_106();
    let source = "[桔梗設定]\n; 設定の説明\ntiming.mode=lead\ntiming.lead_max_percent=45\n[ローマ字シフト無し]\n; 配列名\nの";
    let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
    utf8_bom.extend_from_slice(source.as_bytes());
    let (sjis, _, had_errors) = encoding_rs::SHIFT_JIS.encode(source);
    assert!(!had_errors);
    for bytes in [source.as_bytes(), &utf8_bom, &sjis] {
        let doc = Document::from_named_bytes(Path::new("example.KKY"), bytes, &map).unwrap();
        assert_eq!(doc.name.as_deref(), Some("配列名"));
        assert_eq!(doc.sections.len(), 1);
        assert_eq!(
            doc.profile.timing,
            Some(Timing::Lead {
                maximum_percent: 45
            })
        );
    }
    let bnz =
        Document::from_named_bytes(Path::new("example.bnz"), source.as_bytes(), &map).unwrap();
    assert_eq!(bnz.profile.timing, None);
}

#[test]
fn extended_thumb_resolves_legacy_sources_and_rejects_invalid_routes() {
    let map = new_jis_106();
    let old = Document::load(root().join("layout/新下駄.yab"), &map).unwrap();
    let at = kikyo_core::legacy::Location {
        line: 42,
        column: 3,
    };
    assert_eq!(
        old.extended_thumb_source("extended1", at).unwrap(),
        Some(kikyo_core::legacy::physical_key(0x38, false))
    );
    let parse = |rows| {
        let text = format!("[機能キー]\n{rows}\n");
        Document::from_bytes(text.as_bytes(), &map).unwrap()
    };
    assert_eq!(
        parse("Space,F1\nF1,拡張1")
            .extended_thumb_source("extended1", at)
            .unwrap(),
        map.key_named("space")
    );
    for (rows, line, diagnostic) in [
        ("Space,F1\nF1,Space", 2, "cyclic"),
        ("Space,拡張1\nSpace,拡張2", 3, "duplicate"),
        ("Space,拡張1\nF1,拡張1", 42, "more than one"),
        ("拡張2,拡張1", 42, "no physical"),
        ("Space,拡張1\n拡張1,F1", 42, "final"),
        ("Space,拡張2", 42, "no physical"),
    ] {
        let result = parse(rows).extended_thumb_source("extended1", at);
        assert!(
            matches!(result, Err(ReadError::Syntax(location, message)) if location.line == line && message.contains(diagnostic)),
            "{rows}"
        );
    }
}
