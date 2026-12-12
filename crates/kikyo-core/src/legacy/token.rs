// Token expansion ported from Kikyo 68d16ee.
use super::{KeySpec, KeyStroke, KeyboardMap, Modifiers, Token};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TokenParseMode {
    Romaji,
    Kana,
}

pub(super) fn parse_mode_for_section_name(name: &str) -> TokenParseMode {
    if is_kana_array_section_name(name) {
        TokenParseMode::Kana
    } else {
        TokenParseMode::Romaji
    }
}

fn is_kana_array_section_name(name: &str) -> bool {
    matches!(
        super::compact(name).as_str(),
        "かなシフト無し"
            | "かな左親指シフト"
            | "かな右親指シフト"
            | "かな小指シフト"
            | "かな小指左親指シフト"
            | "かな小指右親指シフト"
    )
}

pub(super) fn parse_token_with_mode(
    raw: &str,
    mode: TokenParseMode,
    kb_map: &KeyboardMap,
) -> Token {
    if raw.is_empty() || raw == "無" || raw.eq_ignore_ascii_case("xx") {
        return Token::None;
    }

    // If double-quoted, it was returned as DirectString.
    // If single-quoted, it was returned as ImeChar (currently treated as expanded sequence).

    // We want to support mixed sequences like "【】"Left.
    // So we need to parse the string into tokens.
    // But current logic parses the whole string at once.
    // Examples: "ni", "'ni'", "\"ni\"", "SLeft", "\"【】\"Left"

    // If it starts with quote, we can try to parse a quoted string first.
    // But bare keys can also be mixed? e.g. Left"【】" -> Left, DirectString.

    // Let's implement a simple loop to consume valid tokens.
    let mut seq = Vec::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        // 1. Check for quoted string
        if chars[i] == '"' || chars[i] == '\'' {
            let quote = chars[i];
            // Find closing quote
            let mut j = i + 1;
            let mut escaped = false;
            let mut close_found = false;
            while j < chars.len() {
                if escaped {
                    escaped = false;
                } else if chars[j] == '\\' {
                    escaped = true;
                } else if chars[j] == quote {
                    close_found = true;
                    break;
                }
                j += 1;
            }

            if close_found {
                let inner: String = chars[i + 1..j].iter().collect();
                let unquoted = parse_quoted(&inner, quote);
                if quote == '"' {
                    seq.push(KeyStroke {
                        key: KeySpec::DirectString(unquoted),
                        mods: Modifiers::none(),
                    });
                } else {
                    // Single quote -> Expand as before
                    let sub_seq = parse_key_sequence_expanded_with_mode(&unquoted, mode, kb_map);
                    seq.extend(sub_seq);
                }
                i = j + 1;
                continue;
            } else {
                // Mismatched quote -> fallback to old logic or error?
                // Old logic: treat as part of sequence if not valid quote block?
                // For now, let's treat it as part of bare sequence if not closed.
            }
        }

        // 2. Parse as bare key sequence until next quote or end
        // But wait, "SLeft" is parsed by parse_key_sequence_expanded which handles modifiers like 'S'.
        // If we have "S\"a\"", 'S' is Modifier, '"a"' is DirectString.
        // Can we apply Shift to DirectString? No.
        // So Modifiers should only apply to the next KEY.

        // Let's grab a chunk of chars until a quote is seen.
        let mut j = i;
        while j < chars.len() && chars[j] != '"' && chars[j] != '\'' {
            j += 1;
        }

        if j > i {
            let chunk: String = chars[i..j].iter().collect();
            // This chunk might contain modifiers and keys.
            let sub_seq = parse_key_sequence_expanded_with_mode(&chunk, mode, kb_map);
            seq.extend(sub_seq);
            i = j;
        } else {
            // j == i. This happens if chars[i] is quote (and not handled by 1).
            // This implies an unclosed quote or a logic error.
            // To prevent infinite loop, we MUST advance i.
            // We can treat the quote as a literal char or just skip it.
            // Let's treat it as a part of the sequence (literal quote).
            let chunk: String = chars[i..i + 1].iter().collect();
            let sub_seq = parse_key_sequence_expanded_with_mode(&chunk, mode, kb_map);
            seq.extend(sub_seq);
            i += 1;
        }
    }

    if seq.is_empty() {
        Token::None
    } else {
        Token::KeySequence(seq)
    }
}

