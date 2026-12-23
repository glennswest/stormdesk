// Copyright 2026 the stormdesk authors
// SPDX-License-Identifier: MIT

//! Keymaps and keyboard state.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use kbvm::lookup::LookupTable;
use kbvm::state_machine::{Direction, Event, StateMachine};
use kbvm::xkb::diagnostic::{Severity, WriteToLog};
use kbvm::xkb::keymap::IndicatorMatcher;
use kbvm::xkb::rmlvo::Group;
use kbvm::{Components, GroupDelta, GroupIndex, ModifierMask};

pub use xkeysym::{KeyCode as Keycode, Keysym};

/// The keysyms by name.
pub mod keysyms {
    pub use xkeysym::key::*;
}

/// Constants under their C names.
pub mod ffi {
    pub const XKB_STATE_LAYOUT_EFFECTIVE: u32 = super::STATE_LAYOUT_EFFECTIVE;
}

pub type LayoutIndex = u32;
pub type LevelIndex = u32;
pub type ModIndex = u32;
pub type ModMask = u32;
pub type LedIndex = u32;
pub type ContextFlags = u32;
pub type KeymapCompileFlags = u32;
pub type KeymapFormat = u32;
pub type StateComponent = u32;

pub const LAYOUT_INVALID: u32 = u32::MAX;
pub const MOD_INVALID: u32 = u32::MAX;
pub const LED_INVALID: u32 = u32::MAX;

pub const CONTEXT_NO_FLAGS: u32 = 0;
pub const KEYMAP_COMPILE_NO_FLAGS: u32 = 0;
pub const KEYMAP_FORMAT_TEXT_V1: u32 = 1;

pub const STATE_MODS_DEPRESSED: u32 = 1 << 0;
pub const STATE_MODS_LATCHED: u32 = 1 << 1;
pub const STATE_MODS_LOCKED: u32 = 1 << 2;
pub const STATE_MODS_EFFECTIVE: u32 = 1 << 3;
pub const STATE_LAYOUT_DEPRESSED: u32 = 1 << 4;
pub const STATE_LAYOUT_LATCHED: u32 = 1 << 5;
pub const STATE_LAYOUT_LOCKED: u32 = 1 << 6;
pub const STATE_LAYOUT_EFFECTIVE: u32 = 1 << 7;
pub const STATE_LEDS: u32 = 1 << 8;

pub const MOD_NAME_SHIFT: &str = "Shift";
pub const MOD_NAME_CAPS: &str = "Lock";
pub const MOD_NAME_CTRL: &str = "Control";
pub const MOD_NAME_ALT: &str = "Mod1";
pub const MOD_NAME_NUM: &str = "Mod2";
pub const MOD_NAME_MOD3: &str = "Mod3";
pub const MOD_NAME_LOGO: &str = "Mod4";
pub const MOD_NAME_ISO_LEVEL3_SHIFT: &str = "Mod5";
pub const LED_NAME_CAPS: &str = "Caps Lock";
pub const LED_NAME_NUM: &str = "Num Lock";
pub const LED_NAME_SCROLL: &str = "Scroll Lock";

/// The real modifiers, in the order of their bits.
const REAL_MODS: [&str; 8] = [
    MOD_NAME_SHIFT,
    MOD_NAME_CAPS,
    MOD_NAME_CTRL,
    MOD_NAME_ALT,
    MOD_NAME_NUM,
    MOD_NAME_MOD3,
    MOD_NAME_LOGO,
    MOD_NAME_ISO_LEVEL3_SHIFT,
];

/// Whether a key went down or up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyDirection {
    Up,
    Down,
}

/// A keysym's name, or its number where it has none.
pub fn keysym_get_name(keysym: Keysym) -> String {
    match kbvm::Keysym(keysym.raw()).name() {
        Some(name) => name.to_owned(),
        None => format!("{:#010x}", keysym.raw()),
    }
}

/// Where keymaps are looked up.
#[derive(Clone)]
pub struct Context {
    inner: Arc<kbvm::xkb::Context>,
}

impl Context {
    /// The system's keymap files, and the environment's `XKB_DEFAULT_*` names.
    pub fn new(_flags: ContextFlags) -> Self {
        Self {
            inner: Arc::new(kbvm::xkb::Context::default()),
        }
    }

