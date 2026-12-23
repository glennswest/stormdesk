//! Keymaps through Smithay (#83): the Rust stand-in for the C keymap library
//! (`vendor/xkbcommon`) says what that library says.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use smithay::input::keyboard::{Keysym, xkb};

// Linux's key codes, 8 below the keymap's.
const KEY_1: u32 = 2;
const KEY_Q: u32 = 16;
const KEY_Y: u32 = 21;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_LEFTCTRL: u32 = 29;
const KEY_CAPSLOCK: u32 = 58;
const KEY_NUMLOCK: u32 = 69;
const KEY_KP1: u32 = 79;
const KEY_RIGHTALT: u32 = 100;

fn keymap(layout: &str, variant: &str) -> xkb::Keymap {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    xkb::Keymap::new_from_names(
        &context,
        "",
        "",
        layout,
        variant,
        None,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .expect("the system's keymap files (xkeyboard-config)")
}

struct Keyboard(xkb::State);

impl Keyboard {
    fn new(layout: &str) -> Self {
        Self(xkb::State::new(&keymap(layout, "")))
    }

    fn press(&mut self, key: u32) -> u32 {
        self.0.update_key(code(key), xkb::KeyDirection::Down)
    }

    fn release(&mut self, key: u32) -> u32 {
        self.0.update_key(code(key), xkb::KeyDirection::Up)
    }

    fn tap(&mut self, key: u32) {
        self.press(key);
        self.release(key);
    }

    fn sym(&self, key: u32) -> Keysym {
        self.0.key_get_one_sym(code(key))
    }

    fn led(&self, name: &str) -> bool {
        let led = self.0.get_keymap().led_get_index(name);
        self.0.led_index_is_active(led)
    }

    fn held(&self, name: &str) -> bool {
        self.0.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE)
    }
}

fn code(key: u32) -> xkb::Keycode {
    xkb::Keycode::new(key + 8)
}

#[test]
fn shift_and_caps_lock_make_capitals() {
    let mut k = Keyboard::new("us");
    assert_eq!(k.sym(KEY_Q), Keysym::q);
    let changed = k.press(KEY_LEFTSHIFT);
    assert_ne!(changed & xkb::STATE_MODS_EFFECTIVE, 0);
    assert!(k.held(xkb::MOD_NAME_SHIFT));
    assert_eq!((k.sym(KEY_Q), k.sym(KEY_1)), (Keysym::Q, Keysym::exclam));
    k.release(KEY_LEFTSHIFT);
    assert!(!k.held(xkb::MOD_NAME_SHIFT));

    assert!(!k.led(xkb::LED_NAME_CAPS));
    k.tap(KEY_CAPSLOCK);
    assert!(k.led(xkb::LED_NAME_CAPS) && k.held(xkb::MOD_NAME_CAPS));
    assert_eq!((k.sym(KEY_Q), k.sym(KEY_1)), (Keysym::Q, Keysym::_1));
    k.tap(KEY_CAPSLOCK);
    assert!(!k.led(xkb::LED_NAME_CAPS));
    assert_eq!(k.sym(KEY_Q), Keysym::q);
}

#[test]
fn num_lock_makes_digits() {
    let mut k = Keyboard::new("us");
    assert_eq!(k.sym(KEY_KP1), Keysym::KP_End);
    k.tap(KEY_NUMLOCK);
    assert!(k.led(xkb::LED_NAME_NUM));
    assert_eq!(k.sym(KEY_KP1), Keysym::KP_1);
}

#[test]
fn control_does_not_change_the_keysym() {
    let mut k = Keyboard::new("us");
    k.press(KEY_LEFTCTRL);
    assert!(k.held(xkb::MOD_NAME_CTRL));
    assert_eq!(k.sym(KEY_Q), Keysym::q);
}

#[test]
fn layouts_have_their_own_keys_and_third_level() {
    let mut k = Keyboard::new("de");
    assert_eq!(k.sym(KEY_Y), Keysym::z);
    k.press(KEY_RIGHTALT);
    assert_eq!(k.sym(KEY_Q), Keysym::at);
}

#[test]
fn the_layout_and_modifiers_can_be_set() {
    let keymap = keymap("us,de", "");
    assert_eq!(keymap.num_layouts(), 2);
    assert!(keymap.layout_get_name(1).contains("German"));
    let mut state = xkb::State::new(&keymap);
    let sym = |s: &xkb::State| s.key_get_one_sym(code(KEY_Y));
    assert_eq!(sym(&state), Keysym::y);
    let changed = state.update_mask(0, 0, 0, 0, 0, 1);
    assert_ne!(changed & xkb::STATE_LAYOUT_EFFECTIVE, 0);
    assert_eq!(sym(&state), Keysym::z);
    let shift = 1 << keymap.mod_get_index(xkb::MOD_NAME_SHIFT);
    state.update_mask(shift, 0, 0, 0, 0, 1);
    assert_eq!(sym(&state), Keysym::Z);
    // A key after that adds to what was set.
    state.update_mask(0, 0, 0, 0, 0, 1);
    state.update_key(code(KEY_LEFTSHIFT), xkb::KeyDirection::Down);
    assert_eq!(sym(&state), Keysym::Z);
}

#[test]
fn a_keymaps_text_is_the_same_keymap() {
    let first = keymap("de", "");
    let text = first.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let read = |text: &str| {
        xkb::Keymap::new_from_string(
            &context,
            text.to_owned(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
    };
    let second = read(&text).unwrap();
    assert_eq!(second.num_layouts(), first.num_layouts());
    for key in 1..120 {
        for level in 0..4 {
            assert_eq!(
                first.key_get_syms_by_level(code(key), 0, level),
                second.key_get_syms_by_level(code(key), 0, level),
                "key {key}, level {level}"
            );
        }
    }
    assert!(read("not a keymap").is_none());
    assert!(read("").is_none());
}
