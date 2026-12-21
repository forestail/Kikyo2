use kikyo_core::Key;
use kikyo_core::legacy::physical_key;

// Apple virtual key position to legacy JIS/Set 1 position, based on Kikyo 68d16ee.
const POSITIONS: &[(u16, u16, bool)] = &[
    (0x00, 0x1E, false), // A
    (0x0B, 0x30, false), // B
    (0x08, 0x2E, false), // C
    (0x02, 0x20, false), // D
    (0x0E, 0x12, false), // E
    (0x03, 0x21, false), // F
    (0x05, 0x22, false), // G
    (0x04, 0x23, false), // H
    (0x22, 0x17, false), // I
    (0x26, 0x24, false), // J
    (0x28, 0x25, false), // K
    (0x25, 0x26, false), // L
    (0x2E, 0x32, false), // M
    (0x2D, 0x31, false), // N
    (0x1F, 0x18, false), // O
    (0x23, 0x19, false), // P
    (0x0C, 0x10, false), // Q
    (0x0F, 0x13, false), // R
    (0x01, 0x1F, false), // S
    (0x11, 0x14, false), // T
    (0x20, 0x16, false), // U
    (0x09, 0x2F, false), // V
    (0x0D, 0x11, false), // W
    (0x07, 0x2D, false), // X
    (0x10, 0x15, false), // Y
    (0x06, 0x2C, false), // Z
    (0x12, 0x02, false), // 1
    (0x13, 0x03, false), // 2
    (0x14, 0x04, false), // 3
    (0x15, 0x05, false), // 4
    (0x17, 0x06, false), // 5
    (0x16, 0x07, false), // 6
    (0x1A, 0x08, false), // 7
    (0x1C, 0x09, false), // 8
    (0x19, 0x0A, false), // 9
    (0x1D, 0x0B, false), // 0
    (0x1B, 0x0C, false), // -
    (0x18, 0x0D, false), // ^
    (0x5D, 0x7D, false), // Yen
    (0x21, 0x1A, false), // @
    (0x1E, 0x1B, false), // [
    (0x29, 0x27, false), // ;
    (0x27, 0x28, false), // :
    (0x2A, 0x2B, false), // ]
    (0x2B, 0x33, false), // ,
    (0x2F, 0x34, false), // .
    (0x2C, 0x35, false), // /
    (0x5E, 0x73, false), // Underscore
    (0x38, 0x2A, false), // LShift
    (0x3C, 0x36, false), // RShift
    (0x3B, 0x1D, false), // LCtrl
    (0x3E, 0x1D, true),  // RCtrl
    (0x3A, 0x38, false), // LAlt
    (0x3D, 0x38, true),  // RAlt
    (0x37, 0x5B, true),  // LCommand
    (0x36, 0x5C, true),  // RCommand
    (0x31, 0x39, false), // Space
    (0x24, 0x1C, false), // Return
    (0x33, 0x0E, false), // Backspace
    (0x30, 0x0F, false), // Tab
    (0x35, 0x01, false), // Esc
    (0x66, 0x7B, false), // Eisu (Muhenkan)
    (0x68, 0x79, false), // Kana (Henkan)
    (0x7E, 0x48, true),  // Up
    (0x7D, 0x50, true),  // Down
    (0x7B, 0x4B, true),  // Left
    (0x7C, 0x4D, true),  // Right
    (0x75, 0x53, true),  // Forward Delete
    (0x72, 0x52, true),  // Help / Insert position
    (0x73, 0x47, true),  // Home
    (0x77, 0x4F, true),  // End
    (0x74, 0x49, true),  // Page Up
    (0x79, 0x51, true),  // Page Down
    (0x7A, 0x3B, false), // F1
    (0x78, 0x3C, false),
    (0x63, 0x3D, false),
    (0x76, 0x3E, false),
    (0x60, 0x3F, false),
    (0x61, 0x40, false),
    (0x62, 0x41, false),
    (0x64, 0x42, false),
    (0x65, 0x43, false),
    (0x6D, 0x44, false),
    (0x67, 0x57, false),
    (0x6F, 0x58, false), // F12
];

// IOKit device-dependent side flags, grouped by Quartz modifier family.
const MODIFIERS: &[(u64, [(u16, u64); 2])] = &[
    (1 << 17, [(0x38, 0x02), (0x3c, 0x04)]),   // Shift
    (1 << 18, [(0x3b, 0x01), (0x3e, 0x2000)]), // Control
    (1 << 19, [(0x3a, 0x20), (0x3d, 0x40)]),   // Option
    (1 << 20, [(0x37, 0x08), (0x36, 0x10)]),   // Command
];

pub(super) fn modifier_side(code: u16) -> Option<u64> {
    MODIFIERS
        .iter()
        .flat_map(|(_, pair)| pair)
        .find_map(|&(apple, side)| (apple == code).then_some(side))
}

pub(super) fn visible_flags(flags: u64, captured: u64) -> u64 {
    let mut visible = flags & !captured;
    for &(aggregate, [(_, left), (_, right)]) in MODIFIERS {
        let family = left | right;
        if flags & captured & family != 0 && visible & family == 0 {
            visible &= !aggregate;
        }
    }
    visible
}