    /// Something that tells this context from others, for logs.
    pub fn get_raw_ptr(&self) -> *const () {
        Arc::as_ptr(&self.inner).cast()
    }
}

/// One layout of a key: the modifiers that pick its level, and each level's keysyms.
struct KeyLayout {
    mods: u32,
    /// Exactly these modifiers, of `mods`, pick this level; any others pick the first.
    levels_by_mods: Vec<(u32, usize)>,
    levels: Vec<Vec<Keysym>>,
}

struct Map {
    text: String,
    table: LookupTable,
    machine: StateMachine,
    keys: HashMap<u32, Vec<Option<KeyLayout>>>,
    /// Virtual modifiers and the real ones they stand for.
    virtual_mods: Vec<(String, u32)>,
    layouts: Vec<String>,
    leds: Vec<(String, IndicatorMatcher)>,
}

/// A compiled keymap.
#[derive(Clone)]
pub struct Keymap {
    map: Arc<Map>,
}

impl Keymap {
    /// The keymap for these names; an empty one is the environment's or the default. `None` where
    /// the system has no keymap files.
    pub fn new_from_names<S: Borrow<str> + ?Sized>(
        context: &Context,
        rules: &S,
        model: &S,
        layout: &S,
        variant: &S,
        options: Option<String>,
        _flags: KeymapCompileFlags,
    ) -> Option<Self> {
        fn given(s: &str) -> Option<&str> {
            (!s.is_empty()).then_some(s)
        }
        let groups: Option<Vec<Group<'_>>> = given(layout.borrow())
            .map(|l| Group::from_layouts_and_variants(l, variant.borrow()).collect());
        let options: Option<Vec<&str>> = options.as_deref().map(|o| {
            o.split(',')
                .map(str::trim)
                .filter(|o| !o.is_empty())
                .collect()
        });
        let keymap = context.inner.keymap_from_names(
            (WriteToLog, Severity::Error),
            given(rules.borrow()),
            given(model.borrow()),
            groups.as_deref(),
            options.as_deref(),
        );
        Self::compiled(&keymap)
    }

    /// The keymap in this text.
    pub fn new_from_string(
        context: &Context,
        string: String,
        _format: KeymapFormat,
        _flags: KeymapCompileFlags,
    ) -> Option<Self> {
        let keymap = context
            .inner
            .keymap_from_bytes((WriteToLog, Severity::Error), None, string.as_bytes())
            .ok()?;
        Self::compiled(&keymap)
    }

    /// The keymap in the first `size` bytes of a client's file, NUL-terminated. The file is read,
    /// not mapped: a client that shortens it meanwhile cannot harm the reader.
    pub fn new_from_fd(
        context: &Context,
        fd: OwnedFd,
        size: usize,
        format: KeymapFormat,
        flags: KeymapCompileFlags,
    ) -> std::io::Result<Option<Self>> {
        use std::os::unix::fs::FileExt;
        /// Far above any keymap; a client's number is not trusted further.
        const LIMIT: usize = 16 << 20;
        if size > LIMIT {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        // From the start, wherever the client left the file's position.
        struct At(File, u64);
        impl Read for At {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read_at(buf, self.1)?;
                self.1 += n as u64;
                Ok(n)
            }
        }
        let mut bytes = Vec::new();
        At(File::from(fd), 0)
            .take(size as u64)
            .read_to_end(&mut bytes)?;
        if let Some(end) = bytes.iter().position(|b| *b == 0) {
            bytes.truncate(end);
        }
        Ok(String::from_utf8(bytes)
            .ok()
            .and_then(|text| Self::new_from_string(context, text, format, flags)))
    }

    fn compiled(keymap: &kbvm::xkb::Keymap) -> Option<Self> {
        let mut keys = HashMap::new();
        let mut layouts = 0;
        for key in keymap.keys() {
            let groups: Vec<Option<KeyLayout>> = key
                .groups()
                .map(|group| {
                    group.map(|g| KeyLayout {
                        mods: g.ty().mask().0,
                        levels_by_mods: g
                            .ty()
                            .mappings()
                            .map(|m| (m.mask().0, m.level()))
                            .collect(),
                        levels: g
                            .levels()
                            .map(|l| l.symbols().iter().map(|s| Keysym::new(s.0)).collect())
                            .collect(),
                    })
                })
                .collect();
            layouts = layouts.max(groups.len());
            keys.insert(key.keycode().to_x11(), groups);
        }
        if layouts == 0 {
            // No key does anything: the files the names stand for are not there.
            return None;
        }
        let builder = keymap.to_builder();
        let text = format!("{}\n", keymap.format());
        Some(Self {
            map: Arc::new(Map {
                table: builder.build_lookup_table(),
                machine: builder.build_state_machine(),
                keys,
                virtual_mods: keymap
                    .virtual_modifiers()
                    .map(|m| (m.name().to_owned(), m.mask().0))
                    .collect(),
                layouts: layout_names(&text, layouts),
                leds: keymap
                    .indicators()
                    .map(|i| (i.name().to_owned(), i.matcher()))
                    .collect(),
                text,
            }),
        })
    }

