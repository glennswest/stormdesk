//! The keyboard: the compositor's XKB keymap, read in Rust, and the text Slint wants for a key.

use kbvm::lookup::LookupTable;
use kbvm::xkb::Context;
use kbvm::{Components, GroupIndex, Keycode, Keysym, ModifierMask, syms};
use slint::SharedString;
use slint::platform::Key;

/// A keymap the compositor sent that could not be read.
#[derive(Debug, thiserror::Error)]
#[error("the keymap does not parse: {0}")]
pub struct KeymapError(String);

/// Keys that are not text, as Slint names them.
const SPECIAL: &[(Keysym, Key)] = &[
    (syms::Return, Key::Return),
    (syms::KP_Enter, Key::Return),
    (syms::BackSpace, Key::Backspace),
    (syms::Tab, Key::Tab),
    (syms::KP_Tab, Key::Tab),
    (syms::ISO_Left_Tab, Key::Backtab),
    (syms::Escape, Key::Escape),
    (syms::Delete, Key::Delete),
    (syms::KP_Delete, Key::Delete),
    (syms::Shift_L, Key::Shift),
    (syms::Shift_R, Key::ShiftR),
    (syms::Control_L, Key::Control),
    (syms::Control_R, Key::ControlR),
    (syms::Alt_L, Key::Alt),
    (syms::Alt_R, Key::Alt),
    (syms::ISO_Level3_Shift, Key::AltGr),
    (syms::Mode_switch, Key::AltGr),
    (syms::Caps_Lock, Key::CapsLock),
    (syms::Super_L, Key::Meta),
    (syms::Meta_L, Key::Meta),
    (syms::Super_R, Key::MetaR),
    (syms::Meta_R, Key::MetaR),
    (syms::Up, Key::UpArrow),
    (syms::KP_Up, Key::UpArrow),
    (syms::Down, Key::DownArrow),
    (syms::KP_Down, Key::DownArrow),
    (syms::Left, Key::LeftArrow),
    (syms::KP_Left, Key::LeftArrow),
    (syms::Right, Key::RightArrow),
    (syms::KP_Right, Key::RightArrow),
    (syms::Insert, Key::Insert),
    (syms::KP_Insert, Key::Insert),
    (syms::Home, Key::Home),
    (syms::KP_Home, Key::Home),
    (syms::End, Key::End),
    (syms::KP_End, Key::End),
    (syms::Page_Up, Key::PageUp),
    (syms::KP_Page_Up, Key::PageUp),
    (syms::Page_Down, Key::PageDown),
    (syms::KP_Page_Down, Key::PageDown),
    (syms::Scroll_Lock, Key::ScrollLock),
    (syms::Pause, Key::Pause),
    (syms::Sys_Req, Key::SysReq),
    (syms::Menu, Key::Menu),
    (syms::F1, Key::F1),
    (syms::F2, Key::F2),
    (syms::F3, Key::F3),
    (syms::F4, Key::F4),
    (syms::F5, Key::F5),
    (syms::F6, Key::F6),
    (syms::F7, Key::F7),
    (syms::F8, Key::F8),
    (syms::F9, Key::F9),
    (syms::F10, Key::F10),
    (syms::F11, Key::F11),
    (syms::F12, Key::F12),
    (syms::F13, Key::F13),
    (syms::F14, Key::F14),
    (syms::F15, Key::F15),
    (syms::F16, Key::F16),
    (syms::F17, Key::F17),
    (syms::F18, Key::F18),
    (syms::F19, Key::F19),
    (syms::F20, Key::F20),
    (syms::F21, Key::F21),
    (syms::F22, Key::F22),
    (syms::F23, Key::F23),
    (syms::F24, Key::F24),
];

/// The text Slint takes for `sym`: a special key's code, or the character it types.
fn text_for(sym: Keysym, typed: Option<char>) -> Option<SharedString> {
    if let Some((_, key)) = SPECIAL.iter().find(|(s, _)| *s == sym) {
        return Some((*key).into());
    }
    let c = typed.or_else(|| sym.char())?;
    if c.is_control() {
        return None;
    }
    let mut buf = [0; 4];
    Some(SharedString::from(&*c.encode_utf8(&mut buf)))
}