fn parse_key_sequence_expanded_with_mode(
    raw: &str,
    mode: TokenParseMode,
    kb_map: &KeyboardMap,
) -> Vec<KeyStroke> {
    let mut seq = Vec::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;

    let mut current_mods = Modifiers::none();

    while i < chars.len() {
        let c = chars[i];

        // Check for modifiers -- but only consume as a modifier prefix if there's
        // a non-modifier character following. Otherwise, treat as a literal letter.
        // This preserves "Sa" -> Shift+a while making bare "S" output literal "S"
        // (needed by layouts that assign a bare uppercase S/C/A/W to a cell).
        if matches!(c, 'S' | 'C' | 'A' | 'W') {
            let has_following_non_modifier =
                (i + 1..chars.len()).any(|j| !matches!(chars[j], 'S' | 'C' | 'A' | 'W'));
            if has_following_non_modifier {
                match c {
                    'S' => current_mods.shift = true,
                    'C' => current_mods.ctrl = true,
                    'A' => current_mods.alt = true,
                    'W' => current_mods.win = true,
                    _ => unreachable!(),
                }
                i += 1;
                continue;
            }
            // Else fall through to default parsing (treat as literal letter).
        }

        let (mut strokes, consumed) = parse_unit(&chars[i..], mode, kb_map);

        // Apply accumulated modifiers to the first stroke of the sequence
        if let Some(first) = strokes.first_mut() {
            first.mods.ctrl |= current_mods.ctrl;
            first.mods.shift |= current_mods.shift;
            first.mods.alt |= current_mods.alt;
            first.mods.win |= current_mods.win;
        }

        // Reset modifiers after applying (or discarding if no strokes)
        current_mods = Modifiers::none();

        seq.extend(strokes);
        i += consumed;
    }
    seq
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KanaLayoutKey {
    Char(char),
    ShiftedChar(char),
    Scancode(u16, bool),
}

fn kana_layout_key_to_stroke(key: KanaLayoutKey) -> KeyStroke {
    match key {
        KanaLayoutKey::Char(c) => KeyStroke {
            key: KeySpec::Char(c),
            mods: Modifiers::none(),
        },
        KanaLayoutKey::ShiftedChar(c) => {
            let mut mods = Modifiers::none();
            mods.shift = true;
            KeyStroke {
                key: KeySpec::Char(c),
                mods,
            }
        }
        KanaLayoutKey::Scancode(sc, ext) => KeyStroke {
            key: KeySpec::Scancode(sc, ext),
            mods: Modifiers::none(),
        },
    }
}

fn normalize_kana_for_layout(c: char) -> char {
    let code = c as u32;
    if (0x30A1..=0x30F6).contains(&code) {
        char::from_u32(code - 0x60).unwrap_or(c)
    } else {
        c
    }
}

fn split_dakuten_kana(c: char) -> Option<(char, char)> {
    match c {
        'が' => Some(('か', '゛')),
        'ぎ' => Some(('き', '゛')),
        'ぐ' => Some(('く', '゛')),
        'げ' => Some(('け', '゛')),
        'ご' => Some(('こ', '゛')),
        'ざ' => Some(('さ', '゛')),
        'じ' => Some(('し', '゛')),
        'ず' => Some(('す', '゛')),
        'ぜ' => Some(('せ', '゛')),
        'ぞ' => Some(('そ', '゛')),
        'だ' => Some(('た', '゛')),
        'ぢ' => Some(('ち', '゛')),
        'づ' => Some(('つ', '゛')),
        'で' => Some(('て', '゛')),
        'ど' => Some(('と', '゛')),
        'ば' => Some(('は', '゛')),
        'び' => Some(('ひ', '゛')),
        'ぶ' => Some(('ふ', '゛')),
        'べ' => Some(('へ', '゛')),
        'ぼ' => Some(('ほ', '゛')),
        'ぱ' => Some(('は', '゜')),
        'ぴ' => Some(('ひ', '゜')),
        'ぷ' => Some(('ふ', '゜')),
        'ぺ' => Some(('へ', '゜')),
        'ぽ' => Some(('ほ', '゜')),
        'ゔ' => Some(('う', '゛')),
        _ => None,
    }
}

fn kana_layout_key(c: char, _kb_map: &KeyboardMap) -> Option<KanaLayoutKey> {
    match c {
        'ぬ' => Some(KanaLayoutKey::Char('1')),
        'ふ' => Some(KanaLayoutKey::Char('2')),
        'あ' => Some(KanaLayoutKey::Char('3')),
        'う' => Some(KanaLayoutKey::Char('4')),
        'え' => Some(KanaLayoutKey::Char('5')),
        'お' => Some(KanaLayoutKey::Char('6')),
        'や' => Some(KanaLayoutKey::Char('7')),
        'ゆ' => Some(KanaLayoutKey::Char('8')),
        'よ' => Some(KanaLayoutKey::Char('9')),
        'わ' => Some(KanaLayoutKey::Char('0')),
        'を' => Some(KanaLayoutKey::ShiftedChar('0')),
        'ほ' => Some(KanaLayoutKey::Char('-')),
        'へ' => Some(KanaLayoutKey::Char('^')),
        'ー' => Some(KanaLayoutKey::Char('\\')),
        'た' => Some(KanaLayoutKey::Char('q')),
        'て' => Some(KanaLayoutKey::Char('w')),
        'い' => Some(KanaLayoutKey::Char('e')),
        'す' => Some(KanaLayoutKey::Char('r')),
        'か' => Some(KanaLayoutKey::Char('t')),
        'ん' => Some(KanaLayoutKey::Char('y')),
        'な' => Some(KanaLayoutKey::Char('u')),
        'に' => Some(KanaLayoutKey::Char('i')),
        'ら' => Some(KanaLayoutKey::Char('o')),
        'せ' => Some(KanaLayoutKey::Char('p')),
        '゛' | '゙' => Some(KanaLayoutKey::Char('@')),
        '゜' | '゚' => Some(KanaLayoutKey::Char('[')),
        'ち' => Some(KanaLayoutKey::Char('a')),
        'と' => Some(KanaLayoutKey::Char('s')),
        'し' => Some(KanaLayoutKey::Char('d')),
        'は' => Some(KanaLayoutKey::Char('f')),
        'き' => Some(KanaLayoutKey::Char('g')),
        'く' => Some(KanaLayoutKey::Char('h')),
        'ま' => Some(KanaLayoutKey::Char('j')),
        'の' => Some(KanaLayoutKey::Char('k')),
        'り' => Some(KanaLayoutKey::Char('l')),
        'れ' => Some(KanaLayoutKey::Char(';')),
        'け' => Some(KanaLayoutKey::Char(':')),
        'む' => Some(KanaLayoutKey::Char(']')),
        'つ' => Some(KanaLayoutKey::Char('z')),
        'さ' => Some(KanaLayoutKey::Char('x')),
        'そ' => Some(KanaLayoutKey::Char('c')),
        'ひ' => Some(KanaLayoutKey::Char('v')),
        'こ' => Some(KanaLayoutKey::Char('b')),
        'み' => Some(KanaLayoutKey::Char('n')),
        'も' => Some(KanaLayoutKey::Char('m')),
        'ね' => Some(KanaLayoutKey::Char(',')),
        'る' => Some(KanaLayoutKey::Char('.')),
        'め' => Some(KanaLayoutKey::Char('/')),
        'ろ' => Some(KanaLayoutKey::Scancode(0x73, false)),
        'ぁ' => Some(KanaLayoutKey::ShiftedChar('3')),
        'ぃ' => Some(KanaLayoutKey::ShiftedChar('e')),
        'ぅ' => Some(KanaLayoutKey::ShiftedChar('4')),
        'ぇ' => Some(KanaLayoutKey::ShiftedChar('5')),
        'ぉ' => Some(KanaLayoutKey::ShiftedChar('6')),
        'ゃ' => Some(KanaLayoutKey::ShiftedChar('7')),
        'ゅ' => Some(KanaLayoutKey::ShiftedChar('8')),
        'ょ' => Some(KanaLayoutKey::ShiftedChar('9')),
        'っ' => Some(KanaLayoutKey::ShiftedChar('z')),
        'ゎ' => Some(KanaLayoutKey::ShiftedChar('0')),
        _ => None,
    }
}

fn kana_char_to_key_sequence(c: char, kb_map: &KeyboardMap) -> Option<Vec<KeyStroke>> {
    let kana = normalize_kana_for_layout(c);
    if let Some((base, mark)) = split_dakuten_kana(kana) {
        let mut seq = kana_char_to_key_sequence(base, kb_map)?;
        seq.extend(kana_char_to_key_sequence(mark, kb_map)?);
        return Some(seq);
    }
    let key = kana_layout_key(kana, kb_map)?;
    Some(vec![kana_layout_key_to_stroke(key)])
}

fn kana_symbol_fallback_stroke(c: char) -> Option<KeyStroke> {
    match c {
        '。' => {
            let mut mods = Modifiers::none();
            mods.shift = true;
            Some(KeyStroke {
                key: KeySpec::Char('.'),
                mods,
            })
        }
        '、' => {
            let mut mods = Modifiers::none();
            mods.shift = true;
            Some(KeyStroke {
                key: KeySpec::Char(','),
                mods,
            })
        }
        '［' => {
            let mut mods = Modifiers::none();
            mods.shift = true;
            Some(KeyStroke {
                key: KeySpec::Char('['),
                mods,
            })
        }
        '］' => {
            let mut mods = Modifiers::none();
            mods.shift = true;
            Some(KeyStroke {
                key: KeySpec::Char(']'),
                mods,
            })
        }
        '／' => {
            let mut mods = Modifiers::none();
            mods.shift = true;
            Some(KeyStroke {
                key: KeySpec::Char('/'),
                mods,
            })
        }
        '・' => {
            let mut mods = Modifiers::none();
            mods.shift = true;
            Some(KeyStroke {
                key: KeySpec::Char('/'),
                mods,
            })
        }
        'ー' => Some(KeyStroke {
            key: KeySpec::Char('\\'),
            mods: Modifiers::none(),
        }),
        _ => None,
    }
}

fn kana_special_with_f9(c: char) -> Option<Vec<KeyStroke>> {
    match c {
        '｀' => {
            let mut mods = Modifiers::none();
            mods.shift = true;
            Some(vec![
                KeyStroke {
                    key: KeySpec::Char('@'),
                    mods,
                },
                KeyStroke {
                    key: KeySpec::Scancode(0x43, false), // F9
                    mods: Modifiers::none(),
                },
            ])
        }
        _ => None,
    }
}

fn kana_fullwidth_alnum_with_f9(c: char) -> Option<Vec<KeyStroke>> {
    let ascii = match c {
        '１' => '1',
        '２' => '2',
        '３' => '3',
        '４' => '4',
        '５' => '5',
        '６' => '6',
        '７' => '7',
        '８' => '8',
        '９' => '9',
        '０' => '0',
        '－' => '-',
        '＾' => '^',
        '￥' | '＼' => '\\',
        '：' => ':',
        '；' => ';',
        '＠' => '@',
        '＊' => '*',
        '（' => '(',
        '）' => ')',
        '！' => '!',
        '”' | '＂' => '"',
        '＃' => '#',
        '＄' => '$',
        '％' => '%',
        '＆' => '&',
        '’' | '＇' => '\'',
        '＝' => '=',
        '～' => '~',
        '｜' => '|',
        '＜' => '<',
        '＞' => '>',
        '？' => '?',
        '＿' => '_',
        _ => return None,
    };

    Some(vec![
        KeyStroke {
            key: KeySpec::Char(ascii),
            mods: Modifiers::none(),
        },
        KeyStroke {
            key: KeySpec::Scancode(0x43, false), // F9
            mods: Modifiers::none(),
        },
    ])
}

fn parse_unit(
    chars: &[char],
    mode: TokenParseMode,
    kb_map: &KeyboardMap,
) -> (Vec<KeyStroke>, usize) {
    if chars.is_empty() {
        return (Vec::new(), 0);
    }
    let c = chars[0];

    if matches!(mode, TokenParseMode::Kana) {
        if let Some(kana_keys) = kana_char_to_key_sequence(c, kb_map) {
            return (kana_keys, 1);
        }
        if let Some(stroke) = kana_symbol_fallback_stroke(c) {
            return (vec![stroke], 1);
        }
        if let Some(seq) = kana_special_with_f9(c) {
            return (seq, 1);
        }
        if let Some(seq) = kana_fullwidth_alnum_with_f9(c) {
            return (seq, 1);
        }
    }

    // 1. Try Kana -> Romaji
    if let Some(romaji) = super::romaji_map::kana_to_romaji(c) {
        let mut seq = Vec::new();
        for r in romaji.chars() {
            seq.push(KeyStroke {
                key: KeySpec::Char(r),
                mods: Modifiers::none(),
            });
        }
        return (seq, 1);
    }

    // 2. Try normalized symbol
    if let Some(norm) = super::romaji_map::normalize_symbol(c) {
        return (
            vec![KeyStroke {
                key: KeySpec::Char(norm),
                mods: Modifiers::none(),
            }],
            1,
        );
    }

    // 3. Fallback to existing logic
    if let Some(stroke) = fullwidth_shifted_keystroke(c) {
        return (vec![stroke], 1);
    }

    if c == '機' {
        let mut j = 1;
        let mut digits = String::new();
        while j < chars.len() && chars[j].is_ascii_digit() {
            digits.push(chars[j]);
            j += 1;
        }
        if let Ok(num) = digits.parse::<u8>()
            && let Some(sc) = function_key_scancode(num)
        {
            return (
                vec![KeyStroke {
                    key: KeySpec::Scancode(sc, false),
                    mods: Modifiers::none(),
                }],
                j,
            );
        }
        return (Vec::new(), j);
    } else if c == 'V' {
        let mut j = 1;
        let mut digits = String::new();
        while j < chars.len() && chars[j].is_ascii_hexdigit() {
            digits.push(chars[j]);
            j += 1;
        }
        if !digits.is_empty()
            && let Ok(value) = u32::from_str_radix(&digits, 16)
            && value <= 0xFF
        {
            return (
                vec![KeyStroke {
                    key: KeySpec::VirtualKey(value as u16),
                    mods: Modifiers::none(),
                }],
                j,
            );
        }
        return (Vec::new(), j);
    }

    // Default single char
    (
        vec![KeyStroke {
            key: parse_single_key_char(c),
            mods: Modifiers::none(),
        }],
        1,
    )
}

fn parse_quoted(raw: &str, quote: char) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }

        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let mut hex = String::new();
                while let Some(next) = chars.clone().next() {
                    if next.is_ascii_hexdigit() {
                        hex.push(next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if hex.is_empty() {
                    out.push('u');
                } else if let Ok(value) = u32::from_str_radix(&hex, 16)
                    && let Some(ch) = char::from_u32(value)
                {
                    out.push(ch);
                }
            }
            Some('\'') if quote == '\'' => out.push('\''),
            Some('"') if quote == '"' => out.push('"'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn parse_single_key_char(c: char) -> KeySpec {
    if let Some((sc, ext)) = special_key_scancode(c) {
        return KeySpec::Scancode(sc, ext);
    }
    match c {
        '日' => return KeySpec::ImeOn,
        '英' => return KeySpec::ImeOff,
        _ => {}
    }
    KeySpec::Char(normalize_key_char(c))
}

fn fullwidth_shifted_keystroke(c: char) -> Option<KeyStroke> {
    let key_char = match c {
        '（' => '8',
        '）' => '9',
        '＋' => ';',
        '＊' => ':',
        _ => return None,
    };
    let mut mods = Modifiers::none();
    mods.shift = true;
    Some(KeyStroke {
        key: KeySpec::Char(key_char),
        mods,
    })
}

fn normalize_key_char(c: char) -> char {
    match c {
        '\u{FF41}'..='\u{FF5A}' => {
            std::char::from_u32(c as u32 - 0xFEE0).unwrap_or(c) // Lowercase fullwidth -> Lowercase halfwidth
        }
        '\u{FF21}'..='\u{FF3A}' => {
            std::char::from_u32(c as u32 - 0xFEE0).unwrap_or(c) // Uppercase fullwidth -> Uppercase halfwidth
        }
        'A'..='Z' => c, // Preserver uppercase
        '\u{FF10}'..='\u{FF19}' => std::char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        '，' => ',',
        '．' => '.',
        '／' => '/',
        '：' => ':',
        '；' => ';',
        '＠' => '@',
        '［' => '[',
        '］' => ']',
        '＼' | '￥' => '\\',
        '＾' => '^',
        '－' => '-',
        '＋' => '+',
        '＊' => '*',
        '（' => '(',
        '）' => ')',
        '　' => ' ',
        _ => c.to_ascii_lowercase(),
    }
}

fn special_key_scancode(c: char) -> Option<(u16, bool)> {
    match c {
        '\n' | '\r' => Some((0x1C, false)), // Enter
        '逃' => Some((0x01, false)),        // Esc
        '入' => Some((0x1C, false)),        // Enter
        '空' => Some((0x39, false)),        // Space
        '後' => Some((0x0E, false)),        // Backspace
        '消' => Some((0x53, true)),         // Delete
        '挿' => Some((0x52, true)),         // Insert
        '上' => Some((0x48, true)),         // Up
        '左' => Some((0x4B, true)),         // Left
        '右' => Some((0x4D, true)),         // Right
        '下' => Some((0x50, true)),         // Down
        '家' => Some((0x47, true)),         // Home
        '終' => Some((0x4F, true)),         // End
        '前' => Some((0x49, true)),         // Page Up
        '次' => Some((0x51, true)),         // Page Down
        '変' => Some((0x79, false)),        // Convert
        _ => None,
    }
}

fn function_key_scancode(num: u8) -> Option<u16> {
    match num {
        1 => Some(0x3B),
        2 => Some(0x3C),
        3 => Some(0x3D),
        4 => Some(0x3E),
        5 => Some(0x3F),
        6 => Some(0x40),
        7 => Some(0x41),
        8 => Some(0x42),
        9 => Some(0x43),
        10 => Some(0x44),
        11 => Some(0x57),
        12 => Some(0x58),
        _ => None,
    }
}