    /// Something that tells this keymap from others, for logs.
    pub fn get_raw_ptr(&self) -> *const () {
        Arc::as_ptr(&self.map).cast()
    }

    /// The keymap as text, as clients read it.
    pub fn get_as_string(&self, _format: KeymapFormat) -> String {
        self.map.text.clone()
    }

    /// The modifier called `name`: a real one, or a virtual one after them.
    pub fn mod_get_index<S: Borrow<str> + ?Sized>(&self, name: &S) -> ModIndex {
        let name = name.borrow();
        let real = REAL_MODS.iter().position(|m| *m == name);
        let of_all = real.or_else(|| {
            let i = self.map.virtual_mods.iter().position(|(m, _)| m == name)?;
            Some(REAL_MODS.len() + i)
        });
        of_all.map_or(MOD_INVALID, |i| i as u32)
    }

    /// The real modifiers a modifier stands for.
    fn mod_mask(&self, index: ModIndex) -> u32 {
        let index = index as usize;
        if index < REAL_MODS.len() {
            return 1 << index;
        }
        self.map
            .virtual_mods
            .get(index - REAL_MODS.len())
            .map_or(0, |(_, mask)| *mask)
    }

    /// The layouts' names.
    pub fn layouts(&self) -> impl Iterator<Item = &str> {
        self.map.layouts.iter().map(String::as_str)
    }

    pub fn num_layouts(&self) -> LayoutIndex {
        self.map.layouts.len() as u32
    }

    /// A layout's name; empty where it has none.
    pub fn layout_get_name(&self, index: LayoutIndex) -> &str {
        self.map
            .layouts
            .get(index as usize)
            .map_or("", String::as_str)
    }

    pub fn led_get_index<S: Borrow<str> + ?Sized>(&self, name: &S) -> LedIndex {
        let name = name.borrow();
        self.map
            .leds
            .iter()
            .position(|(n, _)| n == name)
            .map_or(LED_INVALID, |i| i as u32)
    }

    /// The layout a key uses while `layout` is active: a key may have fewer than the keymap.
    fn key_layout(&self, key: Keycode, layout: LayoutIndex) -> Option<(u32, &KeyLayout)> {
        let index = self
            .map
            .table
            .effective_group(GroupIndex(layout), kbvm::Keycode::from_x11(key.raw()))?
            .0;
        let layouts = self.map.keys.get(&key.raw())?;
        Some((index, layouts.get(index as usize)?.as_ref()?))
    }

    /// What a key types at one level of a layout.
    pub fn key_get_syms_by_level(
        &self,
        key: Keycode,
        layout: LayoutIndex,
        level: LevelIndex,
    ) -> &[Keysym] {
        self.key_layout(key, layout)
            .and_then(|(_, l)| l.levels.get(level as usize))
            .map_or(&[], Vec::as_slice)
    }
}

/// The names of `count` layouts, from the `name[GroupN] = "…";` lines of the keymap's text, which
/// is the only place `kbvm` gives them.
fn layout_names(text: &str, count: usize) -> Vec<String> {
    let mut names = vec![String::new(); count];
    for line in text.lines() {
        let Some((group, name)) = line
            .trim()
            .strip_prefix("name[Group")
            .and_then(|l| l.split_once("] = \""))
        else {
            continue;
        };
        let slot = group
            .parse::<usize>()
            .ok()
            .and_then(|n| names.get_mut(n.checked_sub(1)?));
        if let (Some(slot), Some(name)) = (slot, name.strip_suffix("\";")) {
            *slot = name.to_owned();
        }
    }
    names
}