/// A keyboard: its keymap and the modifiers and layout group the compositor says are active.
pub struct Keyboard {
    table: LookupTable,
    components: Components,
}

impl std::fmt::Debug for Keyboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keyboard")
            .field("components", &self.components)
            .finish_non_exhaustive()
    }
}

impl Keyboard {
    /// Read the keymap a `wl_keyboard.keymap` event carries: `size` bytes of `file`.
    ///
    /// A compositor may give every client the same open file, whose read position they then share:
    /// it is read from its start whatever the position is, and the position is left alone.
    pub fn from_file(file: &std::fs::File, size: u32) -> Result<Self, KeymapError> {
        use std::os::unix::fs::FileExt as _;

        let mut text = Vec::new();
        let mut chunk = [0; 16 * 1024];
        let size = u64::from(size);
        while (text.len() as u64) < size {
            let left = usize::try_from(size - text.len() as u64).unwrap_or(usize::MAX);
            let want = left.min(chunk.len());
            match file.read_at(&mut chunk[..want], text.len() as u64) {
                Ok(0) => break,
                Ok(n) => text.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(KeymapError(e.to_string())),
            }
        }
        Self::from_keymap(&text)
    }

    /// Read the keymap text a `wl_keyboard.keymap` event carries (XKB text, NUL-terminated).
    /// The compositor sends it complete, so nothing is looked up on disk.
    pub fn from_keymap(text: &[u8]) -> Result<Self, KeymapError> {
        let text = text.split(|b| *b == 0).next().unwrap_or(text);
        let mut builder = Context::builder();
        builder.enable_default_includes(false);
        builder.enable_environment(false);
        let context = builder.build();
        let mut diagnostics = Vec::new();
        let keymap = context
            .keymap_from_bytes(&mut diagnostics, None, text)
            .map_err(|e| KeymapError(e.to_string()))?;
        Ok(Self {
            table: keymap.to_builder().build_lookup_table(),
            components: Components::default(),
        })
    }