const NORMALIZED_TABLE: [Option<Key>; 128] = {
    let mut table = [None; 128];
    let mut i = 0;
    while i < POSITIONS.len() {
        let (apple, scan, extended) = POSITIONS[i];
        if (apple as usize) < table.len() {
            let code = if extended { scan | 0x8000 } else { scan };
            table[apple as usize] = Some(Key(code));
        }
        i += 1;
    }
    table
};

pub(super) fn normalized(code: u16) -> Option<Key> {
    NORMALIZED_TABLE
        .get(code as usize)
        .copied()
        .flatten()
        .or_else(|| {
            POSITIONS.iter().find_map(|&(apple, scan, extended)| {
                (apple == code).then_some(physical_key(scan, extended))
            })
        })
}

pub(super) fn native(scan: u16, extended: bool) -> Option<u16> {
    POSITIONS
        .iter()
        .find_map(|&(apple, value, ext)| (scan == value && extended == ext).then_some(apple))
}

pub(super) fn from_vk(vk: u16) -> Option<u16> {
    let (scan, extended) = match vk {
        0x08 => (0x0e, false),
        0x09 => (0x0f, false),
        0x0d => (0x1c, false),
        0x1b => (0x01, false),
        0x20 => (0x39, false),
        0x21 => (0x49, true),
        0x22 => (0x51, true),
        0x23 => (0x4f, true),
        0x24 => (0x47, true),
        0x25 => (0x4b, true),
        0x26 => (0x48, true),
        0x27 => (0x4d, true),
        0x28 => (0x50, true),
        0x2d => (0x52, true),
        0x2e => (0x53, true),
        0x30..=0x39 | 0x41..=0x5a => {
            return from_char(char::from_u32(vk.into())?).map(|(key, _)| key);
        }
        0x70..=0x79 => (vk - 0x70 + 0x3b, false),
        0x7a..=0x7b => (vk - 0x7a + 0x57, false),
        _ => return None,
    };
    native(scan, extended)
}

/// Physical characters for the Apple JIS layout. Other text uses Unicode.
pub(super) fn from_char(c: char) -> Option<(u16, bool)> {
    const LETTERS: [u16; 26] = [
        0x00, 0x0b, 0x08, 0x02, 0x0e, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2e, 0x2d, 0x1f,
        0x23, 0x0c, 0x0f, 0x01, 0x11, 0x20, 0x09, 0x0d, 0x07, 0x10, 0x06,
    ];
    let (base, shift) = match c {
        'A'..='Z' => (c.to_ascii_lowercase(), true),
        '!' => ('1', true),
        '"' => ('2', true),
        '#' => ('3', true),
        '$' => ('4', true),
        '%' => ('5', true),
        '&' => ('6', true),
        '\'' => ('7', true),
        '(' => ('8', true),
        ')' => ('9', true),
        '=' => ('-', true),
        '~' => ('^', true),
        '|' => ('¥', true),
        '\x60' => ('@', true),
        '{' => ('[', true),
        '}' => (']', true),
        '+' => (';', true),
        '*' => (':', true),
        '<' => (',', true),
        '>' => ('.', true),
        '?' => ('/', true),
        '_' => ('\\', true),
        _ => (c, false),
    };
    let code = match base {
        'a'..='z' => LETTERS[(base as u8 - b'a') as usize],
        '0' => 0x1d,
        '1' => 0x12,
        '2' => 0x13,
        '3' => 0x14,
        '4' => 0x15,
        '5' => 0x17,
        '6' => 0x16,
        '7' => 0x1a,
        '8' => 0x1c,
        '9' => 0x19,
        '-' => 0x1b,
        '^' => 0x18,
        '¥' => 0x5d,
        '@' => 0x21,
        '[' => 0x1e,
        ';' => 0x29,
        ':' => 0x27,
        ']' => 0x2a,
        ',' => 0x2b,
        '.' => 0x2f,
        '/' => 0x2c,
        '\\' => 0x5e,
        ' ' => 0x31,
        '\t' => 0x30,
        '\r' | '\n' => 0x24,
        _ => return None,
    };
    Some((code, shift))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_option_preserves_the_opposite_side_and_other_modifiers() {
        let option = 1 << 19;
        let command = (1 << 20) | 0x08;
        let left = modifier_side(0x3a).unwrap();
        let right = modifier_side(0x3d).unwrap();
        assert_eq!(visible_flags(option | left | command, left), command);
        assert_eq!(visible_flags(option | left | right, left), option | right);
        assert_eq!(visible_flags(option | left | right, left | right), 0);
        assert_eq!(visible_flags(option, left), option);
    }

    #[test]
    fn apple_and_legacy_physical_positions_round_trip() {
        for &(apple, scan, extended) in POSITIONS {
            assert_eq!(normalized(apple), Some(physical_key(scan, extended)));
            assert_eq!(native(scan, extended), Some(apple));
        }
        assert_eq!(normalized(0xffff), None);
    }

    #[test]
    fn common_output_keys_match_the_jis_physical_positions() {
        assert_eq!(from_char('A'), Some((0, true)));
        assert_eq!(from_char('o'), Some((0x1f, false)));
        assert_eq!(from_char('@'), Some((0x21, false)));
        assert_eq!(from_char('て'), None);
        assert_eq!(from_vk(0x25), Some(0x7b));
        assert_eq!(from_vk(0x26), Some(0x7e));
        assert_eq!(from_vk(0x0d), Some(0x24));
        assert_eq!(from_vk(0xffff), None);
    }
}