/// A keyboard's modifiers and layout.
pub struct State {
    keymap: Keymap,
    keys: kbvm::state_machine::State,
    /// What the keys alone make of it.
    by_keys: Components,
    /// What it is: that, and what [`State::update_mask`] set.
    now: Components,
}

impl State {
    pub fn new(keymap: &Keymap) -> Self {
        Self {
            keys: keymap.map.machine.create_state(),
            keymap: keymap.clone(),
            by_keys: Components::default(),
            now: Components::default(),
        }
    }

    pub fn get_keymap(&self) -> Keymap {
        self.keymap.clone()
    }

    /// Something that tells this state from others, for logs.
    pub fn get_raw_ptr(&self) -> *const () {
        std::ptr::from_ref(self).cast()
    }

    /// A key went down or up. Which parts of the state changed.
    pub fn update_key(&mut self, key: Keycode, direction: KeyDirection) -> StateComponent {
        let mut events = Vec::new();
        self.keymap.map.machine.handle_key(
            &mut self.keys,
            &mut events,
            kbvm::Keycode::from_x11(key.raw()),
            match direction {
                KeyDirection::Up => Direction::Up,
                KeyDirection::Down => Direction::Down,
            },
        );
        let before = self.by_keys;
        for event in events {
            if !matches!(event, Event::KeyDown(_) | Event::KeyUp(_)) {
                self.by_keys.apply_event(event);
            }
        }
        // The state machine knows nothing of `update_mask`, so what the key changed is applied to
        // the state there is, not put in its place.
        let mut new = self.now;
        let after = self.by_keys;
        new.mods_pressed.0 ^= before.mods_pressed.0 ^ after.mods_pressed.0;
        new.mods_latched.0 ^= before.mods_latched.0 ^ after.mods_latched.0;
        new.mods_locked.0 ^= before.mods_locked.0 ^ after.mods_locked.0;
        let moved =
            |now: u32, before: u32, after: u32| now.wrapping_add(after.wrapping_sub(before));
        new.group_pressed.0 = moved(
            new.group_pressed.0,
            before.group_pressed.0,
            after.group_pressed.0,
        );
        new.group_latched.0 = moved(
            new.group_latched.0,
            before.group_latched.0,
            after.group_latched.0,
        );
        new.group_locked.0 = moved(
            new.group_locked.0,
            before.group_locked.0,
            after.group_locked.0,
        );
        new.controls = after.controls;
        self.become_(new)
    }

    /// Set the modifiers and layout. Which parts of the state changed.
    pub fn update_mask(
        &mut self,
        depressed_mods: ModMask,
        latched_mods: ModMask,
        locked_mods: ModMask,
        depressed_layout: LayoutIndex,
        latched_layout: LayoutIndex,
        locked_layout: LayoutIndex,
    ) -> StateComponent {
        let mut new = self.now;
        new.mods_pressed = ModifierMask(depressed_mods);
        new.mods_latched = ModifierMask(latched_mods);
        new.mods_locked = ModifierMask(locked_mods);
        new.group_pressed = GroupDelta(depressed_layout);
        new.group_latched = GroupDelta(latched_layout);
        new.group_locked = GroupIndex(locked_layout);
        self.become_(new)
    }

    /// Take `new`, its effective parts worked out. Which parts changed.
    fn become_(&mut self, mut new: Components) -> StateComponent {
        let count = self.keymap.num_layouts();
        // The sums wrap at 2³², so they are numbers with a sign: one below 0 is the last layout.
        let wrapped = |g: u32| g.cast_signed().rem_euclid(count.cast_signed()) as u32;
        new.group_locked.0 = wrapped(new.group_locked.0);
        new.update_effective();
        new.group.0 = wrapped(new.group.0);

        let old = self.now;
        let mut changed = 0;
        for (bit, differs) in [
            (STATE_MODS_DEPRESSED, old.mods_pressed != new.mods_pressed),
            (STATE_MODS_LATCHED, old.mods_latched != new.mods_latched),
            (STATE_MODS_LOCKED, old.mods_locked != new.mods_locked),
            (STATE_MODS_EFFECTIVE, old.mods != new.mods),
            (
                STATE_LAYOUT_DEPRESSED,
                old.group_pressed != new.group_pressed,
            ),
            (STATE_LAYOUT_LATCHED, old.group_latched != new.group_latched),
            (STATE_LAYOUT_LOCKED, old.group_locked != new.group_locked),
            (STATE_LAYOUT_EFFECTIVE, old.group != new.group),
            (
                STATE_LEDS,
                self.keymap
                    .map
                    .leds
                    .iter()
                    .any(|(_, led)| led.matches(&old) != led.matches(&new)),
            ),
        ] {
            if differs {
                changed |= bit;
            }
        }
        self.now = new;
        changed
    }

