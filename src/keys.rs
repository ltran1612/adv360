//! Token table and physical key map for the Kinesis Advantage360 (SmartSet,
//! non-Pro). Token names and per-layer defaults follow the file format the
//! keyboard firmware reads from its v-Drive, as documented by Kinesis' own
//! SmartSet App source (github.com/KinesisCorporation/SmartSetApps, GPL-3).

pub const LAYER_COUNT: usize = 5;
pub const LAYER_HEADERS: [&str; LAYER_COUNT] =
    ["<base>", "<keypad>", "<function1>", "<function2>", "<function3>"];
pub const LAYER_NAMES: [&str; LAYER_COUNT] = ["base", "keypad", "function1", "function2", "function3"];
pub const LAYER_TITLES: [&str; LAYER_COUNT] = ["Base", "Keypad", "Fn1", "Fn2", "Fn3"];

pub fn layer_index(name: &str) -> Option<usize> {
    let n = name.trim().trim_matches(|c| c == '<' || c == '>').to_ascii_lowercase();
    match n.as_str() {
        "base" | "default" | "0" => Some(0),
        "keypad" | "kp" | "1" => Some(1),
        "function1" | "fn1" | "fn" | "2" => Some(2),
        "function2" | "fn2" | "3" => Some(3),
        "function3" | "fn3" | "4" => Some(4),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cat {
    Letter,
    Number,
    Symbol,
    Modifier,
    Edit,
    Nav,
    Function,
    Keypad,
    Media,
    Mouse,
    Layer,
    Profile,
    MultiMod,
    Special,
    /// Only meaningful inside a macro body (delays, speed, repeat).
    MacroOnly,
    /// Names a physical position only (left of `>`), never an action.
    PositionOnly,
}

impl Cat {
    pub fn name(self) -> &'static str {
        match self {
            Cat::Letter => "letter",
            Cat::Number => "number",
            Cat::Symbol => "symbol",
            Cat::Modifier => "modifier",
            Cat::Edit => "edit",
            Cat::Nav => "navigation",
            Cat::Function => "function",
            Cat::Keypad => "keypad",
            Cat::Media => "media",
            Cat::Mouse => "mouse",
            Cat::Layer => "layer",
            Cat::Profile => "profile",
            Cat::MultiMod => "multimodifier",
            Cat::Special => "special",
            Cat::MacroOnly => "macro-only",
            Cat::PositionOnly => "position-only",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Token {
    /// Canonical spelling written to the file.
    pub name: String,
    /// Short label for the keyboard diagram (<= 5 chars).
    pub label: String,
    pub desc: String,
    pub cat: Cat,
}

fn t(v: &mut Vec<Token>, name: &str, label: &str, desc: &str, cat: Cat) {
    v.push(Token { name: name.into(), label: label.into(), desc: desc.into(), cat });
}

/// Every token usable as an action or position (delays `d001`-`d999` and the
/// macro prefixes `s1`-`s9` / `x1`-`x9` are recognised separately).
pub fn tokens() -> &'static [Token] {
    use std::sync::OnceLock;
    static T: OnceLock<Vec<Token>> = OnceLock::new();
    T.get_or_init(build_tokens)
}

fn build_tokens() -> Vec<Token> {
    let mut v = Vec::new();
    for c in 'a'..='z' {
        let s = c.to_string();
        t(&mut v, &s, &s.to_uppercase(), &format!("Letter {}", s.to_uppercase()), Cat::Letter);
    }
    for (d, sh) in "1234567890".chars().zip("!@#$%^&*()".chars()) {
        let s = d.to_string();
        t(&mut v, &s, &s, &format!("Number row {d} (shifted {sh})"), Cat::Number);
    }
    for (n, l, d) in [
        ("eql", "=", "Equals = (shifted +)"),
        ("hyph", "-", "Hyphen - (shifted _)"),
        ("fsls", "/", "Forward slash / (shifted ?)"),
        ("bsls", "\\", "Backslash \\ (shifted |)"),
        ("apos", "'", "Apostrophe ' (shifted \")"),
        ("grav", "`", "Grave ` (shifted ~)"),
        ("scol", ";", "Semicolon ; (shifted :)"),
        ("comm", ",", "Comma , (shifted <)"),
        ("perd", ".", "Period . (shifted >)"),
        ("obrk", "[", "Open bracket [ (shifted {)"),
        ("cbrk", "]", "Close bracket ] (shifted })"),
        ("int#", "intl", "International key (ISO 102nd key)"),
    ] {
        t(&mut v, n, l, d, Cat::Symbol);
    }
    for (n, l, d) in [
        ("lshf", "LShft", "Left Shift"),
        ("rshf", "RShft", "Right Shift"),
        ("lctr", "LCtrl", "Left Ctrl"),
        ("rctr", "RCtrl", "Right Ctrl"),
        ("lalt", "LAlt", "Left Alt"),
        ("ralt", "RAlt", "Right Alt"),
        ("lwin", "LWin", "Left Win / Super"),
        ("rwin", "RWin", "Right Win / Super"),
    ] {
        t(&mut v, n, l, d, Cat::Modifier);
    }
    for (n, l, d) in [
        ("esc", "Esc", "Escape"),
        ("tab", "Tab", "Tab"),
        ("caps", "Caps", "Caps Lock"),
        ("ent", "Enter", "Enter"),
        ("spc", "Space", "Space"),
        ("bspc", "Bksp", "Backspace"),
        ("del", "Del", "Delete"),
        ("ins", "Ins", "Insert"),
        ("prnt", "PrtSc", "Print Screen"),
        ("sclk", "ScrLk", "Scroll Lock"),
        ("paus", "Pause", "Pause / Break"),
        ("app", "Menu", "Application (context menu) key"),
    ] {
        t(&mut v, n, l, d, Cat::Edit);
    }
    for (n, l, d) in [
        ("left", "←", "Left arrow"),
        ("rght", "→", "Right arrow"),
        ("up", "↑", "Up arrow"),
        ("down", "↓", "Down arrow"),
        ("home", "Home", "Home"),
        ("end", "End", "End"),
        ("pgup", "PgUp", "Page Up"),
        ("pgdn", "PgDn", "Page Down"),
    ] {
        t(&mut v, n, l, d, Cat::Nav);
    }
    for i in 1..=24 {
        let s = format!("F{i}");
        t(&mut v, &s, &s, &format!("Function key F{i}"), Cat::Function);
    }
    for i in 0..=9 {
        t(&mut v, &format!("kp{i}"), &format!("kp{i}"), &format!("Keypad {i}"), Cat::Keypad);
    }
    for (n, l, d) in [
        ("kp/", "kp/", "Keypad divide"),
        ("kp*", "kp*", "Keypad multiply"),
        ("kp-", "kp-", "Keypad subtract"),
        ("kp+", "kp+", "Keypad add"),
        ("kp.", "kp.", "Keypad period"),
        ("kp=", "kp=", "Keypad equals"),
        ("kpen", "kpEnt", "Keypad Enter"),
        ("nmlk", "NumLk", "Num Lock"),
    ] {
        t(&mut v, n, l, d, Cat::Keypad);
    }
    for (n, l, d) in [
        ("mute", "Mute", "Mute"),
        ("vol-", "Vol-", "Volume down"),
        ("vol+", "Vol+", "Volume up"),
        ("play", "Play", "Play"),
        ("plpa", "Pl/Pa", "Play / Pause"),
        ("cpau", "MPaus", "Media pause"),
        ("stop", "Stop", "Stop"),
        ("prev", "Prev", "Previous track"),
        ("next", "Next", "Next track"),
        ("fwrd", "Fwd", "Fast forward"),
        ("rewd", "Rew", "Rewind"),
        ("recr", "Rec", "Record"),
        ("ejct", "Eject", "Eject"),
        ("ranp", "Rand", "Random play"),
        ("plsk", "PlSkp", "Play skip"),
        ("calc", "Calc", "Calculator"),
        ("mmut", "MicMt", "Microphone mute"),
        ("pwdn", "Power", "Power / shutdown"),
    ] {
        t(&mut v, n, l, d, Cat::Media);
    }
    for (n, l, d) in [
        ("lmou", "LClk", "Left mouse button"),
        ("mmou", "MClk", "Middle mouse button"),
        ("rmou", "RClk", "Right mouse button"),
        ("4mou", "Btn4", "Mouse button 4"),
        ("5mou", "Btn5", "Mouse button 5"),
        ("sumo", "ScrUp", "Mouse scroll up"),
        ("sdmo", "ScrDn", "Mouse scroll down"),
        ("moul", "Ms←", "Mouse move left"),
        ("mour", "Ms→", "Mouse move right"),
        ("mouu", "Ms↑", "Mouse move up"),
        ("moud", "Ms↓", "Mouse move down"),
    ] {
        t(&mut v, n, l, d, Cat::Mouse);
    }
    for (n, l, d) in [
        ("defs", "BaseS", "Base layer shift (while held)"),
        ("deft", "BaseT", "Base layer toggle"),
        ("keys", "KpSh", "Keypad layer shift (while held)"),
        ("keyt", "KpTog", "Keypad layer toggle"),
        ("fn1s", "Fn1S", "Fn1 layer shift (while held)"),
        ("fn1t", "Fn1T", "Fn1 layer toggle"),
        ("fn2s", "Fn2S", "Fn2 layer shift (while held)"),
        ("fn2t", "Fn2T", "Fn2 layer toggle"),
        ("fn3s", "Fn3S", "Fn3 layer shift (while held)"),
        ("fn3t", "Fn3T", "Fn3 layer toggle"),
    ] {
        t(&mut v, n, l, d, Cat::Layer);
    }
    for i in 0..=9 {
        t(&mut v, &format!("pro{i}"), &format!("Pro{i}"), &format!("Switch to profile {i}"), Cat::Profile);
    }
    for (n, d) in [
        ("hypr", "Hyper = Ctrl+Alt+Win+Shift"),
        ("meh", "Meh = Ctrl+Alt+Shift"),
        ("caws", "Ctrl+Alt+Win+Shift"),
        ("cawx", "Ctrl+Alt+Win"),
        ("cxws", "Ctrl+Win+Shift"),
        ("caxs", "Ctrl+Alt+Shift"),
        ("xaws", "Alt+Win+Shift"),
        ("caxx", "Ctrl+Alt"),
        ("cxwx", "Ctrl+Win"),
        ("cxxs", "Ctrl+Shift"),
        ("xawx", "Alt+Win"),
        ("xaxs", "Alt+Shift"),
        ("xxws", "Win+Shift"),
    ] {
        t(&mut v, n, n, d, Cat::MultiMod);
    }
    for (n, l, d) in [
        ("null", "∅", "No action (dead key)"),
        ("led+", "Led+", "Indicator LED brightness up"),
        ("led-", "Led-", "Indicator LED brightness down"),
        ("mstp", "MStop", "Stop macro playback"),
    ] {
        t(&mut v, n, l, d, Cat::Special);
    }
    for i in 0..=10 {
        t(&mut v, &format!("hk{i}"), &format!("hk{i}"), &format!("Hotkey {i} (hk1-hk4 are the four inner-column keys)"), Cat::Special);
    }
    t(&mut v, "dran", "dran", "Random delay (macro)", Cat::MacroOnly);
    for (n, l, d) in [
        ("kp", "Kp", "Keypad-toggle key position (top row, left module)"),
        ("lfn", "LFn", "Left Fn key position"),
        ("rfn", "RFn", "Right Fn key position"),
        ("pedl", "Pedal", "Foot pedal jack position"),
    ] {
        t(&mut v, n, l, d, Cat::PositionOnly);
    }
    v
}

pub fn find(name: &str) -> Option<&'static Token> {
    tokens().iter().find(|t| t.name.eq_ignore_ascii_case(name))
}

/// `d001`..`d999` millisecond delay.
pub fn is_delay(name: &str) -> bool {
    let n = name.as_bytes();
    n.len() == 4 && (n[0] == b'd' || n[0] == b'D') && n[1..].iter().all(u8::is_ascii_digit) && &name[1..] != "000"
}

pub fn is_modifier(name: &str) -> bool {
    find(name).is_some_and(|t| t.cat == Cat::Modifier)
}

/// Valid on the right of `>` in a `[..]>[..]` remap.
pub fn is_action(name: &str) -> bool {
    find(name).is_some_and(|t| !matches!(t.cat, Cat::MacroOnly | Cat::PositionOnly))
}

/// Valid as a `{step}` inside a macro body.
pub fn is_macro_step(name: &str) -> bool {
    is_delay(name) || find(name).is_some_and(|t| !matches!(t.cat, Cat::PositionOnly | Cat::MultiMod))
}

pub fn label(name: &str) -> String {
    match find(name) {
        Some(t) => t.label.clone(),
        None => name.to_string(),
    }
}

pub fn canonical(name: &str) -> String {
    match find(name) {
        Some(t) => t.name.clone(),
        None => name.to_ascii_lowercase(),
    }
}

/// A physical key. `pos` is the token naming it on the left of `>`;
/// `defaults` is its factory action on each of the five layers.
#[derive(Clone, Debug)]
pub struct Position {
    pub index: usize,
    pub pos: &'static str,
    pub defaults: [&'static str; LAYER_COUNT],
    /// Column / row on the diagram grid (see `tui`).
    pub col: u16,
    pub row: u16,
    pub what: &'static str,
}

pub const SMARTSET_INDEX: usize = 7;

pub fn positions() -> &'static [Position] {
    use std::sync::OnceLock;
    static P: OnceLock<Vec<Position>> = OnceLock::new();
    P.get_or_init(build_positions)
}

fn build_positions() -> Vec<Position> {
    // (position token, col, row, description). Order = SmartSet key index.
    const BASE: [(&str, u16, u16, &str); 77] = [
        ("eql", 0, 0, "left top row, outer"),
        ("1", 1, 0, "left top row"),
        ("2", 2, 0, "left top row"),
        ("3", 3, 0, "left top row"),
        ("4", 4, 0, "left top row"),
        ("5", 5, 0, "left top row"),
        ("kp", 6, 0, "left top row, inner (Keypad toggle)"),
        ("ss", 8, 0, "right top row, inner (SmartSet key, not remappable)"),
        ("6", 9, 0, "right top row"),
        ("7", 10, 0, "right top row"),
        ("8", 11, 0, "right top row"),
        ("9", 12, 0, "right top row"),
        ("0", 13, 0, "right top row"),
        ("hyph", 14, 0, "right top row, outer"),
        ("tab", 0, 1, "left second row, outer"),
        ("q", 1, 1, "left second row"),
        ("w", 2, 1, "left second row"),
        ("e", 3, 1, "left second row"),
        ("r", 4, 1, "left second row"),
        ("t", 5, 1, "left second row"),
        ("hk1", 6, 1, "left inner column, upper (Hotkey 1)"),
        ("hk3", 8, 1, "right inner column, upper (Hotkey 3)"),
        ("y", 9, 1, "right second row"),
        ("u", 10, 1, "right second row"),
        ("i", 11, 1, "right second row"),
        ("o", 12, 1, "right second row"),
        ("p", 13, 1, "right second row"),
        ("bsls", 14, 1, "right second row, outer"),
        ("esc", 0, 2, "left home row, outer"),
        ("a", 1, 2, "left home row"),
        ("s", 2, 2, "left home row"),
        ("d", 3, 2, "left home row"),
        ("f", 4, 2, "left home row"),
        ("g", 5, 2, "left home row"),
        ("hk2", 6, 2, "left inner column, lower (Hotkey 2)"),
        ("hk4", 8, 2, "right inner column, lower (Hotkey 4)"),
        ("h", 9, 2, "right home row"),
        ("j", 10, 2, "right home row"),
        ("k", 11, 2, "right home row"),
        ("l", 12, 2, "right home row"),
        ("scol", 13, 2, "right home row"),
        ("apos", 14, 2, "right home row, outer"),
        ("lshf", 0, 3, "left fourth row, outer"),
        ("z", 1, 3, "left fourth row"),
        ("x", 2, 3, "left fourth row"),
        ("c", 3, 3, "left fourth row"),
        ("v", 4, 3, "left fourth row"),
        ("b", 5, 3, "left fourth row"),
        ("n", 9, 3, "right fourth row"),
        ("m", 10, 3, "right fourth row"),
        ("comm", 11, 3, "right fourth row"),
        ("perd", 12, 3, "right fourth row"),
        ("fsls", 13, 3, "right fourth row"),
        ("rshf", 14, 3, "right fourth row, outer"),
        ("lfn", 0, 4, "left bottom row, outer (Fn)"),
        ("grav", 1, 4, "left bottom row"),
        ("caps", 2, 4, "left bottom row"),
        ("left", 3, 4, "left bottom row"),
        ("rght", 4, 4, "left bottom row"),
        ("up", 10, 4, "right bottom row"),
        ("down", 11, 4, "right bottom row"),
        ("obrk", 12, 4, "right bottom row"),
        ("cbrk", 13, 4, "right bottom row"),
        ("rfn", 14, 4, "right bottom row, outer (Fn)"),
        ("lctr", 5, 5, "left thumb cluster, top"),
        ("lalt", 6, 5, "left thumb cluster, top inner"),
        ("rwin", 8, 5, "right thumb cluster, top inner"),
        ("rctr", 9, 5, "right thumb cluster, top"),
        ("bspc", 4, 6, "left thumb cluster, large outer"),
        ("del", 5, 6, "left thumb cluster, large inner"),
        ("home", 6, 6, "left thumb cluster, small upper"),
        ("pgup", 8, 6, "right thumb cluster, small upper"),
        ("ent", 9, 6, "right thumb cluster, large inner"),
        ("spc", 10, 6, "right thumb cluster, large outer"),
        ("end", 6, 7, "left thumb cluster, small lower"),
        ("pgdn", 8, 7, "right thumb cluster, small lower"),
        ("pedl", 7, 7, "foot pedal jack"),
    ];
    let over: [&[(&str, &str)]; LAYER_COUNT] = [
        &[("kp", "keyt"), ("lfn", "fn1s"), ("rfn", "fn1s"), ("pedl", "null")],
        &[
            ("kp", "deft"), ("lfn", "fn1s"), ("rfn", "fn1s"), ("pedl", "null"),
            ("7", "nmlk"), ("8", "kp="), ("9", "kp/"), ("0", "kp*"),
            ("u", "kp7"), ("i", "kp8"), ("o", "kp9"), ("p", "kp-"),
            ("j", "kp4"), ("k", "kp5"), ("l", "kp6"), ("scol", "kp+"),
            ("m", "kp1"), ("comm", "kp2"), ("perd", "kp3"), ("fsls", "kpen"),
            ("obrk", "kp."), ("spc", "kp0"),
        ],
        FN, FN, FN,
    ];
    const FN: &[(&str, &str)] = &[
        ("kp", "keyt"), ("lfn", "defs"), ("rfn", "defs"), ("pedl", "null"),
        ("eql", "F1"), ("1", "F2"), ("2", "F3"), ("3", "F4"), ("4", "F5"), ("5", "F6"),
        ("6", "F7"), ("7", "F8"), ("8", "F9"), ("9", "F10"), ("0", "F11"), ("hyph", "F12"),
    ];
    BASE.iter()
        .enumerate()
        .map(|(index, &(pos, col, row, what))| {
            let mut defaults = [pos; LAYER_COUNT];
            for (l, o) in over.iter().enumerate() {
                if let Some(&(_, a)) = o.iter().find(|(p, _)| *p == pos) {
                    defaults[l] = a;
                }
            }
            Position { index, pos, defaults, col, row, what }
        })
        .collect()
}

pub fn position(name: &str) -> Option<&'static Position> {
    positions().iter().find(|p| p.index != SMARTSET_INDEX && p.pos.eq_ignore_ascii_case(name))
}

/// Characters typable on a US layout: (token, needs shift).
pub fn char_key(c: char) -> Option<(String, bool)> {
    if c.is_ascii_lowercase() || c.is_ascii_digit() {
        return Some((c.to_string(), false));
    }
    if c.is_ascii_uppercase() {
        return Some((c.to_ascii_lowercase().to_string(), true));
    }
    const SHIFT_NUM: &str = ")!@#$%^&*(";
    if let Some(i) = SHIFT_NUM.find(c) {
        return Some((i.to_string(), true));
    }
    let (tok, sh) = match c {
        ' ' => ("spc", false),
        '\n' => ("ent", false),
        '\t' => ("tab", false),
        '=' => ("eql", false),
        '+' => ("eql", true),
        '-' => ("hyph", false),
        '_' => ("hyph", true),
        '/' => ("fsls", false),
        '?' => ("fsls", true),
        '\\' => ("bsls", false),
        '|' => ("bsls", true),
        '\'' => ("apos", false),
        '"' => ("apos", true),
        '`' => ("grav", false),
        '~' => ("grav", true),
        ';' => ("scol", false),
        ':' => ("scol", true),
        ',' => ("comm", false),
        '<' => ("comm", true),
        '.' => ("perd", false),
        '>' => ("perd", true),
        '[' => ("obrk", false),
        '{' => ("obrk", true),
        ']' => ("cbrk", false),
        '}' => ("cbrk", true),
        _ => return None,
    };
    Some((tok.to_string(), sh))
}