    /// Apply a `wl_keyboard.modifiers` event.
    pub fn set_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.components.mods_pressed = ModifierMask(depressed);
        self.components.mods_latched = ModifierMask(latched);
        self.components.mods_locked = ModifierMask(locked);
        self.components.group_locked = GroupIndex(group);
        self.components.update_effective();
    }

    /// The text Slint takes for the key with Linux input code `code`, under the modifiers now
    /// active; `None` for a key that is neither text nor a key Slint knows.
    pub fn text(&self, code: u32) -> Option<SharedString> {
        let lookup = self
            .table
            .lookup(
                self.components.group,
                self.components.mods,
                Keycode::from_evdev(code),
            )
            // Slint applies Control itself (it tracks the Control key), so Control+C is "c".
            .with_ctrl_transform(false);
        lookup
            .into_iter()
            .find_map(|props| text_for(props.keysym(), props.char()))
    }

    /// Whether holding the key repeats it.
    pub fn repeats(&self, code: u32) -> bool {
        self.table.repeats(Keycode::from_evdev(code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small keymap in the format a compositor sends: letters, Shift and Return.
    const KEYMAP: &str = r#"xkb_keymap {
xkb_keycodes "test" {
    minimum = 8;
    maximum = 255;
    <RTRN> = 36;
    <AC01> = 38;
    <LFSH> = 50;
    <AD01> = 24;
    <TAB> = 23;
};
xkb_types "test" {
    virtual_modifiers NumLock;
    type "ONE_LEVEL" { modifiers = none; map[none] = Level1; level_name[Level1] = "Any"; };
    type "ALPHABETIC" {
        modifiers = Shift+Lock;
        map[Shift] = Level2;
        map[Lock] = Level2;
        level_name[Level1] = "Base";
        level_name[Level2] = "Caps";
    };
    type "TWO_LEVEL" {
        modifiers = Shift;
        map[Shift] = Level2;
        level_name[Level1] = "Base";
        level_name[Level2] = "Shift";
    };
};
xkb_compatibility "test" {
    interpret Shift_L { action = SetMods(modifiers = Shift); };
};
xkb_symbols "test" {
    key <RTRN> { [ Return ] };
    key <AC01> { type = "ALPHABETIC", [ a, A ] };
    key <AD01> { type = "ALPHABETIC", [ q, Q ] };
    key <TAB> { type = "TWO_LEVEL", [ Tab, ISO_Left_Tab ] };
    key <LFSH> { [ Shift_L ] };
    modifier_map Shift { <LFSH> };
};
};"#;

    // Linux input codes are the XKB codes above minus 8.
    const KEY_A: u32 = 30;
    const KEY_Q: u32 = 16;
    const KEY_ENTER: u32 = 28;
    const KEY_TAB: u32 = 15;
    const KEY_LEFTSHIFT: u32 = 42;
    const SHIFT: u32 = 1;
    const CONTROL: u32 = 4;

    fn keyboard() -> Keyboard {
        let mut text = KEYMAP.as_bytes().to_vec();
        text.push(0);
        Keyboard::from_keymap(&text).expect("the test keymap parses")
    }

    #[test]
    fn letters_follow_shift() {
        let mut kb = keyboard();
        assert_eq!(kb.text(KEY_A).as_deref(), Some("a"), "plain letter");
        kb.set_modifiers(SHIFT, 0, 0, 0);
        assert_eq!(kb.text(KEY_A).as_deref(), Some("A"), "shifted letter");
        assert_eq!(
            kb.text(KEY_Q).as_deref(),
            Some("Q"),
            "another shifted letter"
        );
    }

    #[test]
    fn control_leaves_the_letter() {
        let mut kb = keyboard();
        kb.set_modifiers(CONTROL, 0, 0, 0);
        assert_eq!(
            kb.text(KEY_A).as_deref(),
            Some("a"),
            "Slint sees the letter and applies Control itself"
        );
    }

    #[test]
    fn special_keys_use_slint_codes() {
        let mut kb = keyboard();
        let ret: SharedString = Key::Return.into();
        let shift: SharedString = Key::Shift.into();
        let backtab: SharedString = Key::Backtab.into();
        assert_eq!(kb.text(KEY_ENTER), Some(ret), "Return");
        assert_eq!(kb.text(KEY_LEFTSHIFT), Some(shift), "Shift is a key too");
        kb.set_modifiers(SHIFT, 0, 0, 0);
        assert_eq!(kb.text(KEY_TAB), Some(backtab), "Shift+Tab");
    }

    #[test]
    fn unknown_keys_have_no_text() {
        let kb = keyboard();
        assert_eq!(kb.text(100), None, "a key the keymap does not have");
    }

    /// The compositor hands every client the same open file (#84: only the first had a keyboard).
    #[test]
    fn a_shared_keymap_file_is_read_by_every_client() {
        use std::io::Read as _;

        let path = std::env::temp_dir().join(format!("stormdesk-keymap-{}", std::process::id()));
        std::fs::write(&path, KEYMAP).expect("written");
        let mut file = std::fs::File::open(&path).expect("opened");
        std::fs::remove_file(&path).expect("removed");
        file.read_to_end(&mut Vec::new()).expect("read to its end");
        let same = file.try_clone().expect("shares the position");
        let size = u32::try_from(KEYMAP.len()).expect("small");
        for f in [&file, &same] {
            assert!(Keyboard::from_file(f, size).is_ok());
        }
    }

    #[test]
    fn bad_keymaps_are_errors() {
        assert!(
            Keyboard::from_keymap(b"xkb_keymap {").is_err(),
            "a truncated keymap is refused"
        );
    }

    #[test]
    fn control_characters_are_not_text() {
        assert_eq!(
            text_for(syms::a, Some('\u{1}')),
            None,
            "a control character"
        );
        assert_eq!(
            text_for(syms::a, None).as_deref(),
            Some("a"),
            "the keysym's own character"
        );
    }
}