    /// The layout `key` uses now; `LAYOUT_INVALID` for a key without one.
    pub fn key_get_layout(&self, key: Keycode) -> LayoutIndex {
        self.keymap
            .key_layout(key, self.now.group.0)
            .map_or(LAYOUT_INVALID, |(index, _)| index)
    }

    /// What `key` types now.
    pub fn key_get_syms(&self, key: Keycode) -> &[Keysym] {
        let Some((_, layout)) = self.keymap.key_layout(key, self.now.group.0) else {
            return &[];
        };
        let mods = self.now.mods.0 & layout.mods;
        let level = layout
            .levels_by_mods
            .iter()
            .find(|(mask, _)| *mask == mods)
            .map_or(0, |(_, level)| *level);
        layout.levels.get(level).map_or(&[], Vec::as_slice)
    }

    /// What `key` types now, where that is one keysym, as a capital while Caps Lock is on and the
    /// key itself does not heed it.
    pub fn key_get_one_sym(&self, key: Keycode) -> Keysym {
        let mut syms = self
            .keymap
            .map
            .table
            .lookup(
                self.now.group,
                self.now.mods,
                kbvm::Keycode::from_x11(key.raw()),
            )
            .with_ctrl_fallback(false)
            .with_ctrl_transform(false)
            .into_iter();
        match (syms.next(), syms.next()) {
            (Some(one), None) => Keysym::new(one.keysym().0),
            _ => Keysym::NoSymbol,
        }
    }

    fn mods(&self, components: StateComponent) -> u32 {
        let mut mods = 0;
        for (bit, value) in [
            (STATE_MODS_DEPRESSED, self.now.mods_pressed),
            (STATE_MODS_LATCHED, self.now.mods_latched),
            (STATE_MODS_LOCKED, self.now.mods_locked),
            (STATE_MODS_EFFECTIVE, self.now.mods),
        ] {
            if components & bit != 0 {
                mods |= value.0;
            }
        }
        mods
    }

    pub fn serialize_mods(&self, components: StateComponent) -> ModMask {
        self.mods(components)
    }

    pub fn serialize_layout(&self, components: StateComponent) -> LayoutIndex {
        if components & STATE_LAYOUT_EFFECTIVE != 0 {
            return self.now.group.0;
        }
        let mut layout = 0u32;
        for (bit, value) in [
            (STATE_LAYOUT_DEPRESSED, self.now.group_pressed.0),
            (STATE_LAYOUT_LATCHED, self.now.group_latched.0),
            (STATE_LAYOUT_LOCKED, self.now.group_locked.0),
        ] {
            if components & bit != 0 {
                layout = layout.wrapping_add(value);
            }
        }
        layout
    }

    /// Whether the modifier called `name` is active in one of these parts of the state.
    pub fn mod_name_is_active<S: Borrow<str> + ?Sized>(
        &self,
        name: &S,
        components: StateComponent,
    ) -> bool {
        let index = self.keymap.mod_get_index(name);
        if index == MOD_INVALID {
            return false;
        }
        let mask = self.keymap.mod_mask(index);
        mask != 0 && self.mods(components) & mask == mask
    }

    pub fn layout_index_is_active(&self, index: LayoutIndex, components: StateComponent) -> bool {
        [
            (STATE_LAYOUT_DEPRESSED, self.now.group_pressed.0),
            (STATE_LAYOUT_LATCHED, self.now.group_latched.0),
            (STATE_LAYOUT_LOCKED, self.now.group_locked.0),
            (STATE_LAYOUT_EFFECTIVE, self.now.group.0),
        ]
        .iter()
        .any(|(bit, value)| components & bit != 0 && *value == index)
    }

    pub fn led_index_is_active(&self, index: LedIndex) -> bool {
        self.keymap
            .map
            .leds
            .get(index as usize)
            .is_some_and(|(_, led)| led.matches(&self.now))
    }
}
