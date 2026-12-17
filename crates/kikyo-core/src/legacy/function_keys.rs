// Function-key names ported from Kikyo 68d16ee.
use super::{FunctionTarget, physical_key};

pub(super) fn parse_function_key_spec(name: &str) -> Option<FunctionTarget> {
    let name = match name {
        name if name.eq_ignore_ascii_case("backspace") => "BackSpace",
        name => name,
    };
    let key = match name {
        "Esc" => Some(physical_key(0x01, false)),
        "Tab" => Some(physical_key(0x0F, false)),
        "無変換" => Some(physical_key(0x7B, false)),
        "Space" => Some(physical_key(0x39, false)),
        "変換" => Some(physical_key(0x79, false)),
        "Enter" => Some(physical_key(0x1C, false)),
        "BackSpace" => Some(physical_key(0x0E, false)),
        "Delete" => Some(physical_key(0x53, true)),
        "Insert" => Some(physical_key(0x52, true)),
        "左Shift" => Some(physical_key(0x2A, false)),
        "右Shift" => Some(physical_key(0x36, false)),
        "左Ctrl" => Some(physical_key(0x1D, false)),
        "右Ctrl" => Some(physical_key(0x1D, true)),
        "左Alt" => Some(physical_key(0x38, false)),
        "右Alt" => Some(physical_key(0x38, true)),
        "CapsLock/英数" | "CapsLock" => Some(physical_key(0x3A, false)),
        "半角/全角" => Some(physical_key(0x29, false)),
        "カタカナ/ひらがな" => Some(physical_key(0x70, false)),
        "左Win" => Some(physical_key(0x5B, true)),
        "右Win" => Some(physical_key(0x5C, true)),
        "Applications" => Some(physical_key(0x5D, true)),
        "上" => Some(physical_key(0x48, true)),
        "左" => Some(physical_key(0x4B, true)),
        "右" => Some(physical_key(0x4D, true)),
        "下" => Some(physical_key(0x50, true)),
        "Home" => Some(physical_key(0x47, true)),
        "End" => Some(physical_key(0x4F, true)),
        "PageUp" => Some(physical_key(0x49, true)),
        "PageDown" => Some(physical_key(0x51, true)),
        "拡張1" => Some(physical_key(0x0201, false)),
        "拡張2" => Some(physical_key(0x0202, false)),
        "拡張3" => Some(physical_key(0x0203, false)),
        "拡張4" => Some(physical_key(0x0204, false)),
        "Capsロック" => return Some(FunctionTarget::CapsLock),
        "日" => return Some(FunctionTarget::ImeOn),
        "英" => return Some(FunctionTarget::ImeOff),
        "かなロック" => return Some(FunctionTarget::KanaLock),
        _ => function_key_scancode_from_name(name).map(|sc| physical_key(sc, false)),
    }?;

    Some(FunctionTarget::Key(key))
}

fn function_key_scancode_from_name(name: &str) -> Option<u16> {
    let number = name.strip_prefix('F')?.parse::<u8>().ok()?;
    match number {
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
        13 => Some(0x64),
        14 => Some(0x65),
        15 => Some(0x66),
        16 => Some(0x67),
        17 => Some(0x68),
        18 => Some(0x69),
        19 => Some(0x6A),
        20 => Some(0x6B),
        21 => Some(0x6C),
        22 => Some(0x6D),
        23 => Some(0x6E),
        24 => Some(0x76),
        _ => None,
    }
}
